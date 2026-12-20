//! WebSocket push channel (RFC 6455, std only).
//!
//! One socket per page replaces the long polls: the page subscribes to its battle room, the ranked queue
//! and the leaderboard, and the server pushes each one when it changes. The JSON sent is exactly what the
//! matching HTTP endpoint (/api/state, /api/queue, /api/leaderboard) returns, so the page handles both the
//! same way (and falls back to the HTTP long polls if the socket can't connect).
//! Moves, queue join/leave and everything else stay ordinary POSTs (with their CSRF header).

use crate::{hub, lobby, Req};
use serde_json::{json, Value};
use std::io::{BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ------------------------------------------------------------------ SHA-1 + base64 (handshake only)
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for i in 0..5 {
        out[4 * i..4 * i + 4].copy_from_slice(&h[i].to_be_bytes());
    }
    out
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        s.push(T[(n >> 18) as usize & 63] as char);
        s.push(T[(n >> 12) as usize & 63] as char);
        s.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        s.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    s
}

pub fn accept_key(key: &str) -> String {
    base64(&sha1(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes()))
}

// ------------------------------------------------------------------ frames
fn write_frame(s: &mut TcpStream, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
    let mut head = vec![0x80 | opcode];
    match payload.len() {
        n if n < 126 => head.push(n as u8),
        n if n < 65536 => {
            head.push(126);
            head.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            head.push(127);
            head.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    s.write_all(&head)?;
    s.write_all(payload)
}

/// read one client frame: (opcode, payload). Client frames must be masked; at most 8 KB; no fragments.
fn read_frame(r: &mut BufReader<TcpStream>) -> Option<(u8, Vec<u8>)> {
    let mut h = [0u8; 2];
    r.read_exact(&mut h).ok()?;
    let (fin, opcode, masked) = (h[0] & 0x80 != 0, h[0] & 0x0f, h[1] & 0x80 != 0);
    if !fin || !masked {
        return None;
    }
    let len = match h[1] & 0x7f {
        126 => {
            let mut b = [0u8; 2];
            r.read_exact(&mut b).ok()?;
            u16::from_be_bytes(b) as usize
        }
        127 => return None,
        n => n as usize,
    };
    if len > 8 * 1024 {
        return None;
    }
    let mut mask = [0u8; 4];
    r.read_exact(&mut mask).ok()?;
    let mut p = vec![0u8; len];
    r.read_exact(&mut p).ok()?;
    for (i, b) in p.iter_mut().enumerate() {
        *b ^= mask[i % 4];
    }
    Some((opcode, p))
}

// ------------------------------------------------------------------ subscriptions
#[derive(Default)]
struct Subs {
    /// battle room: (code, room token, events already sent)
    room: Option<(String, String, usize)>,
    room_v: u64,
    queue: bool,
    queue_v: u64,
    queue_sent: Option<Instant>,
    board: bool,
    board_key: (u64, crate::Counts),
    /// something changed: send everything subscribed again (a new subscription)
    dirty: bool,
}

/// serve an upgraded connection until it closes. `r` holds the same socket as `s` (reading side).
pub fn serve(mut s: TcpStream, r: BufReader<TcpStream>, req: Req, key: &str) {
    let resp = format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n", accept_key(key));
    if s.write_all(resp.as_bytes()).is_err() {
        return;
    }
    let _ = s.set_write_timeout(Some(Duration::from_secs(15)));
    let uid = req.user().map(|u| u.id);
    let subs = Arc::new(Mutex::new(Subs::default()));
    let closed = Arc::new(AtomicBool::new(false));

    // reader: subscription messages from the page; the browser answers our pings by itself
    {
        let subs = subs.clone();
        let closed = closed.clone();
        let mut r = r;
        let _ = r.get_ref().set_read_timeout(Some(Duration::from_secs(70)));
        let ip = req.ip.clone();
        let spawned = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || {
            while let Some((op, p)) = read_frame(&mut r) {
                match op {
                    0x8 => break,
                    0x1 => {
                        // a page sends a handful of these; a flood is cut off
                        if crate::accounts::limited(&format!("ws:{ip}"), 300, 60) {
                            break;
                        }
                        let Ok(m) = serde_json::from_slice::<Value>(&p) else { break };
                        let mut g = subs.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(room) = m.get("room") {
                            g.room = room.as_str().filter(|c| c.len() <= 16).map(|c| {
                                let tok = m["token"].as_str().unwrap_or("").chars().take(128).collect::<String>();
                                (c.to_string(), tok, m["since"].as_u64().unwrap_or(0) as usize)
                            });
                            g.room_v = 0;
                        }
                        if let Some(q) = m.get("queue").and_then(|q| q.as_bool()) {
                            g.queue = q;
                            g.queue_v = 0;
                            g.queue_sent = None;
                        }
                        if let Some(b) = m.get("board").and_then(|b| b.as_bool()) {
                            g.board = b;
                            g.board_key = (0, [(usize::MAX, 0); 2]);
                        }
                        g.dirty = true;
                        drop(g);
                        hub().cv.notify_all();
                    }
                    _ => {} // pong / ping / binary: ignore
                }
            }
            closed.store(true, Ordering::SeqCst);
            hub().cv.notify_all();
        });
        if spawned.is_err() {
            return;
        }
    }

    // writer: wake on any lobby change (and at least every second for the leaderboard), push what changed
    let mut last_ping = Instant::now();
    while !closed.load(Ordering::SeqCst) {
        // logged out, banned, deleted or password changed: the open socket ends too
        if uid.is_some() && req.user().is_none() {
            break;
        }
        let mut out: Vec<String> = Vec::new();
        {
            let mut lb = lobby();
            let mut g = subs.lock().unwrap_or_else(|e| e.into_inner());
            g.dirty = false;
            // battle room
            if let Some((code, tok, since)) = g.room.clone() {
                let changed = lb.rooms.get(&code).map_or(true, |rm| rm.version > g.room_v);
                if changed {
                    let mut msg = crate::state_json(&lb, &code, &tok, since);
                    match msg.get("v").and_then(|v| v.as_u64()) {
                        Some(v) => {
                            g.room_v = v;
                            let total = msg["total"].as_u64().unwrap_or(0) as usize;
                            g.room = Some((code, tok, total));
                        }
                        None => g.room = None, // error (room gone / not a player): send it once
                    }
                    msg["t"] = json!("state");
                    out.push(msg.to_string());
                }
            }
            // ranked queue (also keeps this player's queue spot alive, like the HTTP poll does)
            if g.queue {
                match uid {
                    None => {
                        g.queue = false;
                        out.push(json!({"t": "queue", "error": "log in first"}).to_string());
                    }
                    Some(id) => {
                        if let Some(q) = lb.queue.iter_mut().find(|q| q.uid == id) {
                            q.seen = Instant::now();
                        }
                        let game = lb.active.contains_key(&id);
                        // also every 5 s while searching, so the page's wait timer keeps counting
                        let stale = g.queue_sent.map_or(true, |t| t.elapsed() >= Duration::from_secs(5));
                        if lb.version != g.queue_v || game || stale {
                            g.queue_sent = Some(Instant::now());
                            let mut msg = crate::queue_json(&lb, id);
                            g.queue_v = lb.version;
                            if game {
                                g.queue = false; // the page stops listening once it has its match
                            }
                            msg["t"] = json!("queue");
                            out.push(msg.to_string());
                        }
                    }
                }
            }
            // leaderboard: accounts version, queue size and live battles
            if g.board {
                let counts = crate::ladder_counts(&lb);
                drop(lb);
                let dv = crate::db().version;
                if (dv, counts) != g.board_key {
                    g.board_key = (dv, counts);
                    let mut msg = crate::board_json(uid, counts);
                    msg["t"] = json!("board");
                    out.push(msg.to_string());
                }
            }
        }
        for m in &out {
            if write_frame(&mut s, 0x1, m.as_bytes()).is_err() {
                closed.store(true, Ordering::SeqCst);
            }
        }
        // keep the connection open through proxies (and notice dead clients)
        if last_ping.elapsed() > Duration::from_secs(25) {
            last_ping = Instant::now();
            if write_frame(&mut s, 0x9, b"").is_err() {
                break;
            }
        }
        // wait for the next lobby change (room moves, queue changes) or 1 s
        let lb = lobby();
        if !closed.load(Ordering::SeqCst) && !subs.lock().unwrap_or_else(|e| e.into_inner()).dirty {
            let _ = hub().cv.wait_timeout(lb, Duration::from_secs(1));
        }
    }
    let _ = write_frame(&mut s, 0x8, b"");
    let _ = s.shutdown(std::net::Shutdown::Both);
}
