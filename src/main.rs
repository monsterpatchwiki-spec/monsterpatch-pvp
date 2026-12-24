//! Monsterpatch PvP: a small game server around the sim's battle engine.
//! std-only HTTP (no web framework): static files from web/, JSON API under /api/.
//! Ranked (accounts, matchmaking, Elo, live leaderboard), friendly rooms with codes, practice vs the AI.
mod accounts;
mod data;
mod engine;
mod names;
mod rng;
mod ws;

use accounts::{store, Db, Op, User};
use data::*;
use engine::{Battle, PvpStep};
use rng::PyRandom;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

type B = Battle<'static, 'static, PyRandom>;

/// seconds a ranked player has for each move; running out loses the battle
const TURN_SECS: u64 = 45;
/// the turn clock starts once the player's screen has finished the animations and shows the moves
/// (POST /api/ready); if that never comes it starts by itself after this many seconds
const READY_GRACE_SECS: u64 = 30;
const MAX_ROOMS: usize = 500;
// each open page holds one WebSocket (or, without one, 1-2 long polls) plus short requests
const MAX_CONNECTIONS: usize = 1500;

struct Player {
    token: String,
    name: String,
    uid: Option<i64>,
}

struct Room {
    // NOTE field order: `battle` and `teams` borrow the specs in `owned`, so Drop clears them first
    battle: Option<B>,
    teams: [Option<Vec<(&'static Spec, u8)>>; 2],
    owned: Vec<*mut [Spec]>,
    players: [Option<Player>; 2],
    /// the teams as they are recorded for the admin page, and whether that is done
    sheets: [Value; 2],
    recorded: bool,
    vsai: bool,
    /// vs AI: the game's own AI plays instead of the Princess AI (the sim's)
    game_ai: bool,
    ranked: bool,
    /// ranked: which ladder (accounts::RESTRICTED / UNRESTRICTED)
    mode: usize,
    rated: bool,
    /// rating changes once a ranked battle is recorded
    result: Value,
    /// each event as seen by side 0 and side 1 (hidden information differs)
    events: Vec<[Value; 2]>,
    waiting: Option<(usize, Vec<usize>)>,
    over: Option<i32>,
    how: String,
    /// ranked: the side whose move is awaited and when its time runs out
    deadline: Option<(usize, Instant)>,
    /// false while the turn clock waits for the mover's screen (deadline then includes READY_GRACE_SECS)
    clock_ready: bool,
    version: u64,
    last: Instant,
}
// Room owns raw pointers to its specs (freed in Drop); nothing else holds them, so moving it between
// threads is safe
unsafe impl Send for Room {}
impl Drop for Room {
    fn drop(&mut self) {
        self.battle = None;
        self.teams = [None, None];
        for p in self.owned.drain(..) {
            unsafe { drop(Box::from_raw(p)) };
        }
    }
}
impl Room {
    fn new(vsai: bool, ranked: bool) -> Room {
        Room { battle: None, teams: [None, None], owned: Vec::new(), players: [None, None], sheets: [Value::Null, Value::Null], recorded: false, vsai, game_ai: false, ranked, mode: 0, rated: false,
               result: Value::Null, events: Vec::new(), waiting: None, over: None, how: String::new(), deadline: None, clock_ready: false,
               version: 1, last: Instant::now() }
    }
    /// keep a parsed team in this room; the battle borrows it until the room is dropped
    fn own_team(&mut self, t: Vec<(Spec, u8)>) -> Vec<(&'static Spec, u8)> {
        let slots: Vec<u8> = t.iter().map(|x| x.1).collect();
        let p: *mut [Spec] = Box::into_raw(t.into_iter().map(|x| x.0).collect::<Vec<_>>().into_boxed_slice());
        self.owned.push(p);
        let specs: &'static [Spec] = unsafe { &*p };
        specs.iter().zip(slots).collect()
    }
}

struct QEntry {
    mode: usize,
    uid: i64,
    name: String,
    rating: f64,
    team: Vec<(Spec, u8)>,
    sheet: Value,
    since: Instant,
    seen: Instant,
}

struct Lobby {
    rooms: HashMap<String, Room>,
    queue: Vec<QEntry>,
    /// user id -> their current ranked room (code, token, side)
    active: HashMap<i64, (String, String, usize)>,
    version: u64,
}

struct Hub {
    lobby: Mutex<Lobby>,
    cv: Condvar,
}

static GAME: OnceLock<&'static Game> = OnceLock::new();
static RAW: OnceLock<Value> = OnceLock::new();
static DEX: OnceLock<String> = OnceLock::new();
static HUB: OnceLock<Hub> = OnceLock::new();
static CONNS: AtomicUsize = AtomicUsize::new(0);

fn g() -> &'static Game {
    GAME.get().unwrap()
}
fn hub() -> &'static Hub {
    HUB.get().unwrap()
}
fn lobby() -> MutexGuard<'static, Lobby> {
    hub().lobby.lock().unwrap_or_else(|e| e.into_inner())
}
fn db() -> MutexGuard<'static, Db> {
    store().db.lock().unwrap_or_else(|e| e.into_inner())
}

/// OS randomness (room codes, room tokens, battle seeds)
fn rand_u64() -> u64 {
    let mut b = [0u8; 8];
    getrandom::getrandom(&mut b).expect("OS random");
    u64::from_le_bytes(b)
}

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
        let slot = match s["slot"].as_u64() {
            Some(x) if (1..=4).contains(&x) && !used_slots.contains(&(x as u8)) => x as u8,
            _ => *DEFAULT_SLOTS.iter().find(|x| !used_slots.contains(x)).unwrap(),
        };
        let e = &g.entries[ei];
        // the game's build: the starting move, one pick per level-up row (move / stat / passive), and one
        // starting passive, which is one of the mon's own or one bred from another mon's starting passives
        // (sim builds.rs start_options). Everything below is checked against that, one pick per row.
        let opts = |r: &Row| { let mut v = r.options.clone(); if let Some(x) = &r.secret { v.push(x.clone()); } v };
        let move_rows: Vec<Vec<String>> = e.rows.iter().filter(|r| r.kind == RowKind::Move).map(opts).collect();
        let pass_rows: Vec<Vec<String>> = e.rows.iter().filter(|r| r.kind == RowKind::Passive).map(opts).collect();
        let stat_rows: Vec<Vec<String>> = e.rows.iter().filter(|r| r.kind == RowKind::Stat).map(opts).collect();
        let mut moves: Vec<String> = Vec::new();
        for m in s["moves"].as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
            let m = m.as_str().unwrap_or("").trim().to_uppercase();
            if m.is_empty() || moves.contains(&m) {
                continue;
            }
            if !g.moves.contains_key(&m) {
                return Err(format!("{key}: unknown move {m}"));
            }
            if m != e.starting_move && !move_rows.iter().any(|r| r.contains(&m)) {
                return Err(format!("{key} can't learn {m}"));
            }
            moves.push(m);
        }
        if moves.is_empty() {
            return Err(format!("{key} needs at least one move"));
        }
        if moves.len() > 4 {
            return Err(format!("{key} can only have 4 moves"));
        }
        let row_moves: Vec<&String> = moves.iter().filter(|m| **m != e.starting_move).collect();
        if !fits_rows(&row_moves.iter().map(|m| (0..move_rows.len()).filter(|&k| move_rows[k].contains(m)).collect()).collect::<Vec<Vec<usize>>>()) {
            return Err(format!("{key}: two of its moves come from the same level-up row (only one move per row)"));
        }
        let mut passives: Vec<String> = Vec::new();
        for p in s["passives"].as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
            let p = p.as_str().unwrap_or("").trim().to_uppercase();
            // the same passive may be taken twice (e.g. GHOSTLY on two rows); each copy needs its own slot below
            if p.is_empty() {
                continue;
            }
            if !g.pid.contains_key(&p) {
                return Err(format!("{key}: unknown passive {p}"));
            }
            if !e.start_passives.contains(&p) && !pass_rows.iter().any(|r| r.contains(&p)) && !bred_pool().contains(&p) {
                return Err(format!("{key} can't have {p} (not in its passives, and only starting passives can be bred)"));
            }
            passives.push(p);
        }
        // slot 0 = the starting passive (own or bred), then one slot per passive row
        // a bred BUSHIDO / BRUISER only on a mon in the front (slots 2 and 4), as in the sim
        let start_ok = |p: &String| e.start_passives.contains(p) || (bred_pool().contains(p) && (slot % 2 == 0 || !FRONT_ONLY.contains(&p.as_str())));
        let cand: Vec<Vec<usize>> = passives.iter().map(|p| {
            let mut v: Vec<usize> = if start_ok(p) { vec![0] } else { vec![] };
            v.extend((0..pass_rows.len()).filter(|&k| pass_rows[k].contains(p)).map(|k| k + 1));
            v
        }).collect();
        let Some(assign) = fits_rows_assign(&cand) else {
            return Err(format!("{key}: these passives can't all be taken together (one starting passive, then one per level-up row)"));
        };
        let _bred: Option<String> = passives.iter().zip(&assign).find(|(p, &a)| a == 0 && !e.start_passives.contains(p)).map(|(p, _)| p.clone());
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
        // each growth point comes from one stat row that offers that stat
        let points: Vec<Vec<usize>> = (0..6).flat_map(|i| std::iter::repeat(i).take(growth[i] as usize))
            .map(|i| (0..stat_rows.len()).filter(|&k| stat_rows[k].iter().any(|x| x == STATS[i])).collect()).collect();
        if !fits_rows(&points) {
            return Err(format!("{key}: those growth points don't fit its stat rows ({} rows, one stat each)", stat_rows.len()));
        }
        used_slots.push(slot);
        let mut spec = g.compile_custom(&key, &passives, &growth, &grades, &vibe, &moves, &item);
        // the nickname, as the builder allows it: up to 20 characters, no control characters
        spec.nick = s["nickname"].as_str().unwrap_or("").chars().filter(|c| !c.is_control()).take(20).collect::<String>().trim().to_string();
        out.push((spec, slot));
    }
    if out.is_empty() {
        return Err("the team is empty".into());
    }
    Ok(out)
}

/// a team that passed parse_team, written out for the records: every choice plus the final stats
fn team_sheet(v: &Value, team: &[(Spec, u8)]) -> Value {
    let used = v.as_array().into_iter().flatten().filter(|s| !s["mon"].as_str().unwrap_or("").trim().is_empty());
    let list = used.zip(team).map(|(s, (spec, slot))| {
        let mut passives: Vec<String> = Vec::new();
        for p in s["passives"].as_array().into_iter().flatten() {
            let p = p.as_str().unwrap_or("").trim().to_uppercase();
            if !p.is_empty() { passives.push(p); }
        }
        let item = s["item"].as_str().map(|x| x.trim().to_uppercase()).filter(|x| !x.is_empty() && x != "NONE");
        let vibe = s["vibe"].as_str().and_then(|x| x.split_whitespace().next()).filter(|x| g().vibes.contains_key(*x));
        let stats: serde_json::Map<String, Value> = STATS.iter().enumerate().map(|(i, st)| {
            let o = &s["stats"][*st];
            let growth = o["growth"].as_i64().or_else(|| o["growth"].as_str().and_then(|x| x.parse().ok())).unwrap_or(0).clamp(0, 10);
            let grade = o["grade"].as_str().filter(|x| ["A", "B", "C", "D"].contains(x)).unwrap_or("S");
            (st.to_string(), json!({"growth": growth, "grade": grade, "final": if i == 0 { spec.maxhp } else { spec.stats[i] }}))
        }).collect();
        json!({"mon": spec.key, "slot": slot, "item": item, "vibe": vibe, "moves": spec.moves.iter().map(|m| m.name.to_string()).collect::<Vec<_>>(),
               "passives": passives, "stats": stats})
    }).collect::<Vec<_>>();
    json!(list)
}

const LEGENDARIES: [&str; 3] = ["Raivern", "Wrathalisk", "Lycana"];
/// the first legendary on a team, if any (normal or sparkly)
fn legendary_on(team: &[(Spec, u8)]) -> Option<&'static str> {
    team.iter().find_map(|(s, _)| LEGENDARIES.into_iter().find(|l| s.key.trim_end_matches(" (Sparkly)") == *l))
}

/// can every item take a different row from its list? (bipartite matching, Kuhn's algorithm)
fn fits_rows_assign(cand: &[Vec<usize>]) -> Option<Vec<usize>> {
    fn try_item(i: usize, cand: &[Vec<usize>], seen: &mut Vec<bool>, owner: &mut HashMap<usize, usize>) -> bool {
        for &r in &cand[i] {
            if seen.len() <= r { seen.resize(r + 1, false); }
            if seen[r] { continue; }
            seen[r] = true;
            let prev = owner.get(&r).copied();
            if prev.map_or(true, |o| try_item(o, cand, seen, owner)) {
                owner.insert(r, i);
                return true;
            }
        }
        false
    }
    let mut owner: HashMap<usize, usize> = HashMap::new();
    for i in 0..cand.len() {
        if !try_item(i, cand, &mut Vec::new(), &mut owner) { return None; }
    }
    let mut out = vec![0; cand.len()];
    for (r, i) in owner { out[i] = r; }
    Some(out)
}
fn fits_rows(cand: &[Vec<usize>]) -> bool { fits_rows_assign(cand).is_some() }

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
        "i": i, "side": m.side, "slot": m.slot, "key": m.spec.key,
        "name": if m.spec.nick.is_empty() { e.mon.as_str() } else { m.spec.nick.as_str() }, "species": e.mon,
        "sprite": format!("assets/{}_{}.png", dex_no(e.id), if e.sparkly { "s" } else { "n" }),
        "houses": m.spec.houses.iter().map(|&h| g.houses[h].as_str()).collect::<Vec<_>>(),
        "alive": m.alive,
        "hp": if own { json!(m.hp) } else { json!(pct(m.hp)) },
        "maxhp": if own { m.maxhp } else { 100 },
        "shield": if own { json!(m.shield) } else { json!(pct(m.shield)) },
        "pct": pct(m.hp), "shieldPct": pct(m.shield),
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

fn push_event(events: &mut Vec<[Value; 2]>, b: &mut B, info: Value) {
    // a multi-hit move: [hp, shield, buffs, debuffs] of every mon after each hit (the foe's HP as % of max HP, like the state)
    let hits = b.hit_log.take();
    // who acts next as of this event, so the page's turn order follows the turn it is showing
    let order = b.pvp_order(if info["t"] == "turn" { info["actor"].as_u64().map(|m| m as usize) } else { None }, 8);
    let mk = |v: usize| {
        let mut e = json!({"info": info, "state": state_view(b, v), "order": order});
        if let Some(h) = &hits {
            let pct = |x: i64, mx: i64| (x as f64 * 1000.0 / mx as f64).round() / 10.0;
            // which mon each hit was aimed at, so the page can show MISS / BLOCKED on a hit that did nothing
            e["hitTargets"] = json!(h.iter().map(|x| x.0).collect::<Vec<_>>());
            let view = |snap: &Vec<engine::HitSnap>| snap.iter().enumerate().map(|(i, &(hp, sh, bu, de))| {
                let m = &b.mons[i];
                let bu: Vec<Value> = (0..N_BUFFS).filter(|&k| bu[k] != 0).map(|k| json!([BUFFS[k], bu[k]])).collect();
                let de: Vec<Value> = (0..N_DEBUFFS).filter(|&k| de[k] != 0).map(|k| json!([DEBUFFS[k], de[k]])).collect();
                if m.side == v { json!([hp, sh, bu, de]) } else { json!([pct(hp, m.maxhp), pct(sh, m.maxhp), bu, de]) }
            }).collect::<Vec<_>>();
            e["hits"] = json!(h.iter().map(|(_, snap, _)| view(snap)).collect::<Vec<_>>());
            // the board right after each hit's damage, before what reacted to it (null = nothing reacted)
            e["hitMids"] = json!(h.iter().map(|(_, _, mid)| mid.as_ref().map(view)).collect::<Vec<_>>());
        }
        e
    };
    events.push([mk(0), mk(1)]);
}

/// play automatic turns (and the AI's turns in a vs-AI room) until a player must choose or the battle ends
fn advance(room: &mut Room) {
    let Room { battle, events, waiting, over, vsai, game_ai, .. } = room;
    let b = battle.as_mut().unwrap();
    loop {
        match b.pvp_next() {
            PvpStep::Over(w) => {
                *over = Some(w);
                let limit = b.any_living(0) && b.any_living(1);
                push_event(events, b, json!({"t": "end", "winner": w, "limit": limit}));
                break;
            }
            PvpStep::Auto(m, why) => push_event(events, b, json!({"t": "skip", "actor": m, "why": why})),
            PvpStep::Need(m, avail) => {
                push_event(events, b, json!({"t": "turn", "actor": m}));
                if *vsai && b.mons[m].side == 1 {
                    let (idx, tgt) = if *game_ai { b.pvp_game_ai(m) } else { b.pvp_ai(m) };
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
    let b = room.battle.as_mut().unwrap();
    push_event(&mut room.events, b, json!({"t": "start"}));
    advance(room);
}

fn need_view(room: &Room, side: usize) -> Value {
    let (Some(b), Some((m, avail))) = (room.battle.as_ref(), room.waiting.as_ref()) else { return Value::Null };
    if b.mons[*m].side != side {
        return json!({"actor": m, "mine": false, "order": b.pvp_order(Some(*m), 8)});
    }
    let mon = &b.mons[*m];
    let moves: Vec<Value> = mon.spec.moves.iter().enumerate().map(|(k, mv)| {
        let ok = avail.contains(&k);
        json!({"idx": k, "name": mv.name, "ok": ok, "cd": mon.cds[k],
               "target": tgt_name(b.pvp_target_kind(*m, k)), "targets": if ok { b.pvp_targets(*m, k) } else { vec![] }})
    }).collect();
    json!({"actor": m, "mine": true, "moves": moves, "order": b.pvp_order(Some(*m), 8)})
}


/// after advance(): in ranked rooms, start the clock for whoever must move
fn arm_timer(room: &mut Room) {
    room.deadline = match (&room.waiting, room.battle.as_ref(), room.ranked, room.over) {
        (Some((m, _)), Some(b), true, None) => Some((b.mons[*m].side, Instant::now() + Duration::from_secs(TURN_SECS + READY_GRACE_SECS))),
        _ => None,
    };
    room.clock_ready = false;
}

/// end a battle early: `loser` forfeits / ran out of time / was banned
fn end_by(room: &mut Room, loser: usize, how: &str) {
    if room.over.is_some() {
        return;
    }
    let w = 1 - loser as i32;
    room.over = Some(w);
    room.how = how.to_string();
    room.waiting = None;
    room.deadline = None;
    if let Some(b) = room.battle.as_mut() {
        push_event(&mut room.events, b, json!({"t": "end", "winner": w, "forfeit": loser, "how": how}));
    }
    touch(room);
}

/// save both teams of a battle (any kind) once, for the admin page
fn record_teams(room: &mut Room) {
    if room.recorded || room.battle.is_none() {
        return;
    }
    room.recorded = true;
    // at most 3000 unranked battles a day, so nobody can flood the records (ranked ones always count)
    if !room.ranked && accounts::limited("record-teams", 3000, 86400) {
        return;
    }
    let uid = |s: usize| if room.vsai && s == 1 { accounts::AI } else { room.players[s].as_ref().and_then(|p| p.uid).unwrap_or(accounts::GUEST) };
    let winner = room.over.unwrap_or(-2);
    let how = match (room.how.as_str(), winner) { ("", -2) => "unfinished", ("", -1) => "draw", ("", _) => "ko", (h, _) => h };
    let kind = if room.ranked { ["ranked restricted", "ranked unrestricted"][room.mode] } else if !room.vsai { "friendly" } else if room.game_ai { "game ai" } else { "princess ai" };
    accounts::send(Op::Battle(accounts::BattleRec { id: accounts::random_hex(12), at: accounts::now(), kind: kind.into(), p: [uid(0), uid(1)], winner,
                                                    how: how.into(), teams: json!(room.sheets).to_string() }));
}

/// record finished ranked battles (rating, record, match history) exactly once
fn settle(lb: &mut Lobby) {
    let mut changed = false;
    for room in lb.rooms.values_mut() {
        if room.over.is_some() {
            record_teams(room);
        }
        if !room.ranked || room.rated || room.over.is_none() {
            continue;
        }
        room.rated = true;
        let (Some(a), Some(b)) = (room.players[0].as_ref().and_then(|p| p.uid), room.players[1].as_ref().and_then(|p| p.uid)) else { continue };
        let w = room.over.unwrap();
        let how = if room.how.is_empty() { if w < 0 { "draw" } else { "ko" } } else { room.how.as_str() }.to_string();
        let m = {
            let mut d = db();
            if !d.users.contains_key(&a) || !d.users.contains_key(&b) { continue; }
            accounts::record_match(&mut d, room.mode, [a, b], w, &how)
        };
        room.result = json!({"delta": m.delta, "match": m.id});
        touch(room);
        changed = true;
    }
    lb.active.retain(|_, (code, _, _)| lb.rooms.get(code).is_some_and(|r| r.over.is_none()));
    if changed {
        store().cv.notify_all();
    }
}

fn new_code(lb: &Lobby) -> String {
    loop {
        let c = room_code();
        if !lb.rooms.contains_key(&c) {
            return c;
        }
    }
}

/// pair queued players with close ratings; the allowed gap widens the longer they wait
fn matchmake(lb: &mut Lobby) {
    lb.queue.retain(|q| q.seen.elapsed() < Duration::from_secs(30));
    lb.queue.sort_by_key(|q| q.since);
    let mut i = 0;
    while i < lb.queue.len() {
        let mut found = None;
        for j in i + 1..lb.queue.len() {
            let (a, b) = (&lb.queue[i], &lb.queue[j]);
            let waited = a.since.elapsed().max(b.since.elapsed()).as_secs_f64();
            if a.mode == b.mode && a.uid != b.uid && (a.rating - b.rating).abs() <= (100.0 + 10.0 * waited).min(1000.0) {
                found = Some(j);
                break;
            }
        }
        let Some(j) = found else { i += 1; continue };
        if lb.rooms.len() >= MAX_ROOMS {
            return;
        }
        let b = lb.queue.remove(j);
        let a = lb.queue.remove(i);
        let code = new_code(lb);
        let mut room = Room::new(false, true);
        room.mode = a.mode;
        let mut entries = [a, b];
        // random sides, so neither player always gets the same view
        if rand_u64() % 2 == 1 {
            entries.swap(0, 1);
        }
        for (s, q) in entries.into_iter().enumerate() {
            let token = accounts::random_hex(16);
            lb.active.insert(q.uid, (code.clone(), token.clone(), s));
            room.players[s] = Some(Player { token, name: q.name, uid: Some(q.uid) });
            room.sheets[s] = q.sheet;
            let t = room.own_team(q.team);
            room.teams[s] = Some(t);
        }
        start_battle(&mut room);
        arm_timer(&mut room);
        lb.rooms.insert(code, room);
        lb.version += 1;
    }
}

/// once a second: turn timers, matchmaking, old rooms
fn ticker() {
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let mut lb = lobby();
        let before = lb.version;
        let now = Instant::now();
        let mut timed_out = false;
        for room in lb.rooms.values_mut() {
            if let Some((side, t)) = room.deadline {
                if now >= t {
                    end_by(room, side, "timeout");
                    timed_out = true;
                }
            }
        }
        settle(&mut lb);
        matchmake(&mut lb);
        // finished rooms stay 30 minutes (so players can read the log), idle ones 3 hours
        lb.rooms.retain(|_, r| {
            let keep = r.last.elapsed() < Duration::from_secs(if r.over.is_some() { 1800 } else { 3 * 3600 });
            if !keep {
                record_teams(r); // left unfinished
            }
            keep
        });
        if timed_out || lb.version != before {
            hub().cv.notify_all();
        }
    }
}

// ------------------------------------------------------------------ requests
struct Req {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: Value,
    /// scrambled per-visitor key for the rate limits (not the address)
    ip: String,
    secure: bool,
}
impl Req {
    fn q(&self, k: &str) -> &str {
        self.query.get(k).map(|s| s.as_str()).unwrap_or("")
    }
    fn s(&self, k: &str) -> String {
        self.body[k].as_str().unwrap_or("").to_string()
    }
    fn cookie(&self, name: &str) -> Option<String> {
        self.headers.get("cookie")?.split(';').filter_map(|c| c.trim().split_once('=')).find(|(k, _)| *k == name).map(|(_, v)| v.to_string())
    }
    fn session_token(&self) -> Option<String> {
        self.cookie("mp_sess").filter(|t| t.len() == 64 && t.chars().all(|c| c.is_ascii_hexdigit()))
    }
    fn user(&self) -> Option<User> {
        let t = self.session_token()?;
        db().session_user(&t).cloned()
    }
    fn room_token(&self) -> String {
        self.headers.get("x-room-token").cloned().unwrap_or_default()
    }
}

struct Resp {
    code: u16,
    body: Value,
    cookie: Option<String>,
}
fn ok(v: Value) -> Resp {
    Resp { code: 200, body: v, cookie: None }
}
fn fail(code: u16, msg: &str) -> Resp {
    Resp { code, body: json!({"error": msg}), cookie: None }
}
fn err(msg: &str) -> Resp {
    fail(400, msg)
}
fn session_cookie(req: &Req, token: &str, max_age: i64) -> String {
    format!("mp_sess={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}{}", if req.secure { "; Secure" } else { "" })
}

fn side_of(room: &Room, token: &str) -> Option<usize> {
    if token.is_empty() {
        return None;
    }
    (0..2).find(|&s| room.players[s].as_ref().is_some_and(|p| ct_eq(&p.token, token)))
}
/// constant-time string compare for secrets
fn ct_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn touch(room: &mut Room) {
    room.version += 1;
    room.last = Instant::now();
}

/// admin = an account named in data/admins.txt or ADMIN_USERS that already existed when the server started.
/// Locked to the account id, so nobody can become admin by grabbing that name later.
static ADMINS: std::sync::OnceLock<std::collections::HashSet<i64>> = std::sync::OnceLock::new();
fn is_admin(u: &User) -> bool {
    ADMINS.get().is_some_and(|a| a.contains(&u.id))
}

fn me_json(u: &User) -> Value {
    json!({"name": u.name, "rank": rank_json(u), "admin": is_admin(u)})
}
/// both ladders: [restricted, unrestricted]
fn rank_json(u: &User) -> Value {
    json!(u.rank.iter().map(|r| json!({"rating": r.rating.round(), "wins": r.wins, "losses": r.losses, "draws": r.draws})).collect::<Vec<_>>())
}

// ------------------------------------------------------------------ accounts API
fn api_signup(req: &Req) -> Resp {
    if accounts::limited(&format!("signup:{}", req.ip), 5, 3600) {
        return fail(429, "too many new accounts from here, try again later");
    }
    let (name, email, pw) = (req.s("name").trim().to_string(), req.s("email").trim().to_lowercase(), req.s("password"));
    if let Err(e) = accounts::valid_name(&name).and(accounts::valid_email(&email)).and(accounts::valid_password(&pw)) {
        return err(&e);
    }
    if pw.eq_ignore_ascii_case(&name) || pw.eq_ignore_ascii_case(&email) {
        return err("your password can't be your username or email");
    }
    {
        let d = db();
        if d.by_name(&name).is_some() {
            return err("that username is taken");
        }
        if d.by_email(&email).is_some() {
            return err("that email already has an account (use forgot password)");
        }
    }
    let hash = match accounts::hash_password(&pw) {
        Ok(h) => h,
        Err(e) => return fail(503, &e),
    };
    let mut d = db();
    // re-check: another sign-up may have taken the name while hashing
    if d.by_name(&name).is_some() || d.by_email(&email).is_some() {
        return err("that username or email was just taken");
    }
    d.next_uid += 1;
    let u = User { id: d.next_uid, name, email, pw: hash, rank: [accounts::Rank::NEW; 2],
                   banned: false, ban_reason: String::new(), created: accounts::now() };
    d.users.insert(u.id, u.clone());
    accounts::send(Op::User(u.clone()));
    let token = accounts::new_session(&mut d, u.id);
    d.version += 1;
    drop(d);
    store().cv.notify_all();
    Resp { code: 200, body: json!({"me": me_json(&u)}), cookie: Some(session_cookie(req, &token, accounts::SESSION_DAYS * 86400)) }
}

fn api_login(req: &Req) -> Resp {
    let name = req.s("name").trim().to_string();
    let u = { let d = db(); if name.contains('@') { d.by_email(&name).cloned() } else { d.by_name(&name).cloned() } };
    // counted per account, whether the name or the email was typed
    let who = u.as_ref().map(|u| u.id.to_string()).unwrap_or_else(|| accounts::hash_token(&name.to_lowercase()));
    if accounts::limited(&format!("login:{}", req.ip), 20, 900) || accounts::limited(&format!("login-user:{who}"), 10, 900) {
        return fail(429, "too many login attempts, wait 15 minutes");
    }
    let stored = u.as_ref().map(|u| u.pw.clone()).unwrap_or_else(|| accounts::dummy_hash().to_string());
    let good = match accounts::check_password(&req.s("password"), &stored) {
        Ok(g) => g,
        Err(e) => return fail(503, &e),
    };
    let Some(u) = u.filter(|_| good) else { return fail(401, "wrong username or password") };
    if u.banned {
        return fail(403, &format!("this account is banned{}", if u.ban_reason.is_empty() { String::new() } else { format!(": {}", u.ban_reason) }));
    }
    let mut d = db();
    let token = accounts::new_session(&mut d, u.id);
    Resp { code: 200, body: json!({"me": me_json(&u)}), cookie: Some(session_cookie(req, &token, accounts::SESSION_DAYS * 86400)) }
}

fn api_logout(req: &Req) -> Resp {
    if let Some(t) = req.session_token() {
        let h = accounts::hash_token(&t);
        db().sessions.remove(&h);
        accounts::send(Op::DelSession(h));
    }
    Resp { code: 200, body: json!({"ok": true}), cookie: Some(session_cookie(req, "", 0)) }
}

fn api_me(req: &Req) -> Resp {
    ok(json!({"me": req.user().map(|u| me_json(&u)), "mail": accounts::mail_ready()}))
}

fn api_forgot(req: &Req) -> Resp {
    if !accounts::mail_ready() {
        return err("password reset emails aren't set up on this server yet");
    }
    let email = req.s("email").trim().to_lowercase();
    if accounts::limited(&format!("forgot:{}", req.ip), 5, 3600) || accounts::limited(&format!("forgot-mail:{email}"), 3, 3600) {
        return fail(429, "too many reset requests, try again later");
    }
    let found = {
        let mut d = db();
        let u = d.by_email(&email).filter(|u| !u.banned).cloned();
        u.map(|u| (u.name.clone(), u.email.clone(), accounts::new_reset(&mut d, u.id)))
    };
    if let Some((name, to, token)) = found {
        let site = std::env::var("SITE_URL").unwrap_or_else(|_| "https://monsterpatchpvp.com".into());
        std::thread::spawn(move || accounts::send_mail(&to, "Monsterpatch PvP password reset",
            &format!("Hi {name},\n\nUse this link within 1 hour to set a new password:\n{site}/#reset={token}\n\nIf you didn't ask for this, ignore this email.")));
    }
    // same answer either way, so this can't be used to find out which emails have accounts
    ok(json!({"ok": true, "msg": "If that email has an account, a reset link is on its way."}))
}

fn api_reset(req: &Req) -> Resp {
    if accounts::limited(&format!("reset:{}", req.ip), 10, 3600) {
        return fail(429, "too many attempts, try again later");
    }
    let pw = req.s("password");
    if let Err(e) = accounts::valid_password(&pw) {
        return err(&e);
    }
    let h = accounts::hash_token(&req.s("token"));
    let uid = { let d = db(); d.resets.get(&h).filter(|(_, e)| *e > accounts::now()).map(|(u, _)| *u) };
    let Some(uid) = uid else { return err("that reset link is invalid or expired") };
    let hash = match accounts::hash_password(&pw) {
        Ok(x) => x,
        Err(e) => return fail(503, &e),
    };
    let mut d = db();
    // each link works once, even if it is sent twice at the same moment
    if d.resets.remove(&h).is_none() {
        return err("that reset link is invalid or expired");
    }
    accounts::send(Op::DelReset(h));
    let Some(u) = d.users.get_mut(&uid) else { return err("that account is gone") };
    u.pw = hash;
    let u = u.clone();
    accounts::send(Op::User(u.clone()));
    // a reset logs out every other device
    accounts::end_sessions_of(&mut d, uid);
    if u.banned {
        return fail(403, "this account is banned");
    }
    let token = accounts::new_session(&mut d, uid);
    Resp { code: 200, body: json!({"me": me_json(&u)}), cookie: Some(session_cookie(req, &token, accounts::SESSION_DAYS * 86400)) }
}

fn api_password(req: &Req) -> Resp {
    let Some(u) = req.user() else { return fail(401, "log in first") };
    if accounts::limited(&format!("pwchange:{}", u.id), 10, 3600) {
        return fail(429, "too many attempts, try again later");
    }
    match accounts::check_password(&req.s("old"), &u.pw) {
        Ok(true) => {}
        Ok(false) => return fail(401, "your current password is wrong"),
        Err(e) => return fail(503, &e),
    }
    let pw = req.s("password");
    if let Err(e) = accounts::valid_password(&pw) {
        return err(&e);
    }
    let hash = match accounts::hash_password(&pw) {
        Ok(x) => x,
        Err(e) => return fail(503, &e),
    };
    let mut d = db();
    let Some(x) = d.users.get_mut(&u.id) else { return err("that account is gone") };
    x.pw = hash;
    accounts::send(Op::User(x.clone()));
    accounts::drop_resets(&mut d, u.id);
    accounts::end_sessions_of(&mut d, u.id);
    let token = accounts::new_session(&mut d, u.id);
    Resp { code: 200, body: json!({"ok": true}), cookie: Some(session_cookie(req, &token, accounts::SESSION_DAYS * 86400)) }
}

/// a player deletes their own account (needs their password)
fn api_delete_account(req: &Req) -> Resp {
    let Some(u) = req.user() else { return fail(401, "log in first") };
    if accounts::limited(&format!("delete:{}", u.id), 10, 3600) {
        return fail(429, "too many attempts, try again later");
    }
    if is_admin(&u) {
        return err("the admin account can't be deleted");
    }
    match accounts::check_password(&req.s("password"), &u.pw) {
        Ok(true) => {}
        Ok(false) => return fail(401, "that password is wrong, nothing was deleted"),
        Err(e) => return fail(503, &e),
    }
    // lock order everywhere: lobby, then db
    let mut lb = lobby();
    if lb.active.contains_key(&u.id) {
        return err("finish your ranked game first");
    }
    lb.queue.retain(|q| q.uid != u.id);
    accounts::delete_user(&mut db(), u.id);
    drop(lb);
    store().cv.notify_all();
    hub().cv.notify_all();
    Resp { code: 200, body: json!({"ok": true}), cookie: Some(session_cookie(req, "", 0)) }
}

// ------------------------------------------------------------------ saved teams (per account)
fn api_teams_get(req: &Req) -> Resp {
    let Some(u) = req.user() else { return fail(401, "log in first") };
    let saved = db().teams.get(&u.id).cloned();
    let v: Value = saved.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(json!({"teams": [], "active": 0}));
    ok(v)
}

/// the whole list at once (the page sends it after every change): at most 50 teams of up to 4 MoNs
fn api_teams_put(req: &Req) -> Resp {
    let Some(u) = req.user() else { return fail(401, "log in first") };
    if accounts::limited(&format!("teams:{}", u.id), 120, 600) {
        return fail(429, "saving too often, wait a moment");
    }
    let Some(list) = req.body["teams"].as_array() else { return err("teams must be a list") };
    if list.len() > 50 {
        return err("at most 50 saved teams");
    }
    let mut clean = Vec::new();
    for t in list {
        let name: String = t["name"].as_str().unwrap_or("Team").chars().filter(|c| !c.is_control()).take(30).collect();
        let Some(squad) = t["squad"].as_array() else { return err("each team needs a squad list") };
        if squad.len() > 4 || !squad.iter().all(|m| m.is_object()) {
            return err("a team has at most 4 MoNs");
        }
        clean.push(json!({"name": name, "squad": squad}));
    }
    let active = req.body["active"].as_u64().unwrap_or(0).min(clean.len().saturating_sub(1) as u64);
    let text = json!({"teams": clean, "active": active}).to_string();
    if text.len() > 60_000 {
        return err("those teams are too big to save");
    }
    let mut d = db();
    if !d.users.contains_key(&u.id) { return err("that account is gone"); }
    d.teams.insert(u.id, text.clone());
    accounts::send(Op::Teams(u.id, text));
    drop(d);
    ok(json!({"ok": true}))
}

// ------------------------------------------------------------------ ranked API
fn api_queue_join(req: &Req) -> Resp {
    let Some(u) = req.user() else { return fail(401, "log in to play ranked") };
    if accounts::limited(&format!("queue:{}", u.id), 30, 600) {
        return fail(429, "slow down a little");
    }
    let team = match parse_team(&req.body["team"]) {
        Ok(t) => t,
        Err(e) => return err(&e),
    };
    let mode = match req.s("mode").as_str() {
        "restricted" => accounts::RESTRICTED,
        "unrestricted" => accounts::UNRESTRICTED,
        _ => return err("pick a ranked mode (reload the page)"),
    };
    if let Some(l) = legendary_on(&team).filter(|_| mode == accounts::RESTRICTED) {
        return err(&format!("{l} is a legendary, so this team can't play Ranked: Restricted"));
    }
    let mut lb = lobby();
    if let Some((code, token, side)) = lb.active.get(&u.id) {
        return ok(json!({"room": code, "token": token, "side": side}));
    }
    lb.queue.retain(|q| q.uid != u.id);
    lb.queue.push(QEntry { mode, uid: u.id, name: u.name.clone(), rating: u.rank[mode].rating, sheet: team_sheet(&req.body["team"], &team), team, since: Instant::now(), seen: Instant::now() });
    lb.version += 1;
    drop(lb);
    hub().cv.notify_all();
    ok(json!({"queued": true}))
}

fn api_queue_leave(req: &Req) -> Resp {
    let Some(u) = req.user() else { return fail(401, "log in first") };
    let mut lb = lobby();
    lb.queue.retain(|q| q.uid != u.id);
    lb.version += 1;
    drop(lb);
    hub().cv.notify_all();
    ok(json!({"ok": true}))
}

/// am I queued, and has a match been found? (sent by GET /api/queue and the WebSocket)
fn queue_json(lb: &Lobby, uid: i64) -> Value {
    let game = lb.active.get(&uid).map(|(c, t, s)| json!({"room": c, "token": t, "side": s}));
    let me = lb.queue.iter().find(|q| q.uid == uid);
    json!({"v": lb.version, "queued": me.is_some(), "waited": me.map(|q| q.since.elapsed().as_secs()),
           "inQueue": me.map_or(0, |m| lb.queue.iter().filter(|q| q.mode == m.mode).count()), "mode": me.map(|m| m.mode), "game": game})
}

/// long poll: am I queued, and has a match been found?
fn api_queue(req: &Req) -> Resp {
    let Some(u) = req.user() else { return fail(401, "log in first") };
    let v: u64 = req.q("v").parse().unwrap_or(0);
    let h = hub();
    let mut lb = lobby();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(q) = lb.queue.iter_mut().find(|q| q.uid == u.id) {
            q.seen = Instant::now();
        }
        if lb.version != v || lb.active.contains_key(&u.id) || Instant::now() >= deadline {
            return ok(queue_json(&lb, u.id));
        }
        let left = deadline.saturating_duration_since(Instant::now()).min(Duration::from_secs(5));
        lb = h.cv.wait_timeout(lb, left).unwrap_or_else(|e| e.into_inner()).0;
    }
}

/// long poll on the leaderboard version
fn api_leaderboard(req: &Req) -> Resp {
    let v: u64 = req.q("v").parse().unwrap_or(0);
    let me = req.user().map(|u| u.id);
    let counts = { let lb = lobby(); ladder_counts(&lb) };
    let s = store();
    let mut d = db();
    let deadline = Instant::now() + Duration::from_secs(25);
    while d.version == v && Instant::now() < deadline {
        d = s.cv.wait_timeout(d, deadline.saturating_duration_since(Instant::now())).unwrap_or_else(|e| e.into_inner()).0;
    }
    drop(d);
    ok(board_json(me, counts))
}

/// sorted leaderboard, built once per accounts version and shared by every request / socket:
/// (version, [(user id, row without "me")], user ids in rank order)
static BOARD: Mutex<Option<(u64, [(Vec<(i64, Value)>, Vec<i64>); 2])>> = Mutex::new(None);
/// per ladder: (players searching, battles being played)
type Counts = [(usize, usize); 2];
fn ladder_counts(lb: &Lobby) -> Counts {
    [0, 1].map(|m| (lb.queue.iter().filter(|q| q.mode == m).count(), lb.rooms.values().filter(|r| r.ranked && r.mode == m && r.over.is_none()).count()))
}
/// both leaderboards: {"v", "players", "modes": [restricted, unrestricted]}
fn board_json(me: Option<i64>, counts: Counts) -> Value {
    let mut cache = BOARD.lock().unwrap_or_else(|e| e.into_inner());
    let d = db();
    if cache.as_ref().map_or(true, |c| c.0 != d.version) {
        let boards = [0, 1].map(|m| {
            let mut rows: Vec<&User> = d.users.values().filter(|u| !u.banned).collect();
            rows.sort_by(|a, b| b.rank[m].rating.total_cmp(&a.rank[m].rating).then(a.name.cmp(&b.name)));
            let top = rows.iter().take(100).enumerate().map(|(i, u)| { let r = &u.rank[m]; (u.id, json!({"rank": i + 1, "name": u.name, "rating": r.rating.round(),
                "wins": r.wins, "losses": r.losses, "draws": r.draws})) }).collect();
            (top, rows.iter().map(|u| u.id).collect())
        });
        *cache = Some((d.version, boards));
    }
    let (v, boards) = cache.as_ref().unwrap();
    let modes: Vec<Value> = boards.iter().zip(counts).map(|((top, order), (in_queue, live))| {
        let top: Vec<Value> = top.iter().map(|(id, r)| { let mut r = r.clone(); r["me"] = json!(Some(*id) == me); r }).collect();
        let my_rank = me.and_then(|id| order.iter().position(|&u| u == id)).map(|p| p + 1);
        json!({"top": top, "myRank": my_rank, "inQueue": in_queue, "live": live})
    }).collect();
    json!({"v": v, "players": boards[0].1.len(), "modes": modes})
}

// ------------------------------------------------------------------ admin API
/// admin logins that typed their password again: session hash -> last admin action. Being logged in is not
/// enough, so a stolen or forgotten login can't reach the admin tools.
static UNLOCKED: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);
const ADMIN_UNLOCK: Duration = Duration::from_secs(30 * 60);

fn admin_login(req: &Req) -> Result<User, Resp> {
    match req.user() {
        Some(u) if is_admin(&u) => Ok(u),
        Some(_) => Err(fail(403, "admins only")),
        None => Err(fail(401, "log in first")),
    }
}
fn admin_user(req: &Req) -> Result<User, Resp> {
    let u = admin_login(req)?;
    let h = accounts::hash_token(&req.session_token().unwrap_or_default());
    let mut g = UNLOCKED.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(HashMap::new);
    m.retain(|_, t| t.elapsed() < ADMIN_UNLOCK);
    match m.get_mut(&h) {
        Some(t) => { *t = Instant::now(); Ok(u) }
        None => Err(fail(403, "admin locked")),
    }
}
/// the admin types their password again to open the admin page (30 minutes, renewed while it's used)
fn api_admin_unlock(req: &Req) -> Resp {
    let u = match admin_login(req) { Ok(u) => u, Err(r) => return r };
    if accounts::limited(&format!("admin-unlock:{}", u.id), 10, 900) {
        return fail(429, "too many attempts, wait 15 minutes");
    }
    match accounts::check_password(&req.s("password"), &u.pw) {
        Ok(true) => {}
        Ok(false) => {
            accounts::send(Op::AdminLog(u.name.clone(), "unlock".into(), "WRONG PASSWORD".into()));
            return fail(401, "wrong password");
        }
        Err(e) => return fail(503, &e),
    }
    let h = accounts::hash_token(&req.session_token().unwrap_or_default());
    UNLOCKED.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(h, Instant::now());
    accounts::send(Op::AdminLog(u.name.clone(), "unlock".into(), "ok".into()));
    ok(json!({"ok": true}))
}

fn user_admin_json(u: &User) -> Value {
    json!({"id": u.id, "name": u.name, "email": u.email, "rank": rank_json(u),
           "banned": u.banned, "reason": u.ban_reason, "created": u.created})
}

fn api_admin_users(req: &Req) -> Resp {
    if let Err(r) = admin_user(req) { return r; }
    let q = req.q("q").to_lowercase();
    let d = db();
    let mut v: Vec<&User> = d.users.values().filter(|u| q.is_empty() || u.name.to_lowercase().contains(&q) || u.email.contains(&q)).collect();
    v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    ok(json!({"users": v.iter().take(100).map(|u| user_admin_json(u)).collect::<Vec<_>>()}))
}

fn api_admin_matches(req: &Req) -> Resp {
    if let Err(r) = admin_user(req) { return r; }
    let d = db();
    let uid = d.by_name(req.q("user")).map(|u| u.id);
    let name = |id: i64| d.users.get(&id).map(|u| u.name.clone()).unwrap_or_else(|| "?".into());
    let v: Vec<Value> = d.matches.iter().rev().filter(|m| uid.map_or(true, |id| m.p.contains(&id))).take(100).map(|m| json!({
        "id": m.id, "p0": name(m.p[0]), "p1": name(m.p[1]), "winner": m.winner, "d0": m.delta[0].round(), "d1": m.delta[1].round(),
        "at": m.at, "voided": m.voided, "how": m.how, "mode": m.mode})).collect();
    ok(json!({"matches": v}))
}

/// the recorded teams, newest first, 200 battles a page (`before` = the last seq of the page before)
fn api_admin_battles(req: &Req) -> Resp {
    if let Err(r) = admin_user(req) { return r; }
    let before = req.q("before").parse().unwrap_or(i64::MAX);
    let limit = req.q("limit").parse().unwrap_or(200usize).clamp(1, 200);
    let mut v = match accounts::battles(before, limit) { Ok(v) => v, Err(e) => return fail(503, &format!("couldn't read the records: {e}")) };
    let d = db();
    for b in v.iter_mut() {
        for k in ["p0", "p1"] {
            let id = b[k].as_i64().unwrap_or(0);
            b[k] = json!(match id { accounts::GUEST => "(guest)".to_string(), accounts::AI => "(AI)".to_string(), _ => d.users.get(&id).map(|u| u.name.clone()).unwrap_or_else(|| "(deleted)".into()) });
        }
    }
    ok(json!({"battles": v}))
}

fn api_admin_log(req: &Req) -> Resp {
    if let Err(r) = admin_user(req) { return r; }
    ok(json!({"log": accounts::admin_log()}))
}

fn api_admin(req: &Req) -> Resp {
    let admin = match admin_user(req) { Ok(u) => u, Err(r) => return r };
    let action = req.s("action");
    let target = req.s("user");
    let reason: String = req.s("reason").chars().take(200).collect();
    // lock order everywhere: lobby, then db
    let mut lb = lobby();
    let mut d = db();
    let uid = d.by_name(&target).map(|u| u.id);
    let need_user = || uid.ok_or("no user with that name");
    let detail;
    match action.as_str() {
        "ban" | "unban" => {
            let id = match need_user() { Ok(x) => x, Err(e) => return err(e) };
            let ban = action == "ban";
            if ban && d.users[&id].name.eq_ignore_ascii_case(&admin.name) {
                return err("you can't ban yourself");
            }
            let u = d.users.get_mut(&id).unwrap();
            u.banned = ban;
            u.ban_reason = if ban { reason.clone() } else { String::new() };
            let u = u.clone();
            accounts::send(Op::User(u));
            if ban {
                accounts::end_sessions_of(&mut d, id);
                lb.queue.retain(|q| q.uid != id);
                for room in lb.rooms.values_mut() {
                    if let Some(s) = (0..2).find(|&s| room.players[s].as_ref().and_then(|p| p.uid) == Some(id)) {
                        end_by(room, s, "banned");
                    }
                }
            }
            detail = format!("{target}{}", if reason.is_empty() { String::new() } else { format!(" ({reason})") });
        }
        "delete" => {
            let id = match need_user() { Ok(x) => x, Err(e) => return err(e) };
            if is_admin(&d.users[&id]) {
                return err("admin accounts can't be deleted here");
            }
            if req.s("confirm") != d.users[&id].name {
                return err("the typed name doesn't match, nothing was deleted");
            }
            if lb.active.contains_key(&id) {
                return err("that account is in a ranked game, wait until it ends");
            }
            lb.queue.retain(|q| q.uid != id);
            accounts::delete_user(&mut d, id);
            detail = target.clone();
        }
        "reset_rating" | "set_rating" => {
            let Some(mode) = req.body["mode"].as_u64().map(|m| m as usize).filter(|m| *m < 2) else { return err("which ladder? (reload the page)") };
            let id = match need_user() { Ok(x) => x, Err(e) => return err(e) };
            let u = d.users.get_mut(&id).unwrap();
            if action == "reset_rating" {
                u.rank[mode] = accounts::Rank::NEW;
            } else {
                let Some(r) = req.body["rating"].as_f64().filter(|r| (0.0..=5000.0).contains(r)) else { return err("rating must be 0-5000") };
                u.rank[mode].rating = r;
            }
            detail = format!("{target} ({}) -> {}", accounts::MODE_NAMES[mode], u.rank[mode].rating.round());
            accounts::send(Op::User(u.clone()));
        }
        "void_match" => {
            let id = req.body["match"].as_i64().unwrap_or(0);
            if let Err(e) = accounts::void_match(&mut d, id) { return err(&e); }
            detail = format!("match {id}");
        }
        "void_all" => {
            let id = match need_user() { Ok(x) => x, Err(e) => return err(e) };
            let ids: Vec<i64> = d.matches.iter().filter(|m| !m.voided && m.p.contains(&id)).map(|m| m.id).collect();
            for m in &ids { let _ = accounts::void_match(&mut d, *m); }
            detail = format!("{target}: {} matches", ids.len());
        }
        _ => return err("unknown admin action"),
    }
    d.version += 1;
    accounts::send(Op::AdminLog(admin.name.clone(), action.clone(), detail.clone()));
    drop(d);
    drop(lb);
    store().cv.notify_all();
    hub().cv.notify_all();
    ok(json!({"ok": true, "done": format!("{action}: {detail}")}))
}

// ------------------------------------------------------------------ rooms API (friendly + practice)
fn display_name(req: &Req, fallback: &str) -> (String, Option<i64>) {
    match req.user() {
        Some(u) => (u.name.clone(), Some(u.id)),
        None => {
            let n: String = req.s("name").trim().chars().filter(|c| !c.is_control()).take(16).collect();
            (if n.is_empty() { fallback.to_string() } else { format!("{n} (guest)") }, None)
        }
    }
}

fn api_create(req: &Req) -> Resp {
    if accounts::limited(&format!("room:{}", req.ip), 40, 600) {
        return fail(429, "too many rooms from here, wait a few minutes");
    }
    let team = match parse_team(&req.body["team"]) {
        Ok(t) => t,
        Err(e) => return err(&e),
    };
    let vsai = req.body["vsai"].as_bool().unwrap_or(false);
    let ai_team = if vsai {
        match parse_team(&req.body["aiTeam"]) {
            Ok(t) => Some(t),
            Err(e) => return err(&format!("AI team: {e}")),
        }
    } else {
        None
    };
    // practice in RESTRICTED: no legendaries on either team
    if let Some(at) = ai_team.as_ref().filter(|_| req.s("mode") == "restricted") {
        if let Some(l) = legendary_on(&team).or_else(|| legendary_on(at)) {
            return err(&format!("{l} is a legendary, so this team can't play Restricted"));
        }
    }
    let (name, uid) = display_name(req, "Player 1");
    let mut lb = lobby();
    if lb.rooms.len() >= MAX_ROOMS {
        return fail(503, "the server is full right now, try again soon");
    }
    let code = new_code(&lb);
    let token = accounts::random_hex(16);
    let mut room = Room::new(vsai, false);
    room.game_ai = req.s("ai") == "game";
    room.players[0] = Some(Player { token: token.clone(), name, uid });
    room.sheets[0] = team_sheet(&req.body["team"], &team);
    let t = room.own_team(team);
    room.teams[0] = Some(t);
    if let Some(at) = ai_team {
        room.players[1] = Some(Player { token: accounts::random_hex(16), name: if room.game_ai { "Game AI" } else { "Princess AI" }.into(), uid: None });
        room.sheets[1] = team_sheet(&req.body["aiTeam"], &at);
        let t = room.own_team(at);
        room.teams[1] = Some(t);
        start_battle(&mut room);
    }
    lb.rooms.insert(code.clone(), room);
    ok(json!({"room": code, "token": token, "side": 0}))
}

fn api_join(req: &Req) -> Resp {
    if accounts::limited(&format!("join:{}", req.ip), 60, 600) {
        return fail(429, "too many tries, wait a few minutes");
    }
    let code = req.s("room").trim().to_uppercase();
    let team = match parse_team(&req.body["team"]) {
        Ok(t) => t,
        Err(e) => return err(&e),
    };
    let (name, uid) = display_name(req, "Player 2");
    let mut lb = lobby();
    let Some(room) = lb.rooms.get_mut(&code) else { return err("no room with that code") };
    if room.ranked || room.vsai || room.players[1].is_some() {
        return err("that room is full");
    }
    let token = accounts::random_hex(16);
    room.players[1] = Some(Player { token: token.clone(), name, uid });
    room.sheets[1] = team_sheet(&req.body["team"], &team);
    let t = room.own_team(team);
    room.teams[1] = Some(t);
    start_battle(room);
    touch(room);
    drop(lb);
    hub().cv.notify_all();
    ok(json!({"room": code, "token": token, "side": 1}))
}

fn api_act(req: &Req) -> Resp {
    let code = req.s("room");
    let mut lb = lobby();
    let Some(room) = lb.rooms.get_mut(&code) else { return err("no such room") };
    let Some(side) = side_of(room, &req.room_token()) else { return fail(403, "not a player in this room") };
    if room.over.is_some() {
        return err("the battle is over");
    }
    let Some((m, avail)) = room.waiting.clone() else { return err("not waiting for a move") };
    let b = room.battle.as_mut().unwrap();
    if b.mons[m].side != side {
        return err("it's not your turn");
    }
    let idx = req.body["move"].as_u64().unwrap_or(99) as usize;
    if !avail.contains(&idx) {
        return err("that move can't be used now");
    }
    let legal = b.pvp_targets(m, idx);
    let tgt = req.body["target"].as_u64().map(|x| x as usize);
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
    push_event(&mut room.events, room.battle.as_mut().unwrap(), json!({"t": "move", "actor": m, "move": name, "target": tgt}));
    room.waiting = None;
    advance(room);
    arm_timer(room);
    touch(room);
    if room.over.is_some() && room.ranked {
        settle(&mut lb);
    }
    drop(lb);
    hub().cv.notify_all();
    ok(json!({"ok": true}))
}

/// the mover's screen has played every event and shows the move buttons: start their turn clock now
fn api_ready(req: &Req) -> Resp {
    let code = req.s("room");
    let mut lb = lobby();
    let Some(room) = lb.rooms.get_mut(&code) else { return err("no such room") };
    let Some(side) = side_of(room, &req.room_token()) else { return fail(403, "not a player in this room") };
    let seen = req.body["seen"].as_u64().unwrap_or(0) as usize;
    let mut changed = false;
    if let Some((s, t)) = room.deadline {
        if s == side && !room.clock_ready && seen >= room.events.len() {
            room.deadline = Some((s, t.min(Instant::now() + Duration::from_secs(TURN_SECS))));
            room.clock_ready = true;
            touch(room);
            changed = true;
        }
    }
    drop(lb);
    if changed { hub().cv.notify_all(); }
    ok(json!({"ok": true}))
}

fn api_forfeit(req: &Req) -> Resp {
    let code = req.s("room");
    let mut lb = lobby();
    let Some(room) = lb.rooms.get_mut(&code) else { return err("no such room") };
    let Some(side) = side_of(room, &req.room_token()) else { return fail(403, "not a player in this room") };
    end_by(room, side, "forfeit");
    settle(&mut lb);
    drop(lb);
    hub().cv.notify_all();
    ok(json!({"ok": true}))
}

/// long poll: returns as soon as the room version is past `v` (or after ~20 s)
/// a battle room as one player sees it, with the events after `since` (sent by GET /api/state and the
/// WebSocket); {"error": ...} if the room is gone or the token isn't a player's
fn state_json(lb: &Lobby, code: &str, token: &str, since: usize) -> Value {
    let Some(room) = lb.rooms.get(code) else { return json!({"error": "no such room"}) };
    let Some(side) = side_of(room, token) else { return json!({"error": "not a player in this room"}) };
    let names: Vec<Value> = room.players.iter().map(|p| p.as_ref().map(|p| json!(p.name)).unwrap_or(Value::Null)).collect();
    let ev: Vec<&Value> = room.events.iter().skip(since).map(|e| &e[side]).collect();
    let clock = room.deadline.map(|(s, t)| json!({"side": s, "ms": t.saturating_duration_since(Instant::now()).as_millis() as u64,
                                                    "ready": room.clock_ready, "full": TURN_SECS * 1000}));
    json!({
        "v": room.version, "side": side, "players": names, "vsai": room.vsai, "ranked": room.ranked, "mode": room.mode,
        "started": room.battle.is_some(), "events": ev, "total": room.events.len(),
        "need": need_view(room, side), "over": room.over, "how": room.how, "clock": clock, "result": room.result,
    })
}

fn api_state(req: &Req) -> Resp {
    let code = req.q("room").to_string();
    let token = req.room_token();
    let v: u64 = req.q("v").parse().unwrap_or(0);
    let since: usize = req.q("since").parse().unwrap_or(0);
    let h = hub();
    let mut lb = lobby();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let Some(room) = lb.rooms.get(&code) else { return err("no such room") };
        if side_of(room, &token).is_none() { return fail(403, "not a player in this room") }
        if room.version > v || Instant::now() >= deadline {
            return ok(state_json(&lb, &code, &token, since));
        }
        let left = deadline.saturating_duration_since(Instant::now());
        lb = h.cv.wait_timeout(lb, left).unwrap_or_else(|e| e.into_inner()).0;
    }
}

// ------------------------------------------------------------------ HTTP
const SECURITY_HEADERS: &str = "X-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\n\
Strict-Transport-Security: max-age=31536000\r\nCross-Origin-Opener-Policy: same-origin\r\nPermissions-Policy: camera=(), microphone=(), geolocation=()\r\n\
Content-Security-Policy: default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; script-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; object-src 'none'\r\n";

fn respond(s: &mut TcpStream, code: u16, ctype: &str, body: &[u8], extra: &str) {
    let reason = match code { 200 => "OK", 401 => "Unauthorized", 403 => "Forbidden", 404 => "Not Found", 413 => "Payload Too Large", 429 => "Too Many Requests", 503 => "Service Unavailable", _ => "Bad Request" };
    let head = format!("HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n{SECURITY_HEADERS}{extra}\r\n", body.len());
    let _ = s.write_all(head.as_bytes());
    let _ = s.write_all(body);
}

fn web_dir() -> String {
    std::env::var("MPPVP_WEB").unwrap_or_else(|_| "web".into())
}

fn serve_static(s: &mut TcpStream, path: &str) {
    let p = if path == "/" { "/index.html" } else { path };
    // only plain relative file names: no "..", no backslashes, no encoded characters, no hidden files
    let safe = p.starts_with('/') && p[1..].split('/').all(|seg| !seg.is_empty() && !seg.starts_with('.') && seg.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)));
    if !safe {
        return respond(s, 404, "text/plain", b"not found", "Cache-Control: no-cache\r\n");
    }
    let file = format!("{}{}", web_dir(), p);
    match std::fs::read(&file) {
        Ok(b) => {
            let ext = p.rsplit('.').next().unwrap_or("");
            let ct = match ext {
                "html" => "text/html; charset=utf-8",
                "js" => "application/javascript; charset=utf-8",
                "css" => "text/css; charset=utf-8",
                "png" => "image/png",
                "json" => "application/json",
                _ => "application/octet-stream",
            };
            // game art never changes between deploys often: let browsers keep it a day
            let cache = if ext == "png" { "Cache-Control: public, max-age=86400\r\n" } else { "Cache-Control: no-cache\r\n" };
            respond(s, 200, ct, &b, cache)
        }
        Err(_) => respond(s, 404, "text/plain", b"not found", "Cache-Control: no-cache\r\n"),
    }
}

/// the client's address: Render's proxy (Cloudflare) sets these; the last X-Forwarded-For entry is the one
/// the proxy added, earlier ones can be faked by the client
fn client_ip(headers: &HashMap<String, String>, peer: &str) -> String {
    // Cloudflare (in front of Render) always overwrites CF-Connecting-IP, so a client can't fake it
    for h in ["cf-connecting-ip"] {
        if let Some(v) = headers.get(h).map(|v| v.trim()).filter(|v| !v.is_empty() && v.len() < 64) {
            return v.to_string();
        }
    }
    if let Some(x) = headers.get("x-forwarded-for").and_then(|v| v.rsplit(',').next()).map(|v| v.trim()).filter(|v| !v.is_empty() && v.len() < 64) {
        return x.to_string();
    }
    peer.to_string()
}

/// what the limits count as one visitor. One IPv6 home connection owns a whole /64 block (billions of
/// addresses), so those count together; otherwise hopping between them would dodge every limit.
fn visitor(addr: &str) -> String {
    match addr.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V6(a)) => match a.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => { let s = a.segments(); format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3]) }
        },
        _ => addr.to_string(),
    }
}

static OPEN: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);
/// one open request from an address; released when dropped
struct IpSlot(String);
impl IpSlot {
    fn take(ip: &str) -> Option<IpSlot> {
        let mut g = OPEN.lock().unwrap_or_else(|e| e.into_inner());
        let n = g.get_or_insert_with(HashMap::new).entry(ip.to_string()).or_insert(0);
        if *n >= 40 {
            return None;
        }
        *n += 1;
        Some(IpSlot(ip.to_string()))
    }
}
impl Drop for IpSlot {
    fn drop(&mut self) {
        let mut g = OPEN.lock().unwrap_or_else(|e| e.into_inner());
        let m = g.get_or_insert_with(HashMap::new);
        if let Some(n) = m.get_mut(&self.0) {
            *n -= 1;
            if *n == 0 { m.remove(&self.0); }
        }
    }
}

struct ConnSlot;
impl Drop for ConnSlot {
    fn drop(&mut self) {
        CONNS.fetch_sub(1, Ordering::SeqCst);
    }
}

fn handle(mut s: TcpStream) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(15)));
    let peer = s.peer_addr().map(|a| a.ip().to_string()).unwrap_or_default();
    let mut r = BufReader::new(s.try_clone().unwrap());
    // request line + headers: at most 16 KB and 64 lines
    let mut head = (&mut r).take(16 * 1024);
    let mut line = String::new();
    if head.read_line(&mut line).is_err() || !line.ends_with('\n') {
        return;
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let mut headers: HashMap<String, String> = HashMap::new();
    for _ in 0..64 {
        let mut h = String::new();
        if head.read_line(&mut h).is_err() || !h.ends_with('\n') {
            return;
        }
        if h == "\r\n" || h == "\n" {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    if len > 64 * 1024 {
        return respond(&mut s, 413, "application/json", br#"{"error":"request too large"}"#, "");
    }
    let mut body = vec![0u8; len];
    if len > 0 && r.read_exact(&mut body).is_err() {
        return;
    }
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let path = path.to_string();
    // the address itself is never kept: the limits below only use this scrambled key, in memory, and it
    // changes on every restart
    static SALT: OnceLock<String> = OnceLock::new();
    let ip = accounts::hash_token(&format!("{}{}", SALT.get_or_init(|| accounts::random_hex(16)), visitor(&client_ip(&headers, &peer))));
    // at most 40 open requests per address (long polls hold one each), so one client can't use up the server
    let _slot = match IpSlot::take(&ip) {
        Some(x) => x,
        None => return respond(&mut s, 429, "application/json", br#"{"error":"too many open connections"}"#, ""),
    };
    // general flood guard per address (long polls count too, so this is generous)
    if accounts::limited(&format!("req:{ip}"), 600, 60) {
        return respond(&mut s, 429, "application/json", br#"{"error":"too many requests, slow down"}"#, "");
    }
    // WebSocket push channel: same-origin pages only (a socket carries the login cookie, so other sites must
    // not open one)
    if method == "GET" && path == "/ws" {
        let origin_ok = match (headers.get("origin"), headers.get("host")) {
            (Some(o), Some(h)) => o.split_once("://").map(|x| x.1).unwrap_or(o) == h,
            _ => false,
        };
        let upgrade = headers.get("upgrade").is_some_and(|u| u.eq_ignore_ascii_case("websocket"));
        let Some(key) = headers.get("sec-websocket-key").cloned().filter(|k| upgrade && origin_ok && k.len() <= 64) else {
            return respond(&mut s, 400, "application/json", br#"{"error":"bad websocket request"}"#, "");
        };
        let secure = headers.get("x-forwarded-proto").is_some_and(|p| p == "https");
        let req = Req { method, path, query: HashMap::new(), body: Value::Null, headers, ip, secure };
        let _ = s.set_read_timeout(None);
        return ws::serve(s, r, req, &key);
    }
    if method == "GET" && !path.starts_with("/api/") {
        return serve_static(&mut s, &path);
    }
    if method == "POST" {
        // CSRF: our page always sends this header; another site can't add it without a CORS preflight we never allow
        if headers.get("x-mp").map(|v| v.as_str()) != Some("1") {
            return respond(&mut s, 403, "application/json", br#"{"error":"bad request origin"}"#, "");
        }
        if let (Some(o), Some(h)) = (headers.get("origin"), headers.get("host")) {
            let oh = o.split_once("://").map(|x| x.1).unwrap_or(o);
            if oh != h {
                return respond(&mut s, 403, "application/json", br#"{"error":"bad request origin"}"#, "");
            }
        }
    }
    let q: HashMap<String, String> = query.split('&').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let secure = headers.get("x-forwarded-proto").is_some_and(|p| p == "https");
    let req = Req { method, path, query: q, body: serde_json::from_slice(&body).unwrap_or(Value::Null), headers, ip, secure };
    if req.path == "/api/dex" && req.method == "GET" {
        return respond(&mut s, 200, "application/json", DEX.get().unwrap().as_bytes(), "Cache-Control: no-cache\r\n");
    }
    let res = match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/api/state") => api_state(&req),
        ("POST", "/api/create") => api_create(&req),
        ("POST", "/api/join") => api_join(&req),
        ("POST", "/api/act") => api_act(&req),
        ("POST", "/api/ready") => api_ready(&req),
        ("POST", "/api/forfeit") => api_forfeit(&req),
        ("POST", "/api/signup") => api_signup(&req),
        ("POST", "/api/login") => api_login(&req),
        ("POST", "/api/logout") => api_logout(&req),
        ("GET", "/api/me") => api_me(&req),
        ("POST", "/api/forgot") => api_forgot(&req),
        ("POST", "/api/reset") => api_reset(&req),
        ("POST", "/api/password") => api_password(&req),
        ("POST", "/api/delete_account") => api_delete_account(&req),
        ("GET", "/api/teams") => api_teams_get(&req),
        ("POST", "/api/teams") => api_teams_put(&req),
        ("POST", "/api/queue/join") => api_queue_join(&req),
        ("POST", "/api/queue/leave") => api_queue_leave(&req),
        ("GET", "/api/queue") => api_queue(&req),
        ("GET", "/api/leaderboard") => api_leaderboard(&req),
        ("POST", "/api/admin/unlock") => api_admin_unlock(&req),
        ("GET", "/api/admin/users") => api_admin_users(&req),
        ("GET", "/api/admin/matches") => api_admin_matches(&req),
        ("GET", "/api/admin/battles") => api_admin_battles(&req),
        ("GET", "/api/admin/log") => api_admin_log(&req),
        ("POST", "/api/admin") => api_admin(&req),
        _ => fail(404, "not found"),
    };
    let mut extra = String::from("Cache-Control: no-store\r\n");
    if let Some(c) = res.cookie {
        extra.push_str(&format!("Set-Cookie: {c}\r\n"));
    }
    respond(&mut s, res.code, "application/json", res.body.to_string().as_bytes(), &extra);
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
    json!({"entries": entries, "moves": raw["moves"], "passives": raw["passives"], "items": raw["items"], "vibes": raw["vibes"], "chart": raw["chart"], "bredPool": bred_pool(), "frontOnly": FRONT_ONLY}).to_string()
}

fn main() {
    eprintln!("mppvp starting");
    // the look-ahead AI for vs-AI rooms
    std::env::set_var("MONSIM_LOOK_AI", "1");
    let data = std::env::var("MPPVP_DATA").unwrap_or_else(|_| "data/game_data.json".into());
    let game: &'static Game = Box::leak(Box::new(Game::load(&data)));
    GAME.set(game).ok();
    let raw: Value = serde_json::from_str(&std::fs::read_to_string(&data).unwrap()).unwrap();
    DEX.set(build_dex(&raw)).ok();
    RAW.set(raw).ok();
    HUB.set(Hub { lobby: Mutex::new(Lobby { rooms: HashMap::new(), queue: Vec::new(), active: HashMap::new(), version: 1 }), cv: Condvar::new() }).ok();
    if let Ok(f) = std::env::var("MPPVP_PARITY") {
        // each pair of squads: the sim's own run() vs the PvP turn-by-turn loop (AI picking for both sides),
        // same seed -> must end the same (winner, turn count, every mon's HP and shield)
        let v: Value = serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap();
        let (mut same, mut diff) = (0, 0);
        for (n, case) in v.as_array().unwrap().iter().enumerate() {
            let a = leak_team(parse_team(&case["a"]).unwrap());
            let c = leak_team(parse_team(&case["b"]).unwrap());
            let seed = case["seed"].as_u64().unwrap();
            let mut r: B = Battle::new(g(), &a, &c, PyRandom::new(seed));
            let w1 = r.run();
            let mut p: B = Battle::new(g(), &a, &c, PyRandom::new(seed));
            p.pvp_start();
            let w2 = loop {
                match p.pvp_next() {
                    PvpStep::Over(w) => break w,
                    PvpStep::Auto(..) => {}
                    PvpStep::Need(m, _) => { let (i, t) = p.pvp_ai(m); p.pvp_act(m, i, t); }
                }
            };
            let st = |b: &B| b.mons.iter().map(|m| (m.hp, m.shield)).collect::<Vec<_>>();
            if w1 == w2 && r.turn_count == p.turn_count && st(&r) == st(&p) { same += 1; } else {
                diff += 1;
                println!("case {n}: run winner {w1} turns {} | pvp winner {w2} turns {}", r.turn_count, p.turn_count);
            }
        }
        println!("parity: {same} identical, {diff} different");
        return;
    }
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
    accounts::init(std::path::Path::new(&data).parent().unwrap_or(std::path::Path::new(".")));
    let _ = accounts::dummy_hash();
    {
        let d = db();
        let mut ids = std::collections::HashSet::new();
        // admin names: data/admins.txt (one per line, or comma separated) plus the ADMIN_USERS setting
        let names = format!("{},{}", std::fs::read_to_string("data/admins.txt").unwrap_or_default().lines()
                                .filter(|l| !l.trim_start().starts_with('#')).collect::<Vec<_>>().join(","),
                            std::env::var("ADMIN_USERS").unwrap_or_default());
        for n in names.split(',').map(|x| x.trim()).filter(|x| !x.is_empty() && !x.starts_with('#')) {
            match d.by_name(n) {
                Some(u) => { ids.insert(u.id); eprintln!("admin: {} (account {})", u.name, u.id); }
                None => eprintln!("WARNING: admin name {n} has no account - sign it up, then restart the server to make it admin"),
            }
        }
        let _ = ADMINS.set(ids);
    }
    std::thread::spawn(ticker);
    let port = std::env::var("PORT").unwrap_or_else(|_| "8080".into());
    let l = TcpListener::bind(format!("0.0.0.0:{port}")).expect("bind");
    println!("Monsterpatch PvP on http://localhost:{port}");
    for mut s in l.incoming().flatten() {
        // one thread per connection, capped so a flood can't exhaust the server
        if CONNS.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            CONNS.fetch_sub(1, Ordering::SeqCst);
            respond(&mut s, 503, "application/json", br#"{"error":"server busy"}"#, "");
            continue;
        }
        // counted down even if the request crashes or no thread could be started
        let slot = ConnSlot;
        let _ = std::thread::Builder::new().spawn(move || {
            let _slot = slot;
            handle(s);
        });
    }
}

#[cfg(test)]
mod security_tests {
    use super::visitor;
    #[test]
    fn one_ipv6_home_is_one_visitor() {
        assert_eq!(visitor("2001:db8:1:2:aaaa::1"), visitor("2001:db8:1:2:ffff:9:9:9"));
        assert_ne!(visitor("2001:db8:1:2::1"), visitor("2001:db8:1:3::1"));
        assert_eq!(visitor("::ffff:10.0.0.1"), visitor("10.0.0.1"));
        assert_ne!(visitor("10.0.0.1"), visitor("10.0.0.2"));
    }
    #[test]
    fn weak_passwords_are_refused() {
        for p in ["Password123", "aaaaaaaa", "12345678", "short"] { assert!(crate::accounts::valid_password(p).is_err(), "{p}"); }
        assert!(crate::accounts::valid_password("teal-otter-92-lamp").is_ok());
    }
    #[test]
    fn a_passive_taken_twice_stays_twice() {
        // Demigorgon with GHOSTLY on two rows: both copies reach the battle, and GHOST BREATH gets +2 hits from each
        super::GAME.get_or_init(|| Box::leak(Box::new(crate::data::Game::load("data/game_data.json"))));
        let team = serde_json::json!([{"mon": "Demigorgon", "slot": 1, "moves": ["GHOST BREATH"],
            "passives": ["LIMIT BREAK", "ANIMATED", "GHOSTLY", "GHOSTLY"], "stats": {}}]);
        let t = super::parse_team(&team).unwrap();
        let g = super::g();
        let names: Vec<&str> = t[0].0.passives.iter().map(|&p| g.pnames[p as usize].as_str()).collect();
        assert_eq!(names.iter().filter(|&&n| n == "GHOSTLY").count(), 2, "{names:?}");
        let base = g.moves["GHOST BREATH"].trig;
        assert_eq!(t[0].0.moves[0].trig, base + 4);
        // and the team record keeps both
        let sheet = super::team_sheet(&team, &t);
        assert_eq!(sheet[0]["passives"].as_array().unwrap().iter().filter(|x| *x == "GHOSTLY").count(), 2);
        // GHOSTLY is also a starting passive (bred), so a third copy fits; a fourth has no slot left
        let four = serde_json::json!([{"mon": "Demigorgon", "slot": 1, "moves": ["GHOST BREATH"],
            "passives": ["GHOSTLY", "GHOSTLY", "GHOSTLY", "GHOSTLY"], "stats": {}}]);
        assert!(super::parse_team(&four).is_err());
    }
}
