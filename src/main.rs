//! Monsterpatch PvP: a small room server around the sim's battle engine.
//! std-only HTTP (no web framework): static files from web/, JSON API under /api/.
//! Two players join a room with a team-builder squad; at each MoN's turn its owner picks the move.
mod data;
mod engine;
mod names;
mod rng;

use data::*;
use engine::{Battle, PvpStep};
use rng::PyRandom;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type B = Battle<'static, 'static, PyRandom>;

struct Player {
    token: String,
    name: String,
}

struct Room {
    players: [Option<Player>; 2],
    teams: [Option<Vec<(&'static Spec, u8)>>; 2],
    vsai: bool,
    battle: Option<B>,
    /// each event as seen by side 0 and side 1 (hidden information differs)
    events: Vec<[Value; 2]>,
    waiting: Option<(usize, Vec<usize>)>,
    over: Option<i32>,
    version: u64,
    last: Instant,
}

struct Hub {
    rooms: Mutex<HashMap<String, Room>>,
    cv: Condvar,
}

static GAME: OnceLock<&'static Game> = OnceLock::new();
static RAW: OnceLock<Value> = OnceLock::new();
static DEX: OnceLock<String> = OnceLock::new();
static HUB: OnceLock<Hub> = OnceLock::new();
/// passives that can be bred onto any mon: every mon's starting passive (the sim's starter_pool.json)
static BRED_POOL: OnceLock<Vec<String>> = OnceLock::new();
/// bred passives the sim only allows on a mon in the front (builds.rs FRONT_ONLY)
const FRONT_ONLY: [&str; 2] = ["BUSHIDO", "BRUISER"];
fn bred_pool() -> &'static Vec<String> {
    BRED_POOL.get_or_init(|| {
        let data = std::env::var("MPPVP_DATA").unwrap_or_else(|_| "data/game_data.json".into());
        let path = std::path::Path::new(&data).with_file_name("starter_pool.json");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).expect("data/starter_pool.json")).unwrap();
        v.as_object().unwrap().keys().cloned().collect()
    })
}
static SEED: Mutex<u64> = Mutex::new(0);

fn g() -> &'static Game {
    GAME.get().unwrap()
}
fn hub() -> &'static Hub {
    HUB.get().unwrap()
}

fn rand_u64() -> u64 {
    let mut s = SEED.lock().unwrap();
    let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() as u64;
    *s = s.wrapping_mul(6364136223846793005).wrapping_add(t | 1);
    let mut x = *s ^ t.rotate_left(17);
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51afd7ed558ccd);
    x ^= x >> 33;
    x
}

fn room_code() -> String {
    const A: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    (0..5).map(|_| A[(rand_u64() % A.len() as u64) as usize] as char).collect()
}

/// sprite / builder number: 001.. for regular MoNs, L01.. for the legendaries (ids 217+)
fn dex_no(id: i64) -> String {
    if id >= 217 { format!("L{:02}", id - 216) } else { format!("{:03}", id + 1) }
}

fn tgt_name(t: Tgt) -> &'static str {
    match t {
        Tgt::SE => "Single Enemy",
        Tgt::FE => "Front Enemies",
        Tgt::BE => "Back Enemies",
        Tgt::AE => "All Enemies",
        Tgt::RE => "Random Enemy",
        Tgt::SA => "Single Ally",
        Tgt::FA => "Front Allies",
        Tgt::BA => "Back Allies",
        Tgt::AA => "All Allies",
        Tgt::RA => "Random Ally",
        Tgt::S => "Self",
    }
}

// ------------------------------------------------------------------ teams
const DEFAULT_SLOTS: [u8; 4] = [1, 2, 3, 4]; // top back, top front, bottom back, bottom front

fn grade(s: &str) -> f64 {
    match s { "A" => 0.9, "B" => 0.85, "C" => 0.8, "D" => 0.75, _ => 1.0 }
}

/// a team-builder squad (EXPORT SQUAD json) -> battle specs with their slots
fn parse_team(v: &Value) -> Result<Vec<(Spec, u8)>, String> {
    let g = g();
    let arr = v.as_array().ok_or("team must be a list of MoNs (team builder EXPORT SQUAD file)")?;
    let mut out: Vec<(Spec, u8)> = Vec::new();
    let mut used_slots: Vec<u8> = Vec::new();
    for s in arr {
        let mon = s["mon"].as_str().unwrap_or("").trim();
        if mon.is_empty() {
            continue;
        }
        if out.len() == 4 {
            return Err("a team has at most 4 MoNs".into());
        }
        // "009 Gaiazard" / "L01 Raivern" -> "Gaiazard" / "Raivern"
        let name = match mon.split_once(' ') {
            Some((a, b)) if a.chars().any(|c| c.is_ascii_digit()) => b.trim(),
            _ => mon,
        };
        let sparkly = s["sparkle"].as_bool().unwrap_or(false);
        let key = if sparkly { format!("{name} (Sparkly)") } else { name.to_string() };
        let ei = match g.by_key.get(&key) {
            Some(&i) if !g.entries[i].forced => i,
            _ => return Err(format!("{key} is not in the PvP roster yet (only fully evolved MoNs are in the battle data)")),
        };
        let e = &g.entries[ei];
        let learn = Game::learnable(e);
        let mut moves: Vec<String> = Vec::new();
        for m in s["moves"].as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
            let m = m.as_str().unwrap_or("").trim().to_uppercase();
            if m.is_empty() || moves.contains(&m) {
                continue;
            }
            if !g.moves.contains_key(&m) {
                return Err(format!("{key}: unknown move {m}"));
            }
            if !learn.contains(&m) {
                return Err(format!("{key} can't learn {m}"));
            }
            moves.push(m);
        }
        if moves.is_empty() {
            return Err(format!("{key} needs at least one move"));
        }
        let legal = Game::legal_passives(e);
        let mut passives: Vec<String> = Vec::new();
        let mut bred: Option<String> = None;
        for p in s["passives"].as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
            let p = p.as_str().unwrap_or("").trim().to_uppercase();
            if p.is_empty() || passives.contains(&p) {
                continue;
            }
            if !g.pid.contains_key(&p) {
                return Err(format!("{key}: unknown passive {p}"));
            }
            if !legal.contains(&p) {
                // breeding: same rule as the sim, one passed-down passive taken from the mons' starting passives
                if !bred_pool().contains(&p) {
                    return Err(format!("{key} can't have {p} (not in its passives, and only starting passives can be bred)"));
                }
                if let Some(b) = &bred {
                    return Err(format!("{key} can only have one bred passive ({b} and {p} are both outside its own passives)"));
                }
                bred = Some(p.clone());
            }
            passives.push(p);
        }
        let item = match s["item"].as_str().map(|x| x.trim().to_uppercase()) {
            None => None,
            Some(x) if x.is_empty() || x == "NONE" => None,
            Some(x) => {
                if !g.iid.contains_key(&x) {
                    return Err(format!("{key}: unknown item {x}"));
                }
                if x == "CHAMPION RING" {
                    return Err("CHAMPION RING is not allowed".into());
                }
                Some(x)
            }
        };
        let vibe = s["vibe"].as_str().and_then(|x| x.split_whitespace().next()).map(|x| x.to_string()).filter(|x| g.vibes.contains_key(x));
        let mut growth = [0i64; 6];
        let mut grades = [1.0f64; 6];
        for (i, st) in STATS.iter().enumerate() {
            let o = &s["stats"][*st];
            growth[i] = match &o["growth"] {
                Value::String(x) => x.parse().unwrap_or(0),
                Value::Number(n) => n.as_i64().unwrap_or(0),
                _ => 0,
            }
            .clamp(0, 10);
            grades[i] = grade(o["grade"].as_str().unwrap_or("S"));
        }
        if growth.iter().sum::<i64>() > 5 {
            return Err(format!("{key}: more than 5 growth points"));
        }
        let slot = match s["slot"].as_u64() {
            Some(x) if (1..=4).contains(&x) && !used_slots.contains(&(x as u8)) => x as u8,
            _ => *DEFAULT_SLOTS.iter().find(|x| !used_slots.contains(x)).unwrap(),
        };
        if let Some(b) = &bred {
            if FRONT_ONLY.contains(&b.as_str()) && slot % 2 == 1 {
                return Err(format!("{key}: bred {b} only works in the front, but it's placed in the back"));
            }
        }
        used_slots.push(slot);
        out.push((g.compile_custom(&key, &passives, &growth, &grades, &vibe, &moves, &item), slot));
    }
    if out.is_empty() {
        return Err("the team is empty".into());
    }
    Ok(out)
}

fn leak_team(t: Vec<(Spec, u8)>) -> Vec<(&'static Spec, u8)> {
    let slots: Vec<u8> = t.iter().map(|x| x.1).collect();
    let specs: &'static [Spec] = Box::leak(t.into_iter().map(|x| x.0).collect::<Vec<_>>().into_boxed_slice());
    specs.iter().zip(slots).collect()
}

// ------------------------------------------------------------------ views
fn mon_view(b: &B, i: usize, viewer: usize) -> Value {
    let g = g();
    let m = &b.mons[i];
    let e = &g.entries[g.by_key[&m.spec.key]];
    let own = m.side == viewer;
    let pct = |x: i64| (x as f64 * 1000.0 / m.maxhp as f64).round() / 10.0;
    let buffs: Vec<Value> = (0..N_BUFFS).filter(|&k| m.buffs[k] != 0).map(|k| json!([BUFFS[k], m.buffs[k]])).collect();
    let debuffs: Vec<Value> = (0..N_DEBUFFS).filter(|&k| m.debuffs[k] != 0).map(|k| json!([DEBUFFS[k], m.debuffs[k]])).collect();
    let moves: Vec<Value> = if own {
        m.spec.moves.iter().enumerate().map(|(k, mv)| json!({"name": mv.name, "cd": m.cds[k], "maxcd": mv.cd})).collect()
    } else {
        m.k_moves.iter().map(|&k| json!({"name": m.spec.moves[k].name})).collect()
    };
    let passives: Vec<&str> = if own {
        m.spec.passives.iter().map(|&p| g.pnames[p as usize].as_str()).collect()
    } else {
        m.k_pass.iter().map(|&p| g.pnames[p as usize].as_str()).collect()
    };
    let item = if m.spec.item != names::it::NONE && (own || m.k_item) { Some(g.inames[m.spec.item as usize].as_str()) } else { None };
    json!({
        "i": i, "side": m.side, "slot": m.slot, "key": m.spec.key, "name": e.mon,
        "sprite": format!("assets/{}_{}.png", dex_no(e.id), if e.sparkly { "s" } else { "n" }),
        "houses": m.spec.houses.iter().map(|&h| g.houses[h].as_str()).collect::<Vec<_>>(),
        "alive": m.alive,
        "hp": if own { json!(m.hp) } else { json!(pct(m.hp)) },
        "maxhp": if own { m.maxhp } else { 100 },
        "shield": if own { json!(m.shield) } else { json!(pct(m.shield)) },
        "pct": pct(m.hp), "shieldPct": pct(m.shield),
        // exact numbers for both sides, so damage shows as a number like in the game (user, Dec 18)
        "hpRaw": m.hp, "shieldRaw": m.shield, "maxhpRaw": m.maxhp,
        "buffs": buffs, "debuffs": debuffs, "meter": (m.meter * 10.0).round() / 10.0,
        "moves": moves, "passives": passives, "item": item,
        "stats": if own { json!(m.spec.stats) } else { Value::Null },
    })
}

fn state_view(b: &B, viewer: usize) -> Value {
    json!({
        "mons": (0..b.mons.len()).map(|i| mon_view(b, i, viewer)).collect::<Vec<_>>(),
        "tokens": [b.tokens[0].iter().enumerate().map(|(k, &n)| json!([TOKENS[k], n])).collect::<Vec<_>>(),
                   b.tokens[1].iter().enumerate().map(|(k, &n)| json!([TOKENS[k], n])).collect::<Vec<_>>()],
        "turn": b.turn_count,
    })
}

fn push_event(events: &mut Vec<[Value; 2]>, b: &B, info: Value) {
    let mk = |v: usize| json!({"info": info, "state": state_view(b, v)});
    events.push([mk(0), mk(1)]);
}

/// play automatic turns (and the AI's turns in a vs-AI room) until a player must choose or the battle ends
fn advance(room: &mut Room) {
    let Room { battle, events, waiting, over, vsai, .. } = room;
    let b = battle.as_mut().unwrap();
    loop {
        match b.pvp_next() {
            PvpStep::Over(w) => {
                *over = Some(w);
                push_event(events, b, json!({"t": "end", "winner": w}));
                break;
            }
            PvpStep::Auto(m, why) => push_event(events, b, json!({"t": "skip", "actor": m, "why": why})),
            PvpStep::Need(m, avail) => {
                push_event(events, b, json!({"t": "turn", "actor": m}));
                if *vsai && b.mons[m].side == 1 {
                    let (idx, tgt) = b.pvp_ai(m);
                    let name = b.mons[m].spec.moves[idx].name.clone();
                    b.pvp_act(m, idx, tgt);
                    push_event(events, b, json!({"t": "move", "actor": m, "move": name, "target": tgt}));
                    continue;
                }
                *waiting = Some((m, avail));
                break;
            }
        }
    }
}

fn start_battle(room: &mut Room) {
    let a = room.teams[0].clone().unwrap();
    let c = room.teams[1].clone().unwrap();
    let mut b: B = Battle::new(g(), &a, &c, PyRandom::new(rand_u64() % 1_000_000_007));
    b.pvp_start();
    room.battle = Some(b);
    let b = room.battle.as_ref().unwrap();
    push_event(&mut room.events, b, json!({"t": "start"}));
    advance(room);
}

fn need_view(room: &Room, side: usize) -> Value {
    let (Some(b), Some((m, avail))) = (room.battle.as_ref(), room.waiting.as_ref()) else { return Value::Null };
    if b.mons[*m].side != side {
        return json!({"actor": m, "mine": false, "order": b.pvp_order(*m, 8)});
    }
    let mon = &b.mons[*m];
    let moves: Vec<Value> = mon.spec.moves.iter().enumerate().map(|(k, mv)| {
        let ok = avail.contains(&k);
        json!({"idx": k, "name": mv.name, "ok": ok, "cd": mon.cds[k],
               "target": tgt_name(b.pvp_target_kind(*m, k)), "targets": if ok { b.pvp_targets(*m, k) } else { vec![] }})
    }).collect();
    json!({"actor": m, "mine": true, "moves": moves, "order": b.pvp_order(*m, 8)})
}

// ------------------------------------------------------------------ API
fn err(msg: &str) -> (u16, Value) {
    (400, json!({"error": msg}))
}

fn side_of(room: &Room, token: &str) -> Option<usize> {
    (0..2).find(|&s| room.players[s].as_ref().is_some_and(|p| p.token == token))
}

fn touch(room: &mut Room) {
    room.version += 1;
    room.last = Instant::now();
}

fn api_create(body: &Value) -> (u16, Value) {
    let team = match parse_team(&body["team"]) {
        Ok(t) => t,
        Err(e) => return err(&e),
    };
    let vsai = body["vsai"].as_bool().unwrap_or(false);
    let ai_team = if vsai {
        match parse_team(&body["aiTeam"]) {
            Ok(t) => Some(t),
            Err(e) => return err(&format!("AI team: {e}")),
        }
    } else {
        None
    };
    let mut rooms = hub().rooms.lock().unwrap();
    rooms.retain(|_, r| r.last.elapsed() < Duration::from_secs(3 * 3600));
    let mut code = room_code();
    while rooms.contains_key(&code) {
        code = room_code();
    }
    let token = format!("{:016x}", rand_u64());
    let name = body["name"].as_str().unwrap_or("Player 1").chars().take(24).collect::<String>();
    let mut room = Room {
        players: [Some(Player { token: token.clone(), name }), None],
        teams: [Some(leak_team(team)), None],
        vsai, battle: None, events: Vec::new(), waiting: None, over: None, version: 1, last: Instant::now(),
    };
    if let Some(t) = ai_team {
        room.players[1] = Some(Player { token: format!("{:016x}", rand_u64()), name: "AI".into() });
        room.teams[1] = Some(leak_team(t));
        start_battle(&mut room);
    }
    rooms.insert(code.clone(), room);
    (200, json!({"room": code, "token": token, "side": 0}))
}

fn api_join(body: &Value) -> (u16, Value) {
    let code = body["room"].as_str().unwrap_or("").trim().to_uppercase();
    let team = match parse_team(&body["team"]) {
        Ok(t) => t,
        Err(e) => return err(&e),
    };
    let mut rooms = hub().rooms.lock().unwrap();
    let Some(room) = rooms.get_mut(&code) else { return err("no room with that code") };
    if room.players[1].is_some() {
        return err("that room is full");
    }
    let token = format!("{:016x}", rand_u64());
    let name = body["name"].as_str().unwrap_or("Player 2").chars().take(24).collect::<String>();
    room.players[1] = Some(Player { token: token.clone(), name });
    room.teams[1] = Some(leak_team(team));
    start_battle(room);
    touch(room);
    hub().cv.notify_all();
    (200, json!({"room": code, "token": token, "side": 1}))
}

fn api_act(body: &Value) -> (u16, Value) {
    let code = body["room"].as_str().unwrap_or("");
    let token = body["token"].as_str().unwrap_or("");
    let mut rooms = hub().rooms.lock().unwrap();
    let Some(room) = rooms.get_mut(code) else { return err("no such room") };
    let Some(side) = side_of(room, token) else { return err("not a player in this room") };
    if room.over.is_some() {
        return err("the battle is over");
    }
    let Some((m, avail)) = room.waiting.clone() else { return err("not waiting for a move") };
    let b = room.battle.as_mut().unwrap();
    if b.mons[m].side != side {
        return err("it's not your turn");
    }
    let idx = body["move"].as_u64().unwrap_or(99) as usize;
    if !avail.contains(&idx) {
        return err("that move can't be used now");
    }
    let legal = b.pvp_targets(m, idx);
    let tgt = body["target"].as_u64().map(|x| x as usize);
    let tgt = if legal.is_empty() {
        None
    } else {
        match tgt {
            Some(t) if legal.contains(&t) => Some(t),
            _ => return err("pick a legal target"),
        }
    };
    let name = b.mons[m].spec.moves[idx].name.clone();
    b.pvp_act(m, idx, tgt);
    push_event(&mut room.events, room.battle.as_ref().unwrap(), json!({"t": "move", "actor": m, "move": name, "target": tgt}));
    room.waiting = None;
    advance(room);
    touch(room);
    hub().cv.notify_all();
    (200, json!({"ok": true}))
}

fn api_forfeit(body: &Value) -> (u16, Value) {
    let code = body["room"].as_str().unwrap_or("");
    let token = body["token"].as_str().unwrap_or("");
    let mut rooms = hub().rooms.lock().unwrap();
    let Some(room) = rooms.get_mut(code) else { return err("no such room") };
    let Some(side) = side_of(room, token) else { return err("not a player in this room") };
    if room.over.is_none() {
        let w = 1 - side as i32;
        room.over = Some(w);
        room.waiting = None;
        if let Some(b) = room.battle.as_ref() {
            push_event(&mut room.events, b, json!({"t": "end", "winner": w, "forfeit": side}));
        }
        touch(room);
        hub().cv.notify_all();
    }
    (200, json!({"ok": true}))
}

/// long poll: returns as soon as the room version is past `v` (or after ~20 s)
fn api_state(q: &HashMap<String, String>) -> (u16, Value) {
    let code = q.get("room").map(|s| s.as_str()).unwrap_or("");
    let token = q.get("token").map(|s| s.as_str()).unwrap_or("");
    let v: u64 = q.get("v").and_then(|x| x.parse().ok()).unwrap_or(0);
    let since: usize = q.get("since").and_then(|x| x.parse().ok()).unwrap_or(0);
    let h = hub();
    let mut rooms = h.rooms.lock().unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let Some(room) = rooms.get(code) else { return err("no such room") };
        let Some(side) = side_of(room, token) else { return err("not a player in this room") };
        if room.version > v || Instant::now() >= deadline {
            let names: Vec<Value> = room.players.iter().map(|p| p.as_ref().map(|p| json!(p.name)).unwrap_or(Value::Null)).collect();
            let ev: Vec<&Value> = room.events.iter().skip(since).map(|e| &e[side]).collect();
            return (200, json!({
                "v": room.version, "side": side, "players": names, "vsai": room.vsai,
                "started": room.battle.is_some(), "events": ev, "total": room.events.len(),
                "need": need_view(room, side), "over": room.over,
            }));
        }
        let left = deadline.saturating_duration_since(Instant::now());
        rooms = h.cv.wait_timeout(rooms, left).unwrap().0;
    }
}

// ------------------------------------------------------------------ HTTP
fn respond(s: &mut TcpStream, code: u16, ctype: &str, body: &[u8]) {
    let reason = match code { 200 => "OK", 404 => "Not Found", _ => "Bad Request" };
    let head = format!("HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n", body.len());
    let _ = s.write_all(head.as_bytes());
    let _ = s.write_all(body);
}

fn web_dir() -> String {
    std::env::var("MPPVP_WEB").unwrap_or_else(|_| "web".into())
}

fn serve_static(s: &mut TcpStream, path: &str) {
    let p = if path == "/" { "/index.html" } else { path };
    if p.contains("..") || p.contains('\\') {
        return respond(s, 404, "text/plain", b"not found");
    }
    let file = format!("{}{}", web_dir(), p);
    match std::fs::read(&file) {
        Ok(b) => {
            let ct = match p.rsplit('.').next().unwrap_or("") {
                "html" => "text/html; charset=utf-8",
                "js" => "application/javascript; charset=utf-8",
                "css" => "text/css; charset=utf-8",
                "png" => "image/png",
                "json" => "application/json",
                _ => "application/octet-stream",
            };
            respond(s, 200, ct, &b)
        }
        Err(_) => respond(s, 404, "text/plain", b"not found"),
    }
}

fn handle(mut s: TcpStream) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(15)));
    let mut r = BufReader::new(s.try_clone().unwrap());
    let mut line = String::new();
    if r.read_line(&mut line).is_err() {
        return;
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let mut len = 0usize;
    loop {
        let mut h = String::new();
        if r.read_line(&mut h).is_err() || h == "\r\n" || h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                len = v.trim().parse().unwrap_or(0).min(1 << 20);
            }
        }
    }
    let mut body = vec![0u8; len];
    if len > 0 && r.read_exact(&mut body).is_err() {
        return;
    }
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let q: HashMap<String, String> = query.split('&').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let jb: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let res = match (method.as_str(), path) {
        ("GET", "/api/dex") => return respond(&mut s, 200, "application/json", DEX.get().unwrap().as_bytes()),
        ("GET", "/api/state") => api_state(&q),
        ("POST", "/api/create") => api_create(&jb),
        ("POST", "/api/join") => api_join(&jb),
        ("POST", "/api/act") => api_act(&jb),
        ("POST", "/api/forfeit") => api_forfeit(&jb),
        ("GET", _) => return serve_static(&mut s, path),
        _ => (404, json!({"error": "not found"})),
    };
    respond(&mut s, res.0, "application/json", res.1.to_string().as_bytes());
}

fn build_dex(raw: &Value) -> String {
    let g = g();
    let entries: Vec<Value> = raw["entries"].as_array().unwrap().iter().filter(|e| g.by_key.get(e["key"].as_str().unwrap()).is_some_and(|&i| !g.entries[i].forced)).map(|e| {
        let id = e["id"].as_i64().unwrap();
        let mut e = e.clone();
        e["sprite"] = json!(format!("assets/{}_{}.png", dex_no(id), if e["sparkly"].as_bool().unwrap_or(false) { "s" } else { "n" }));
        e["builderName"] = json!(format!("{} {}", dex_no(id), e["mon"].as_str().unwrap()));
        e
    }).collect();
    json!({"entries": entries, "moves": raw["moves"], "passives": raw["passives"], "items": raw["items"], "vibes": raw["vibes"], "chart": raw["chart"]}).to_string()
}

fn main() {
    // the look-ahead AI for vs-AI rooms
    std::env::set_var("MONSIM_LOOK_AI", "1");
    let data = std::env::var("MPPVP_DATA").unwrap_or_else(|_| "data/game_data.json".into());
    let game: &'static Game = Box::leak(Box::new(Game::load(&data)));
    GAME.set(game).ok();
    let raw: Value = serde_json::from_str(&std::fs::read_to_string(&data).unwrap()).unwrap();
    DEX.set(build_dex(&raw)).ok();
    RAW.set(raw).ok();
    HUB.set(Hub { rooms: Mutex::new(HashMap::new()), cv: Condvar::new() }).ok();
    if let Ok(f) = std::env::var("MPPVP_SELFTEST") {
        // debug: {"a": squad, "b": squad, "seed": n, "acts": [[move, target], ...]} -> print every step
        let v: Value = serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap();
        let a = leak_team(parse_team(&v["a"]).unwrap());
        let c = leak_team(parse_team(&v["b"]).unwrap());
        let mut b: B = Battle::new(g(), &a, &c, PyRandom::new(v["seed"].as_u64().unwrap_or(1)));
        b.pvp_start();
        let hp = |b: &B| b.mons.iter().map(|m| format!("{}:{}/{}", m.spec.key, m.hp, m.shield)).collect::<Vec<_>>().join(" ");
        println!("start {}", hp(&b));
        for _ in 0..12 {
            match b.pvp_next() {
                PvpStep::Over(w) => { println!("over {w}"); break; }
                PvpStep::Auto(m, why) => println!("auto {m} {why}"),
                PvpStep::Need(m, _) => {
                    let (i, t) = if b.mons[m].side == 0 { let t = b.pvp_targets(m, 1); (1, t.first().copied()) } else { b.pvp_ai(m) };
                    println!("{} uses {} on {:?} legal {:?}", b.mons[m].spec.key, b.mons[m].spec.moves[i].name, t, b.pvp_targets(m, i));
                    b.pvp_act(m, i, t);
                    println!("   {}", hp(&b));
                }
            }
        }
        return;
    }
    let port = std::env::var("PORT").unwrap_or_else(|_| "8080".into());
    let l = TcpListener::bind(format!("0.0.0.0:{port}")).expect("bind");
    println!("Monsterpatch PvP on http://localhost:{port}");
    for s in l.incoming().flatten() {
        std::thread::spawn(move || handle(s));
    }
}
