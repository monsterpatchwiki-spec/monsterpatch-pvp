//! Port of sim/gamedata.py: loads data/game_data.json and compiles builds into battle specs.
#![allow(dead_code)]
use crate::names::{it, p};
use regex::Regex;
use serde_json::Value;
use std::collections::HashMap;

pub const HP: usize = 0;
pub const ATK: usize = 1;
pub const MAG: usize = 2;
pub const DEF: usize = 3;
pub const RES: usize = 4;
pub const SPD: usize = 5;
pub const STATS: [&str; 6] = ["HP", "ATK", "MAG", "DEF", "RES", "SPD"];

pub const BUFFS: [&str; 10] = ["REGEN", "ATK UP", "MAG UP", "DEF UP", "RES UP", "HASTE", "EVADE", "INVINCIBLE", "HEXPROOF", "BURROW"];
pub const DEBUFFS: [&str; 11] = ["POISON", "BURN", "ATK BREAK", "MAG BREAK", "DEF BREAK", "RES BREAK", "SLOW", "STUN", "SILENCE", "NOHEAL", "BLIND"];
pub const REGEN: usize = 0;
pub const ATKUP: usize = 1;
pub const MAGUP: usize = 2;
pub const DEFUP: usize = 3;
pub const RESUP: usize = 4;
pub const HASTE: usize = 5;
pub const EVADE: usize = 6;
pub const INVINCIBLE: usize = 7;
pub const HEXPROOF: usize = 8;
/// v0.828: hits from the other side always miss, and it blocks debuffs like HEXPROOF
pub const BURROW: usize = 9;
pub const POISON: usize = 0;
pub const BURN: usize = 1;
pub const ATKBRK: usize = 2;
pub const MAGBRK: usize = 3;
pub const DEFBRK: usize = 4;
pub const RESBRK: usize = 5;
pub const SLOW: usize = 6;
pub const STUN: usize = 7;
pub const SILENCE: usize = 8;
pub const NOHEAL: usize = 9;
pub const BLIND: usize = 10;
pub const N_BUFFS: usize = 10;
pub const N_DEBUFFS: usize = 11;

pub const TOKENS: [&str; 4] = ["SUNLIGHT", "LEAF", "DARKNESS", "SHELL"];
pub const SUNLIGHT: usize = 0;
pub const LEAF: usize = 1;
pub const DARKNESS: usize = 2;
pub const SHELL: usize = 3;
pub const TOKEN_CAP: i64 = 50;
pub const LEVEL: f64 = 100.0;
/// Legendaries are all-S too (user, 2026-12-16): v0.825's fixed B grades (x0.85) only apply to the
/// in-game encounter with them, not to the MoN the player ends up with.
pub const LEGENDARY_GRADE: f64 = 1.0;
fn grade_of(e: &Entry) -> f64 { if e.legendary { LEGENDARY_GRADE } else { 1.0 } }

/// buff -> the debuff it cancels (game code GetOppositeDebuff), and back
pub fn opp_of_buff(b: usize) -> Option<usize> {
    match b { ATKUP => Some(ATKBRK), MAGUP => Some(MAGBRK), DEFUP => Some(DEFBRK), RESUP => Some(RESBRK), HASTE => Some(SLOW), _ => None }
}
pub fn opp_of_debuff(d: usize) -> Option<usize> {
    match d { ATKBRK => Some(ATKUP), MAGBRK => Some(MAGUP), DEFBRK => Some(DEFUP), RESBRK => Some(RESUP), SLOW => Some(HASTE), _ => None }
}
/// stat -> its UP buff / BREAK debuff
pub fn stat_buff(s: usize) -> Option<usize> {
    match s { ATK => Some(ATKUP), MAG => Some(MAGUP), DEF => Some(DEFUP), RES => Some(RESUP), SPD => Some(HASTE), _ => None }
}
pub fn stat_debuff(s: usize) -> Option<usize> {
    match s { ATK => Some(ATKBRK), MAG => Some(MAGBRK), DEF => Some(DEFBRK), RES => Some(RESBRK), SPD => Some(SLOW), _ => None }
}

/// JavaScript Math.round (half up)
#[inline]
/// the game's RoundToInt: a 32-bit number, exact halves go to the even side
pub fn rnd(x: f64) -> i64 {
    (x as f32).round_ties_even() as i64
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tgt { SE, FE, BE, AE, RE, SA, FA, BA, AA, RA, S }
impl Tgt {
    pub fn enemy(self) -> bool {
        matches!(self, Tgt::SE | Tgt::FE | Tgt::BE | Tgt::AE | Tgt::RE)
    }
    fn parse(s: &str) -> Tgt {
        match s {
            "Single Enemy" => Tgt::SE, "Front Enemies" => Tgt::FE, "Back Enemies" => Tgt::BE,
            "All Enemies" | "ALL ENEMIES" => Tgt::AE, "Random Enemy" => Tgt::RE, "Single Ally" => Tgt::SA,
            "Front Allies" => Tgt::FA, "Back Allies" => Tgt::BA, "All Allies" => Tgt::AA,
            "Random Ally" => Tgt::RA, "Self" => Tgt::S,
            _ => panic!("unknown target {s}"),
        }
    }
}

/// one effect of a move; `ch` is the % chance (the tuple's last element in Python)
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Eff {
    Debuff { d: usize, dur: i64, ch: i64 },
    Buff { b: usize, dur: i64, ch: i64 },
    SelfBuff { b: usize, dur: i64, ch: i64 },
    Token { t: usize, n: i64, ch: i64 },
    Shuffle { ch: i64 },
    Swap { ch: i64 },
    RmBuff { n: i64, ch: i64 },
    RmDebuff { n: i64, ch: i64 },
    RmTok { n: i64, ch: i64 },
    Cd { n: i64, ch: i64 },
    Meter { n: i64, ch: i64 },
    DblTok { ch: i64 },
    RndBuff { dur: i64, ch: i64 },
}
impl Eff {
    #[inline]
    pub fn ch(&self) -> i64 {
        match *self {
            Eff::Debuff { ch, .. } | Eff::Buff { ch, .. } | Eff::SelfBuff { ch, .. } | Eff::Token { ch, .. }
            | Eff::Shuffle { ch } | Eff::Swap { ch } | Eff::RmBuff { ch, .. } | Eff::RmDebuff { ch, .. }
            | Eff::RmTok { ch, .. } | Eff::Cd { ch, .. } | Eff::Meter { ch, .. } | Eff::DblTok { ch }
            | Eff::RndBuff { ch, .. } => ch,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Consume {
    pub tok: usize,
    /// a second token that is needed (and used) too, e.g. TYPHOON: LEAF AND SHELL
    pub tok2: Option<usize>,
    pub power: i64,
    pub trig: i64,
    pub double: bool,
    pub target: Option<Tgt>,
}

#[derive(Clone, Debug)]
pub struct Move {
    pub name: String,
    pub house: usize,
    pub phys: bool,
    pub cat: u8, // 0 damage, 1 heal, 2 shield
    pub power: i64,
    pub trig: i64,
    pub stat: usize,
    pub target: Tgt,
    pub cd: i64,
    pub tag: String,
    pub effects: Vec<Eff>,
    pub consume: Option<Consume>,
    pub faint: bool,
    pub crit_bonus: i64,
    pub dmg_pct: f64,
    pub hit_extra: Vec<Eff>,
    /// SCOUNDREL's place among the holder's passives: the game runs ON ATTACK passives in list order,
    /// so SCOUNDREL goes after the first `scoundrel_at` hit_extra entries (passives only; the item's come last)
    pub scoundrel_at: usize,
    pub slugger: bool,
    pub is_song: bool,
    pub damaging: bool,
    /// v0.828: share of the damage dealt the user heals / gains as SHIELD (NECTAR DRAIN, SHIELD BASH)
    pub drain_heal: f64,
    pub drain_shield: f64,
    /// EXPUNGE: triggers up to 3 of the target's POISON stacks at once and removes them
    pub expunge: bool,
    /// SATS TOSS: extra power against a target with SHIELD (game: the player's SATS / 100; fixed at 100 here)
    pub shielded_power: i64,
    /// FERAL: +1 trigger while the user is at 60% HP or less
    pub feral: bool,
    /// BOMB SCALING: the user is left at 1 HP instead of fainting
    pub bomb: bool,
    /// separate damage multiplier (BOMB SCALING x1.2)
    pub mul: f64,
    /// KAIJU STANCE beam (v0.829): -25% damage when the move starts with 2+ targets
    pub kaiju: bool,
    /// the move as it is when its token changes its target (DELUGE with a SHELL hits ALL ENEMIES, and
    /// since v0.828 passives see that target: DRENCH applies, single-target passives don't)
    pub alt: Option<Box<Move>>,
}

/// SATS TOSS power against a shielded target (10,000 SATS; enemies in the game use level x 100)
pub const SATS_POWER: i64 = 100;

impl Move {
    pub fn has_tag(&self, t: &str) -> bool { self.tag.split(' ').any(|x| x == t) }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RowKind { Move, Stat, Passive }

#[derive(Clone, Debug)]
pub struct Row { pub level: i64, pub kind: RowKind, pub options: Vec<String>, pub secret: Option<String> }

#[derive(Clone, Debug)]
pub struct Entry {
    pub key: String,
    pub mon: String,
    pub sparkly: bool,
    pub legendary: bool,
    pub base: [i64; 6],
    pub houses: Vec<usize>,
    pub starting_move: String,
    pub start_passives: Vec<String>,
    pub rows: Vec<Row>,
    pub id: i64,
    /// a forced-build copy (Python FORCED, e.g. "Pocobo (Songbird)"): left out of Rust runs
    pub forced: bool,
}

/// one build: the row picks plus starter, 4 moves, vibe and item (sim/builds.py layout)
#[derive(Clone, Debug, PartialEq)]
pub struct Build {
    pub start_passive: String,
    pub picks: Vec<(i64, String)>,
    pub moves: Vec<String>,
    pub vibe: Option<String>,
    pub item: Option<String>,
    pub role: Option<String>,
}
impl Build {
    pub fn from_json(v: &Value) -> Build {
        let mut picks: Vec<(i64, String)> = v["picks"].as_object().unwrap().iter()
            .map(|(k, x)| (k.parse().unwrap(), x.as_str().unwrap().to_string())).collect();
        picks.sort();
        Build {
            start_passive: v["start_passive"].as_str().unwrap().to_string(),
            picks,
            moves: v["moves"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect(),
            vibe: v["vibe"].as_str().map(|s| s.to_string()),
            item: v["item"].as_str().map(|s| s.to_string()),
            role: v.get("role").and_then(|r| r.as_str()).map(|s| s.to_string()),
        }
    }
    pub fn pick(&self, level: i64) -> &str {
        &self.picks.iter().find(|(l, _)| *l == level).expect("missing pick").1
    }
}

#[derive(Clone, Debug, Default)]
pub struct Prior { pub threat: f64, pub debuff_mv: f64, pub debuff_pass: f64, pub phys: f64, pub mag: f64, pub heal: bool }

/// small fixed bitset of passive ids
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct PSet(pub [u64; 4]);
impl PSet {
    #[inline]
    pub fn has(&self, id: u16) -> bool {
        self.0[(id >> 6) as usize] & (1u64 << (id & 63)) != 0
    }
    #[inline]
    pub fn add(&mut self, id: u16) -> bool {
        let w = &mut self.0[(id >> 6) as usize];
        let bit = 1u64 << (id & 63);
        let new = *w & bit == 0;
        *w |= bit;
        new
    }
}

/// a compiled Lv100 all-S build (Python Spec)
#[derive(Clone, Debug)]
pub struct Spec {
    pub key: String,
    pub stats: [i64; 6],
    pub maxhp: i64,
    pub houses: Vec<usize>,
    pub moves: Vec<Move>,
    pub passives: Vec<u16>,
    pub pset: PSet,
    pub item: u16,
    pub bulk: f64,
    pub threat: f64,
    pub est: [i64; 6],
    pub prior: Prior,
    pub modp: Vec<Vec<u16>>,
    pub dval: Vec<f64>,
    /// a frail mon's front-row build (user 2026-12-14): random search teams stand it in front
    pub front_pref: bool,
    /// PvP: the player's nickname for this MoN ("" = none), shown in battle instead of the species
    pub nick: String,
}

pub struct Game {
    pub entries: Vec<Entry>,
    pub by_key: HashMap<String, usize>,
    pub moves: HashMap<String, Move>,
    pub houses: Vec<String>,
    pub chart: Vec<Vec<f64>>, // [attack][defend], default 1
    pub vibes: HashMap<String, (usize, usize)>,
    pub pnames: Vec<String>,
    pub pid: HashMap<String, u16>,
    pub iid: HashMap<String, u16>,
    pub inames: Vec<String>,
    pub passive_debuff: Vec<i64>, // by passive id
    pub item_debuff: Vec<i64>,    // by item id
    species_cache: HashMap<usize, ([i64; 6], Prior)>,
}

pub fn debuff_value(d: usize) -> f64 {
    [10.0, 10.0, 9.0, 9.0, 11.0, 11.0, 6.0, 35.0, 8.0, 4.0, 8.0][d]
}

fn house_id(houses: &mut Vec<String>, h: &str) -> usize {
    if let Some(i) = houses.iter().position(|x| x == h) {
        return i;
    }
    houses.push(h.to_string());
    houses.len() - 1
}

struct EffRe {
    split: Regex, consume: Regex, cpow: Regex, ctrig: Regex, call: Regex, meter: Regex, cd: Regex,
    chance: Regex, deb: Regex, buf: Regex, spawn: Regex, rmbuf: Regex, rmdeb: Regex, rmtok: Regex, rndbuf: Regex,
}

impl EffRe {
    fn new() -> EffRe {
        let alt = |v: &[&str]| {
            let mut s: Vec<&str> = v.to_vec();
            s.sort_by(|a, b| b.len().cmp(&a.len()));
            s.iter().map(|x| regex::escape(x)).collect::<Vec<_>>().join("|")
        };
        let deb = alt(&DEBUFFS);
        let buf = alt(&BUFFS);
        EffRe {
            split: Regex::new(r"\.\s*").unwrap(),
            consume: Regex::new(r"^CONSUME (\w+)(?: AND (\w+))?: (.*)").unwrap(),
            cpow: Regex::new(r"^Increase power by (\d+)").unwrap(),
            ctrig: Regex::new(r"^Increase trigger count by (\d+)").unwrap(),
            call: Regex::new(r"^Target ALL ENEMIES").unwrap(),
            meter: Regex::new(r"^(Increase|Reduce) target's TURN METER by (\d+)").unwrap(),
            cd: Regex::new(r"^(?:(\d+)% Chance to )?(Increase|Reduce|reduce) (?:target's )?cooldowns by (\d+)").unwrap(),
            chance: Regex::new(r"^(\d+)% Chance to (.*)").unwrap(),
            deb: Regex::new(&format!(r"^(?:apply )?({deb}) (\d+)$")).unwrap(),
            buf: Regex::new(&format!(r"^(?:gain )?({buf}) (\d+)$")).unwrap(),
            spawn: Regex::new(r"^spawn (\d+) (\w+)$").unwrap(),
            rmbuf: Regex::new(r"^remove (\d+|all|ALL) BUFFS?$").unwrap(),
            rmdeb: Regex::new(r"^remove (\d+|all) DEBUFFS?$").unwrap(),
            rmtok: Regex::new(r"^remove (\d+|all) enemy tokens?$").unwrap(),
            rndbuf: Regex::new(r"^gain (\d+) random BUFF$").unwrap(),
        }
    }
}

fn tok_id(s: &str) -> usize {
    TOKENS.iter().position(|x| *x == s).unwrap_or_else(|| panic!("token {s}"))
}

/// Python parse_effect: (effects, consume, faint)
fn parse_effect(re: &EffRe, text: &str, cat: u8, name: &str) -> (Vec<Eff>, Option<Consume>, bool) {
    let mut effects = Vec::new();
    let mut consume = None;
    let mut faint = false;
    let mut unparsed: Vec<String> = Vec::new();
    for sent in re.split.split(text).map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if let Some(m) = re.consume.captures(sent) {
            let tok = tok_id(&m[1]);
            let tok2 = m.get(2).map(|x| tok_id(x.as_str()));
            let rest = m.get(3).unwrap().as_str();
            if rest == "Double power" {
                consume = Some(Consume { tok, tok2, power: 0, trig: 0, double: true, target: None });
                continue;
            }
            if let Some(mm) = re.cpow.captures(rest) {
                consume = Some(Consume { tok, tok2, double: false, power: mm[1].parse().unwrap(), trig: 0, target: None });
                continue;
            }
            if let Some(mm) = re.ctrig.captures(rest) {
                consume = Some(Consume { tok, tok2, double: false, power: 0, trig: mm[1].parse().unwrap(), target: None });
                continue;
            }
            if re.call.is_match(rest) {
                consume = Some(Consume { tok, tok2, double: false, power: 0, trig: 0, target: Some(Tgt::AE) });
                continue;
            }
        }
        // read in Game::load (drain_heal, drain_shield, expunge, shielded_power)
        if sent.ends_with("of the damage dealt") || sent.starts_with("Trigger up to 3 of the target's POISON") || sent.starts_with("If the target has SHIELD") {
            continue;
        }
        if sent == "User faints" {
            faint = true;
            continue;
        }
        if sent == "Double all ally tokens" {
            effects.push(Eff::DblTok { ch: 100 });
            continue;
        }
        if let Some(m) = re.meter.captures(sent) {
            let v: i64 = m[2].parse().unwrap();
            effects.push(Eff::Meter { n: if &m[1] == "Increase" { v } else { -v }, ch: 100 });
            continue;
        }
        if let Some(m) = re.cd.captures(sent) {
            let ch = m.get(1).map(|x| x.as_str().parse().unwrap()).unwrap_or(100);
            let v: i64 = m[3].parse().unwrap();
            effects.push(Eff::Cd { n: if &m[2] == "Increase" { v } else { -v }, ch });
            continue;
        }
        let m = match re.chance.captures(sent) {
            Some(m) => m,
            None => {
                unparsed.push(sent.to_string());
                continue;
            }
        };
        let ch: i64 = m[1].parse().unwrap();
        let act = m.get(2).unwrap().as_str();
        if let Some(mm) = re.deb.captures(act) {
            let d = DEBUFFS.iter().position(|x| *x == &mm[1]).unwrap();
            effects.push(Eff::Debuff { d, dur: mm[2].parse().unwrap(), ch });
            continue;
        }
        if let Some(mm) = re.buf.captures(act) {
            let b = BUFFS.iter().position(|x| *x == &mm[1]).unwrap();
            let dur = mm[2].parse().unwrap();
            effects.push(if cat == 0 { Eff::SelfBuff { b, dur, ch } } else { Eff::Buff { b, dur, ch } });
            continue;
        }
        if let Some(mm) = re.spawn.captures(act) {
            effects.push(Eff::Token { t: tok_id(&mm[2]), n: mm[1].parse().unwrap(), ch });
            continue;
        }
        if act == "SHUFFLE" {
            effects.push(Eff::Shuffle { ch });
            continue;
        }
        if act == "SWAP" {
            effects.push(Eff::Swap { ch });
            continue;
        }
        let num = |s: &str| if s.eq_ignore_ascii_case("all") { -1 } else { s.parse().unwrap() };
        if let Some(mm) = re.rmbuf.captures(act) {
            effects.push(Eff::RmBuff { n: num(&mm[1]), ch });
            continue;
        }
        if let Some(mm) = re.rmdeb.captures(act) {
            effects.push(Eff::RmDebuff { n: num(&mm[1]), ch });
            continue;
        }
        if let Some(mm) = re.rmtok.captures(act) {
            effects.push(Eff::RmTok { n: if &mm[1] == "all" { -1 } else { mm[1].parse().unwrap() }, ch });
            continue;
        }
        if re.rndbuf.is_match(act) {
            effects.push(Eff::RndBuff { dur: 2, ch });
            continue;
        }
        unparsed.push(sent.to_string());
    }
    if !unparsed.is_empty() {
        panic!("Unparsed effect on {name}: {unparsed:?}");
    }
    (effects, consume, faint)
}

fn passive_debuff_of(name: &str) -> i64 {
    match name {
        "VICIOUS" => 7, "SMOLDER" => 10, "RANDOM POISON" => 10, "CHAOS" => 6, "STINKY" => 3,
        "FLASHBANG" => 5, "VENOMOUS" => 10, "HOT WATER" => 10, "FIRE TALONS" => 10,
        "DEF BREAKER" => 4, "RES BREAKER" => 4, "SLUDGE" => 3, "CURSED" => 3, "TOXIC BODY" => 5,
        "MAX POISON" => 5, "MAX BURN" => 5, "MAX POLLEN" => 10, "HOT ENGINE" => 5, "ATOMIC ROAR" => 4, _ => 0,
    }
}

impl Game {
    pub fn load(path: &str) -> Game {
        let txt = std::fs::read_to_string(path).expect("game_data.json");
        let d: Value = serde_json::from_str(&txt).unwrap();
        let mut houses: Vec<String> = Vec::new();
        // chart
        let mut chart_raw: Vec<(String, String, f64)> = Vec::new();
        for (a, row) in d["chart"].as_object().unwrap() {
            house_id(&mut houses, a);
            for (b, v) in row.as_object().unwrap() {
                house_id(&mut houses, b);
                chart_raw.push((a.clone(), b.clone(), v.as_f64().unwrap()));
            }
        }
        // passive / item ids: engine-known names first (fixed ids), then the rest
        let mut pnames: Vec<String> = p::KNOWN.iter().map(|s| s.to_string()).collect();
        for k in d["passives"].as_object().unwrap().keys() {
            if !pnames.contains(k) {
                pnames.push(k.clone());
            }
        }
        let mut inames: Vec<String> = it::KNOWN.iter().map(|s| s.to_string()).collect();
        for k in d["items"].as_object().unwrap().keys() {
            if !inames.contains(k) {
                inames.push(k.clone());
            }
        }
        // entries
        let mut entries = Vec::new();
        for e in d["entries"].as_array().unwrap() {
            let g = &e["growth"];
            let mut base = [0i64; 6];
            for (i, s) in STATS.iter().enumerate() {
                base[i] = e["base"][s].as_i64().unwrap();
            }
            let hs = e["houses"].as_array().unwrap().iter().map(|h| house_id(&mut houses, h.as_str().unwrap())).collect();
            let rows = g["rows"].as_array().unwrap().iter().map(|r| Row {
                level: r["level"].as_i64().unwrap(),
                kind: match r["kind"].as_str().unwrap() { "move" => RowKind::Move, "stat" => RowKind::Stat, _ => RowKind::Passive },
                options: r["options"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect(),
                secret: r.get("secret").and_then(|x| x.as_str()).map(|s| s.to_string()),
            }).collect();
            for sp in g["startPassives"].as_array().unwrap() {
                let s = sp.as_str().unwrap().to_string();
                if !pnames.contains(&s) { pnames.push(s); }
            }
            entries.push(Entry {
                key: e["key"].as_str().unwrap().to_string(),
                mon: e["mon"].as_str().unwrap().to_string(),
                sparkly: e["sparkly"].as_bool().unwrap_or(false),
                legendary: e.get("legendary").and_then(|x| x.as_bool()).unwrap_or(false),
                base,
                houses: hs,
                starting_move: g["startingMove"].as_str().unwrap().to_string(),
                start_passives: g["startPassives"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect(),
                rows,
                id: e["id"].as_i64().unwrap_or(0),
                forced: e.get("forced").map(|f| !f.is_null()).unwrap_or(false),
            });
        }
        for e in &entries {
            for r in &e.rows {
                if r.kind == RowKind::Passive {
                    for o in r.options.iter().chain(r.secret.iter()) {
                        if !pnames.contains(o) { pnames.push(o.clone()); }
                    }
                }
            }
        }
        // moves
        let re = EffRe::new();
        let mut moves = HashMap::new();
        for (name, m) in d["moves"].as_object().unwrap() {
            let house = house_id(&mut houses, m["house"].as_str().unwrap());
            let cat = match m["type"].as_str().unwrap() { "Damage" => 0, "Heal" => 1, "Shield" => 2, t => panic!("type {t}") };
            let power = m["power"].as_i64().unwrap_or(0);
            let trig = match m["trigger"].as_i64() { Some(0) | None => 1, Some(t) => t };
            let sc = m["scale"].as_str().unwrap_or("ATK").to_uppercase();
            let sc = if sc.is_empty() { "ATK".to_string() } else { sc };
            let mut stat = ATK;
            for (k, idx) in [("HP", HP), ("ATK", ATK), ("MAG", MAG), ("DEF", DEF), ("RES", RES), ("SPD", SPD)] {
                if sc.contains(k) { stat = idx; }
            }
            let target = Tgt::parse(m["target"].as_str().unwrap());
            let cd = m["cd"].as_i64().unwrap_or(0);
            // every [Tag] of the move, upper case, space separated (v0.825: GHOST BREATH = "[Ghost] [Breath]")
            let tag = m["tag"].as_str().unwrap_or("").split(|c| c == '[' || c == ']').map(|x| x.trim()).filter(|x| !x.is_empty())
                .map(|x| x.to_uppercase()).collect::<Vec<_>>().join(" ");
            let (effects, consume, faint) = match m["effect"].as_str() {
                Some(t) if !t.is_empty() => parse_effect(&re, t, cat, name),
                _ => (Vec::new(), None, false),
            };
            let txt = m["effect"].as_str().unwrap_or("");
            let drain = |k: &str| if txt.contains(k) { 0.5 } else { 0.0 };
            let shielded_power = if txt.starts_with("If the target has SHIELD") { SATS_POWER } else { 0 };
            let is_song = name.contains("SONG") || tag == "SONG";
            moves.insert(name.clone(), Move {
                name: name.clone(), house, phys: m["pm"].as_str().unwrap().to_uppercase().starts_with('P'), cat,
                power, trig, stat, target, cd, tag, effects, consume, faint, crit_bonus: 0, dmg_pct: 0.0,
                hit_extra: Vec::new(), scoundrel_at: 0, slugger: false, is_song, damaging: cat == 0 && (power > 0 || shielded_power > 0),
                drain_heal: drain("HEAL equal to 50% of the damage dealt"), drain_shield: drain("Gain SHIELD equal to 50% of the damage dealt"),
                expunge: txt.starts_with("Trigger up to 3 of the target's POISON"), shielded_power, feral: false, bomb: false, mul: 1.0, kaiju: false, alt: None,
            });
        }
        let nh = houses.len();
        let mut chart = vec![vec![1.0; nh]; nh];
        for (a, b, v) in chart_raw {
            let (ia, ib) = (houses.iter().position(|x| *x == a).unwrap(), houses.iter().position(|x| *x == b).unwrap());
            chart[ia][ib] = v;
        }
        let mut vibes = HashMap::new();
        for v in d["vibes"].as_array().unwrap() {
            let si = |s: &str| STATS.iter().position(|x| *x == s).unwrap();
            vibes.insert(v["name"].as_str().unwrap().to_string(), (si(v["up"].as_str().unwrap()), si(v["down"].as_str().unwrap())));
        }
        assert!(pnames.len() <= 256);
        let pid: HashMap<String, u16> = pnames.iter().enumerate().map(|(i, n)| (n.clone(), i as u16)).collect();
        let iid: HashMap<String, u16> = inames.iter().enumerate().map(|(i, n)| (n.clone(), i as u16)).collect();
        let passive_debuff = pnames.iter().map(|n| passive_debuff_of(n)).collect();
        let item_debuff = inames.iter().map(|n| match n.as_str() { "LIGHTNING SHROOM" => 5, "BALL OF FIRE" => 5, "ICICLE" => 5, "FLAMBERGE" => 10, "VENOM FANG" => 5, _ => 0 }).collect();
        let by_key = entries.iter().enumerate().map(|(i, e)| (e.key.clone(), i)).collect();
        let mut g = Game { entries, by_key, moves, houses, chart, vibes, pnames, pid, iid, inames, passive_debuff, item_debuff,
                           species_cache: HashMap::new() };
        let sc: HashMap<usize, ([i64; 6], Prior)> = (0..g.entries.len()).map(|i| (i, g.species_calc(i))).collect();
        g.species_cache = sc;
        g
    }

    pub fn entry(&self, key: &str) -> &Entry {
        &self.entries[*self.by_key.get(key).unwrap_or_else(|| panic!("no entry {key}"))]
    }

    /// damage-calc getMultiplier()
    pub fn house_mult(&self, att: usize, defs: &[usize]) -> f64 {
        if defs.is_empty() {
            return 1.0;
        }
        let mut m = 1.0;
        for &dh in defs {
            let mut base = self.chart[att][dh];
            if base == 2.0 && defs.contains(&att) {
                base = 1.0;
            }
            m *= base;
        }
        if m == 4.0 {
            3.0
        } else if m == 0.25 {
            1.0 / 3.0
        } else {
            m
        }
    }

    pub fn base_move(&self, name: &str) -> &Move {
        self.moves.get(name).unwrap_or_else(|| panic!("no move {name}"))
    }

    fn vibe_mods(&self, vibe: &Option<String>) -> [f64; 6] {
        let mut mods = [1.0; 6];
        if let Some(v) = vibe {
            let (u, d) = self.vibes[v];
            mods[u] = 1.1;
            mods[d] = 0.9;
        }
        mods
    }

    /// `grade`: stat-grade multiplier (game Mon.RefreshStatsWithLevelAndStuff: D .75, C .8, B .85, A .9, S 1).
    /// Every MoN, legendaries included, is all-S (LEGENDARY_GRADE).
    pub fn final_stats(&self, base: &[i64; 6], growth: &[i64; 6], vibe: &Option<String>, grade: f64) -> [i64; 6] {
        let vm = self.vibe_mods(vibe);
        let lm = (LEVEL / 50.0).powf(0.7);
        let mut out = [0i64; 6];
        for i in 0..6 {
            out[i] = rnd(base[i] as f64 * lm * grade * (1.0 + 0.05 * growth[i] as f64) * vm[i]);
        }
        out
    }

    /// Python apply_move_passives
    pub fn apply_move_passives(&self, mv: &mut Move, passives: &[&str], item: Option<&str>) {
        let n = mv.name.clone();
        let tgt0 = mv.target; // the game checks FERAL against the move's target before passives change it
        for &pn in passives {
            if pn == "SCOUNDREL" {
                mv.scoundrel_at = mv.hit_extra.len();
            }
            if mv.cat == 0 {
                match pn {
                    "CRITICAL EYE" if mv.target == Tgt::RE => mv.crit_bonus += 25,
                    "WILD HEART" if mv.target == Tgt::RE => mv.trig += 1,
                    "BASIC STRIKER" if self.houses[mv.house] == "Normal" => mv.power += 20,
                    "LANCER" if n.contains("LANCE") => mv.trig += 1,
                    "TAIL THRASHER" if n == "TAIL SLAM" => mv.target = Tgt::AE,
                    "CANNONEER" if n.contains("CANNON") => mv.trig += 1,
                    "BIG TONGUE" if n == "LICK" => mv.target = Tgt::AE,
                    "FIRE TALONS" if n == "TALONS" => {
                        mv.hit_extra.push(Eff::Debuff { d: BURN, dur: 2, ch: 100 });
                        mv.hit_extra.push(Eff::Debuff { d: DEFBRK, dur: 2, ch: 100 });
                    }
                    "DRENCH" if self.houses[mv.house] == "Atlantian" && mv.target == Tgt::AE => mv.dmg_pct += 15.0,
                    "HOT WATER" if self.houses[mv.house] == "Atlantian" => mv.hit_extra.push(Eff::Debuff { d: BURN, dur: 3, ch: 100 }),
                    "MORE SPORE" if n.contains("SPORES") => mv.trig += 1,
                    "ELECTRIFY" if n == "BOLT" => mv.power += 20, // v0.825: +30 -> +20
                    "FLASHBANG" if self.houses[mv.house] == "Whimsical" => mv.hit_extra.push(Eff::Debuff { d: STUN, dur: 1, ch: 10 }),
                    "AUTO BOLT" if n == "BOLT" => mv.trig += 1,
                    "GHOSTLY" if mv.has_tag("GHOST") => mv.trig += 2, // v0.825: GHOST-tag moves
                    "VENOMOUS" if self.houses[mv.house] == "Nightwatch" => mv.hit_extra.push(Eff::Debuff { d: POISON, dur: 2, ch: 100 }),
                    "HEAVY PUNCHER" if n.contains("PUNCH") => mv.dmg_pct += 20.0,
                    "DEF BREAKER" if mv.phys => mv.hit_extra.push(Eff::Debuff { d: DEFBRK, dur: 2, ch: 50 }),
                    "RES BREAKER" if !mv.phys => mv.hit_extra.push(Eff::Debuff { d: RESBRK, dur: 2, ch: 50 }),
                    "SLUGGER" if mv.target == Tgt::SE => mv.slugger = true,
                    "LIMIT BREAK" if mv.damaging => mv.power += 10,
                    "KAIJU STANCE" if n.contains("BEAM") || mv.tag == "BEAM" => {
                        mv.target = Tgt::AE;
                        mv.kaiju = true;
                    }
                    "SHARP TEETH" if mv.has_tag("BITE") || n.contains("BITE") => mv.dmg_pct += 30.0, // v0.825: +30% damage
                    "DRAGON EYE" if self.houses[mv.house] == "Dragoon" => mv.crit_bonus += 25,
                    "AUTO FLARE" if mv.tag == "FLARE" => mv.trig += 2,
                    "METALSMITH" if n.contains("HAMMER") => mv.trig += 2,
                    "SOUL BLASTER" if mv.damaging => mv.stat = RES,
                    "FERAL" if tgt0 == Tgt::SE => mv.feral = true,
                    "BOMB SCALING" if mv.faint => {
                        mv.bomb = true;
                        mv.mul = 1.2;
                    }
                    _ => {}
                }
            } else if mv.cat == 1 && pn == "CLERIC" {
                mv.power += 20;
            } else if mv.cat == 2 && pn == "TANK" {
                mv.power += 20;
            }
        }
        if mv.cat == 0 {
            match item {
                Some("CRYSTAL HORN") if mv.phys => mv.dmg_pct += 15.0,
                Some("MAGE HAT") if !mv.phys => mv.dmg_pct += 15.0,
                Some("ECTOPLASM") if matches!(self.houses[mv.house].as_str(), "Nightwatch" | "Mystic") => mv.dmg_pct += 15.0,
                Some("LIGHTNING SHROOM") if self.houses[mv.house] == "Whimsical" => mv.hit_extra.push(Eff::Debuff { d: STUN, dur: 1, ch: 10 }),
                Some("VENOM FANG") if self.houses[mv.house] == "Nightwatch" => mv.hit_extra.push(Eff::Debuff { d: POISON, dur: 2, ch: 50 }),
                _ => {}
            }
        }
    }

    /// a move with the holder's passives and item applied, plus its "target changed by a token" version
    pub fn built_move(&self, name: &str, passives: &[&str], item: Option<&str>) -> Move {
        let mut mv = self.base_move(name).clone();
        if let Some(Consume { tok, target: Some(t), .. }) = mv.consume {
            let mut a = mv.clone();
            a.target = t;
            a.consume = Some(Consume { tok, tok2: None, power: 0, trig: 0, double: false, target: None });
            self.apply_move_passives(&mut a, passives, item);
            mv.alt = Some(Box::new(a));
        }
        self.apply_move_passives(&mut mv, passives, item);
        mv
    }

    fn move_sig(m: &Move) -> (i64, i64, Tgt, i64, u64, Vec<Eff>, bool, usize, bool, bool, u64) {
        (m.power, m.trig, m.target, m.crit_bonus, m.dmg_pct.to_bits(), m.hit_extra.clone(), m.slugger, m.stat, m.feral, m.bomb,
         m.alt.as_ref().map_or(0.0, |a| a.dmg_pct).to_bits())
    }

    fn move_mod_passives(&self, name: &str, passives: &[&str]) -> Vec<u16> {
        let s0 = Self::move_sig(&self.built_move(name, &[], None));
        let mut out: Vec<u16> = Vec::new();
        for &pn in passives {
            let m = self.built_move(name, &[pn], None);
            if Self::move_sig(&m) != s0 {
                let id = self.pid[pn];
                if !out.contains(&id) { out.push(id); }
            }
        }
        out
    }

    pub fn move_debuff_value(mv: &Move) -> f64 {
        let mut v = 0.0;
        if !mv.target.enemy() {
            return 0.0;
        }
        for e in mv.effects.iter().chain(mv.hit_extra.iter()) {
            if let Eff::Debuff { d, dur, ch } = *e {
                let per = if d == POISON || d == BURN { 10.0 * dur.min(3) as f64 } else { debuff_value(d) * dur.min(3) as f64 * 0.5 };
                v += per * (1.0f64).min(ch as f64 / 100.0 * mv.trig.max(1) as f64);
            }
        }
        v
    }

    pub fn learnable(e: &Entry) -> Vec<String> {
        let mut out = vec![e.starting_move.clone()];
        for r in &e.rows {
            if r.kind == RowKind::Move {
                out.extend(r.options.iter().cloned());
                if let Some(s) = &r.secret { out.push(s.clone()); }
            }
        }
        out
    }

    /// species_stats + species_prior (cached)
    pub fn species(&self, ei: usize) -> ([i64; 6], Prior) {
        self.species_cache[&ei].clone()
    }

    fn species_calc(&self, ei: usize) -> ([i64; 6], Prior) {
        let e = &self.entries[ei];
        let st = self.final_stats(&e.base, &[0; 6], &None, grade_of(e));
        let mut names: Vec<String> = Vec::new();
        for n in Self::learnable(e) {
            if !names.contains(&n) { names.push(n); }
        }
        let mvs: Vec<&Move> = names.iter().map(|n| self.base_move(n)).collect();
        let dmg: Vec<&&Move> = mvs.iter().filter(|m| m.cat == 0 && m.power > 0).collect();
        let mut thr: Vec<f64> = dmg.iter().map(|m| {
            m.power as f64 * m.trig as f64 * st[m.stat] as f64 * if matches!(m.target, Tgt::AE | Tgt::FE | Tgt::BE) { 1.8 } else { 1.0 }
        }).collect();
        thr.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let mut kit_pass = e.start_passives.iter().map(|x| passive_debuff_of(x)).max().unwrap_or(0);
        for r in &e.rows {
            if r.kind == RowKind::Passive {
                kit_pass += r.options.iter().chain(r.secret.iter()).map(|x| passive_debuff_of(x)).max().unwrap_or(0);
            }
        }
        let nd = dmg.len().max(1) as f64;
        let prior = Prior {
            threat: if thr.is_empty() { 0.0 } else { thr[thr.len() / 2] },
            debuff_mv: mvs.iter().map(|m| Self::move_debuff_value(m)).fold(None, |a: Option<f64>, x| Some(match a { None => x, Some(a) => if x > a { x } else { a } })).unwrap_or(0.0),
            debuff_pass: kit_pass as f64,
            phys: dmg.iter().filter(|m| m.phys).count() as f64 / nd,
            mag: dmg.iter().filter(|m| !m.phys).count() as f64 / nd,
            heal: mvs.iter().any(|m| m.cat == 1),
        };
        (st, prior)
    }

    /// Python build_summary: (passive names, growth counts)
    fn build_summary<'b>(&self, e: &Entry, b: &'b Build) -> (Vec<&'b str>, [i64; 6]) {
        let mut passives = vec![b.start_passive.as_str()];
        let mut growth = [0i64; 6];
        for r in &e.rows {
            let pick = b.pick(r.level);
            match r.kind {
                RowKind::Stat => growth[STATS.iter().position(|x| *x == pick).unwrap()] += 1,
                RowKind::Passive => passives.push(pick),
                RowKind::Move => {}
            }
        }
        (passives, growth)
    }

    pub fn compile_spec(&self, key: &str, b: &Build) -> Spec {
        let ei = self.by_key[key];
        let e = &self.entries[ei];
        let (passives, growth) = self.build_summary(e, b);
        let stats = self.final_stats(&e.base, &growth, &b.vibe, grade_of(e));
        let mut mult = 1.0;
        for &pn in &passives {
            mult *= match pn { "BIG HEART" => 1.2, "MIGHTY FLUFF" => 2.0, _ => 1.0 };
        }
        let maxhp = rnd(stats[HP] as f64 * mult);
        let item_s = b.item.as_deref();
        let mut moves = Vec::new();
        for mn in &b.moves {
            let mv = self.built_move(mn, &passives, item_s);
            moves.push(mv);
        }
        let pids: Vec<u16> = passives.iter().map(|x| *self.pid.get(*x).unwrap_or_else(|| panic!("passive {x}"))).collect();
        let mut pset = PSet::default();
        for &i in &pids { pset.add(i); }
        let item = match item_s { None => it::NONE, Some(s) => *self.iid.get(s).unwrap_or_else(|| panic!("item {s}")) };
        let (est, prior) = self.species(ei);
        let modp = b.moves.iter().map(|m| self.move_mod_passives(m, &passives)).collect();
        let dval = moves.iter().map(Self::move_debuff_value).collect();
        let mut s = Spec { key: key.to_string(), stats, maxhp, houses: e.houses.clone(), moves, passives: pids, pset, item,
                           bulk: 0.0, threat: 0.0, est, prior, modp, dval, front_pref: false, nick: String::new() };
        s.bulk = bulk_score(&s, &passives, item_s);
        s.threat = threat_score(&s);
        s
    }
}

fn threat_score(s: &Spec) -> f64 {
    let mut best: f64 = 0.0;
    for mv in &s.moves {
        if mv.cat == 0 && mv.power > 0 {
            let spread = if matches!(mv.target, Tgt::AE | Tgt::FE | Tgt::BE) { 1.8 } else { 1.0 };
            best = best.max(mv.power as f64 * mv.trig as f64 * (if mv.stat == HP { s.maxhp } else { s.stats[mv.stat] }) as f64 * spread);
        }
    }
    best
}

fn bulk_score(s: &Spec, ps: &[&str], item: Option<&str>) -> f64 {
    let has = |n: &str| ps.contains(&n);
    let hp = s.maxhp as f64;
    let mut de = s.stats[DEF] as f64;
    let mut re = s.stats[RES] as f64;
    if has("GUARD") || has("BRUISER") || has("ROCK ARMOR") || has("OVERGUARD") { de *= 1.5; }
    if has("BARRIER") || has("ROCK ARMOR") || has("OVERGUARD") { re *= 1.5; }
    let mut shield = 0.0;
    if has("QUICK SHIELD") { shield += 0.10 * hp; }
    if has("FOREST GUARD") { shield += 0.15 * hp; }
    if has("EXOSKELETON") { shield += 0.25 * s.stats[DEF] as f64; }
    if has("STALWART") { shield += 0.15 * hp; }
    if has("HEAVY PLATE") { shield += 0.20 * hp; }
    if item == Some("NOCONUT") { shield += 0.075 * hp; } // 15%, half the time
    if item == Some("IRON BARK") { shield += 0.10 * hp; }
    let mut red = 0.0;
    if has("BLUBBER") { red += 10.0; }
    if has("CHUBBY") { red += 7.5; }
    let eff = (hp + shield) / (0.1f64).max(1.0 - red / 100.0);
    eff * ((80.0 + de) / 80.0 + (80.0 + re) / 80.0) / 2.0
}

// ------------------------------------------------------------- PvP: a mon from a team-builder squad
impl Game {
    /// passives a species can hold: its start passives plus every passive row option / secret
    pub fn legal_passives(e: &Entry) -> Vec<String> {
        let mut out = e.start_passives.clone();
        for r in &e.rows {
            if r.kind == RowKind::Passive {
                out.extend(r.options.iter().cloned());
                if let Some(s) = &r.secret { out.push(s.clone()); }
            }
        }
        out
    }

    /// like compile_spec, but from an explicit passive list, growth counts and per-stat grades
    pub fn compile_custom(&self, key: &str, passives: &[String], growth: &[i64; 6], grades: &[f64; 6],
                          vibe: &Option<String>, moves: &[String], item: &Option<String>) -> Spec {
        let ei = self.by_key[key];
        let e = &self.entries[ei];
        let vm = self.vibe_mods(vibe);
        let lm = (LEVEL / 50.0).powf(0.7);
        let mut stats = [0i64; 6];
        for i in 0..6 {
            stats[i] = rnd(e.base[i] as f64 * lm * grades[i] * (1.0 + 0.05 * growth[i] as f64) * vm[i]);
        }
        let passives: Vec<&str> = passives.iter().map(|s| s.as_str()).collect();
        let mut mult = 1.0;
        for &pn in &passives {
            mult *= match pn { "BIG HEART" => 1.2, "MIGHTY FLUFF" => 2.0, _ => 1.0 };
        }
        let maxhp = rnd(stats[HP] as f64 * mult);
        let item_s = item.as_deref();
        let mut mvs = Vec::new();
        for mn in moves {
            let mv = self.built_move(mn, &passives, item_s);
            mvs.push(mv);
        }
        let pids: Vec<u16> = passives.iter().map(|x| self.pid[*x]).collect();
        let mut pset = PSet::default();
        for &i in &pids { pset.add(i); }
        let it_id = match item_s { None => it::NONE, Some(s) => self.iid[s] };
        let (est, prior) = self.species(ei);
        let modp = moves.iter().map(|m| self.move_mod_passives(m, &passives)).collect();
        let dval = mvs.iter().map(Self::move_debuff_value).collect();
        let mut s = Spec { key: key.to_string(), stats, maxhp, houses: e.houses.clone(), moves: mvs, passives: pids, pset, item: it_id,
                           bulk: 0.0, threat: 0.0, est, prior, modp, dval, front_pref: false, nick: String::new() };
        s.bulk = bulk_score(&s, &passives, item_s);
        s.threat = threat_score(&s);
        s
    }
}
