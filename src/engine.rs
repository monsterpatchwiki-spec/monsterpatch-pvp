//! Port of sim/engine.py, line for line. The AI must decide EXACTLY as the Python AI does
//! (user rule): the order of every random draw and every float operation follows the
//! Python code, so with `PyRandom` the two engines play identical battles.
#![allow(clippy::too_many_arguments)]
use crate::data::*;
use crate::names::{it, p};
use crate::rng::Rng;

pub const FRONT: [u8; 2] = [2, 4];
pub const MAX_TURNS: u32 = 250;
const CRIT_BASE: i64 = 10;
const CRIT_MULT: f64 = 1.5;
/// the game's boostMod / breakMod (ATK/MAG/DEF/RES UP and BREAK, HASTE, SLOW); same as the damage calc
const UP_MULT: f64 = 1.5;
const BRK_MULT: f64 = 0.5;
/// v0.828: one hit or status tick never does more than this
const DMG_CAP: i64 = 999;
const BASE_MISS: i64 = 2;
const TURN_WORTH: f64 = 35.0;
const SPEED_HORIZON: usize = 8;
const DENY: f64 = 20.0;
const NEXT: f64 = 20.0;
const FOCUS: f64 = 0.8;
const THREAT_LO: f64 = 0.85;
const THREAT_SPAN: f64 = 0.3;

#[inline]
fn is_front(slot: u8) -> bool {
    slot == 2 || slot == 4
}
#[inline]
fn is_back(slot: u8) -> bool {
    slot == 1 || slot == 3
}
#[inline]
fn lane_partner(slot: u8) -> u8 {
    match slot { 1 => 2, 2 => 1, 3 => 4, _ => 3 }
}
/// Dungeon items (dev list Dec 13): each only works when the holder is of the named house.
fn item_active(g: &Game, s: &Spec) -> u16 {
    let need = match s.item {
        it::FLAMBERGE => "Fireborn",
        it::WHITE_LOTUS => "Overgrowth",
        it::PENDULUM => "Whimsical",
        it::ANIMA => "Nightwatch",
        it::HEROIC_SASH => "Brawler",
        it::BOMB => "Dragoon",
        it::CLAYMORE => "Ironclad",
        it::RIBBON => "Mystic",
        it::ICICLE => "Atlantian",
        _ => return it::NONE,
    };
    if s.houses.iter().any(|&h| g.houses[h] == need) { s.item } else { it::NONE }
}
fn buff_value(b: usize) -> f64 {
    [8.0, 9.0, 9.0, 11.0, 11.0, 6.0, 15.0, 30.0, 0.0, 32.0][b]
}
fn is_dot(d: usize) -> bool {
    d == POISON || d == BURN
}
fn dot_max(d: usize) -> u16 {
    if d == POISON { p::MAX_POISON } else { p::MAX_BURN }
}

const BATTLE_START_SEEN: [u16; 18] = [p::ANIMATED, p::STINKY, p::GALEFORCE, p::MY_HERO, p::FOREST_GUARD, p::SUNFLARE,
    p::SUPERCHARGE, p::CLOUD_SEED, p::BRUISER, p::BUSHIDO, p::SPELLSHIELD, p::WONDER_CHIRP, p::GUARD, p::BARRIER,
    p::QUICK_SHIELD, p::EXOSKELETON, p::ATOMIC_ROAR, p::SLIMEY_STUFF];

pub struct Mon<'a> {
    pub spec: &'a Spec,
    pub side: usize,
    pub slot: u8,
    pub maxhp: i64,
    pub hp: i64,
    pub shield: i64,
    pub buffs: [i64; N_BUFFS],
    pub debuffs: [i64; N_DEBUFFS],
    pub dot_src: [Option<usize>; 2],
    pub cds: Vec<i64>,
    pub meter: f64,
    pub alive: bool,
    pub once: PSet,
    pub once_plum: bool,
    pub xi: u16,          // held item whose house condition this mon meets (new Mystic-dungeon items)
    pub once_pend: bool,
    pub c_dmg: f64,
    pub c_util: f64,
    pub c_tank: f64,
    pub turns: u32,
    pub k_moves: Vec<usize>, // insertion order, like the Python set
    pub k_pass: Vec<u16>,    // insertion order, like the Python set
    pub k_pass_set: PSet,
    pub k_item: bool,
}

impl<'a> Mon<'a> {
    #[inline]
    fn has(&self, id: u16) -> bool {
        self.spec.pset.has(id)
    }
    #[inline]
    fn known(&self, id: u16) -> bool {
        self.k_pass_set.has(id)
    }
    #[inline]
    fn reveal(&mut self, id: u16) {
        if self.k_pass_set.add(id) {
            self.k_pass.push(id);
        }
    }
    #[inline]
    fn knows_move(&self, i: usize) -> bool {
        self.k_moves.contains(&i)
    }
    /// extra POISON / BURN triggers this mon adds (MAX POISON / MAX BURN, and MAX POLLEN for both)
    #[inline]
    fn dot_n(&self, d: usize) -> i64 {
        self.has(dot_max(d)) as i64 + self.has(p::MAX_POLLEN) as i64
    }
    #[inline]
    fn dot_n_known(&self, d: usize) -> i64 {
        self.known(dot_max(d)) as i64 + self.known(p::MAX_POLLEN) as i64
    }
    /// effective stat as the game does it: LEVIATHAN (SPD), then UP x1.5, then BREAK x0.5, rounded each time, at least 1;
    /// HP = max HP (BELLY FLOP)
    #[inline]
    pub fn eff(&self, s: usize) -> f64 {
        if s == HP {
            return self.maxhp as f64;
        }
        let mut v = self.spec.stats[s] as f64;
        if s == SPD && self.has(p::LEVIATHAN) {
            v = (v * (1.0 + (self.maxhp - self.hp) as f64 / self.maxhp as f64)).round_ties_even();
        }
        if let Some(b) = stat_buff(s) {
            if self.buffs[b] > 0 {
                v = (v * UP_MULT).round_ties_even();
            }
        }
        if let Some(d) = stat_debuff(s) {
            if self.debuffs[d] > 0 {
                v = (v * BRK_MULT).round_ties_even();
            }
        }
        v.max(1.0)
    }
    #[inline]
    pub fn eff_spd(&self) -> f64 {
        (1.0f64).max((1.0f64).max(self.eff(SPD)).powf(0.65))
    }
    #[inline]
    fn has_any_buff(&self) -> bool {
        self.buffs.iter().any(|&x| x != 0)
    }
    #[inline]
    fn front(&self) -> bool {
        is_front(self.slot)
    }
    #[inline]
    fn hpf(&self) -> f64 {
        self.hp as f64 / self.maxhp as f64
    }
}

/// one logged AI decision: (side, slot, move index, target (side, slot))
pub type Decision = (usize, u8, usize, Option<(usize, u8)>);

fn envf(k: &str, d: f64) -> f64 { std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d) }
pub static SPREAD_CFG: std::sync::LazyLock<(f64, f64, f64)> = std::sync::LazyLock::new(|| (
    envf("MONSIM_SPREAD_TAX", 0.0), envf("MONSIM_BACK_COVER", 0.0), envf("MONSIM_WARD", 0.0)));
/// read once (an environment lookup per hit was slow on Windows)
pub static RANDOM_CURVE: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var("MONSIM_RANDOM_CURVE").is_ok());
pub static SPREAD_AE_ONLY: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var("MONSIM_SPREAD_AE_ONLY").is_ok());
pub static SPREAD_CURVE: std::sync::LazyLock<Vec<f64>> = std::sync::LazyLock::new(|| std::env::var("MONSIM_SPREAD_CURVE").ok()
    .map(|v| v.split(',').map(|x| x.trim().parse::<f64>().unwrap() / 100.0).collect()).unwrap_or_default());
/// look-ahead AI (user, Dec 16 2026): off unless MONSIM_LOOK_AI is set, so the normal sim stays bit-identical.
/// MONSIM_LOOK_SIDE=0/1 turns it on for one side only (head-to-head tests vs the old AI).
pub static LOOK_AI: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var("MONSIM_LOOK_AI").is_ok());
pub static LOOK_SIDE: std::sync::LazyLock<Option<usize>> = std::sync::LazyLock::new(|| std::env::var("MONSIM_LOOK_SIDE").ok().and_then(|v| v.parse().ok()));
pub static LOOK_W: std::sync::LazyLock<f64> = std::sync::LazyLock::new(|| envf("MONSIM_LOOK_W", 0.7));
pub static LOOK_HARD: std::sync::LazyLock<f64> = std::sync::LazyLock::new(|| envf("MONSIM_LOOK_HARD", 25.0));
pub static LOOK_OFF: std::sync::LazyLock<f64> = std::sync::LazyLock::new(|| envf("MONSIM_LOOK_OFF", 0.6));
/// 0 = raw change in the ally's best score, 1 = gains only, 2 = gains only when the ally's best move is a kill
pub static LOOK_MODE: std::sync::LazyLock<u8> = std::sync::LazyLock::new(|| envf("MONSIM_LOOK_MODE", 2.0) as u8);
pub static LOOK_STRUCT: std::sync::LazyLock<u8> = std::sync::LazyLock::new(|| envf("MONSIM_LOOK_STRUCT", 0.0) as u8);
pub static LOOK_CHIP: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| envf("MONSIM_LOOK_CHIP", 0.0) > 0.5);
pub static LOOK_SWAP: std::sync::LazyLock<f64> = std::sync::LazyLock::new(|| envf("MONSIM_LOOK_SWAP", 1.0));
/// swap v2 (user, Dec 16): a swap is worth taking whenever it moves the team out of danger overall,
/// not only to stop a knock-out: also counts the share of HP each mon is expected to lose where it stands
pub static LOOK_SWAP_DMG: std::sync::LazyLock<f64> = std::sync::LazyLock::new(|| envf("MONSIM_LOOK_SWAP_DMG", 0.5));
/// expected-value scoring (user, Dec 16): kills, damage and set-ups are scored as the probability-weighted
/// average over the damage roll (0.9-1.1), crits, misses and effect chances, per hit for multi-hit moves
pub static LOOK_EV: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| envf("MONSIM_LOOK_EV", 0.0) > 0.5);
/// expected outcomes in the what-if boards too (kill / no kill, each chance effect); 0 = only in the move scores
pub static LOOK_EVW: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| envf("MONSIM_LOOK_EVW", 0.0) > 0.5);
pub static LOOK_DEBUG: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var("MONSIM_LOOK_DEBUG").is_ok());
/// max turns-to-kill counted for "hard to remove"
const HARD_CAP: f64 = 6.0;

/// one mon after one hit: (hp, shield, buffs, debuffs)
pub type HitSnap = (i64, i64, [i64; N_BUFFS], [i64; N_DEBUFFS]);

pub struct Battle<'a, 'g, R: Rng> {
    pub g: &'g Game,
    pub rng: R,
    pub mons: Vec<Mon<'a>>,
    pub sides: [Vec<usize>; 2],
    pub tokens: [[i64; 4]; 2],
    pub turn_count: u32,
    pub winner: i32,
    order: Vec<usize>,
    pub log: Option<Vec<Decision>>,
    /// look-ahead AI: per-mon danger (0..1, NaN = not computed) and hard-to-remove score (0..1)
    dang: Vec<f64>,
    hard: Vec<f64>,
    dang_on: bool,
    pub look_used: u64,
    kill_seen: std::cell::Cell<bool>,
    /// (danger, hard-to-remove) of the most dangerous mon a scored move kills
    kill_pri: std::cell::Cell<(f64, f64)>,
    /// best kill this mon can take right now, if any (look-ahead rule: a set-up only beats it
    /// if its kill is more dangerous or harder to remove)
    now_kill: Option<(f64, f64)>,
    /// KAIJU STANCE: the beam being resolved started with 2+ targets (the cut then holds for the whole move)
    kaiju_on: bool,
    /// look-ahead: value of swapping each teammate out of danger this turn (filled in choose)
    swap_bonus: Vec<f64>,
    /// PvP only: (hp, shield, buffs, debuffs) of every mon after each hit of a multi-hit damage move
    /// (for the client's hit-by-hit animation, so e.g. a BOMB that strips INVINCIBLE shows at that hit)
    /// each entry: (the mon that hit was aimed at, every mon after it)
    /// PvP: per hit, the mon it was aimed at, every mon after the hit, and every mon right after its damage
    /// landed (before PEBBLES / STALWART etc. reacted), when that differs, so shield lost and shield gained show apart
    pub hit_log: Option<Vec<(usize, Vec<HitSnap>, Option<Vec<HitSnap>>)>>,
    hit_mid: Option<Vec<HitSnap>>,
}

impl<'a, 'g, R: Rng> Battle<'a, 'g, R> {
    /// team_x: list of (spec, slot)
    pub fn new(g: &'g Game, team_a: &[(&'a Spec, u8)], team_b: &[(&'a Spec, u8)], rng: R) -> Self {
        let mut mons = Vec::new();
        let mut sides: [Vec<usize>; 2] = [Vec::new(), Vec::new()];
        for (side, team) in [team_a, team_b].iter().enumerate() {
            for &(spec, slot) in team.iter() {
                sides[side].push(mons.len());
                mons.push(Mon {
                    spec, side, slot, maxhp: spec.maxhp, hp: spec.maxhp, shield: 0, buffs: [0; N_BUFFS],
                    debuffs: [0; N_DEBUFFS], dot_src: [None, None], cds: vec![0; spec.moves.len()], meter: 0.0,
                    alive: true, once: PSet::default(), once_plum: false, xi: item_active(g, spec), once_pend: false, c_dmg: 0.0, c_util: 0.0, c_tank: 0.0,
                    turns: 0, k_moves: Vec::new(), k_pass: Vec::new(), k_pass_set: PSet::default(), k_item: false,
                });
            }
        }
        let n = mons.len();
        Battle { g, rng, mons, sides, tokens: [[0; 4]; 2], turn_count: 0, winner: -2, order: Vec::new(), log: None,
                 dang: vec![f64::NAN; n], hard: vec![0.0; n], dang_on: false, look_used: 0, kaiju_on: false, kill_seen: std::cell::Cell::new(false),
                 kill_pri: std::cell::Cell::new((-1.0, -1.0)), now_kill: None, swap_bonus: vec![0.0; n], hit_log: None, hit_mid: None }
    }

    // ------------------------------------------------------------- helpers
    fn living(&self, side: usize) -> Few {
        let mut f = Few::new();
        for &i in &self.sides[side] {
            if self.mons[i].alive {
                f.push(i);
            }
        }
        f
    }
    pub fn any_living(&self, side: usize) -> bool {
        self.sides[side].iter().any(|&i| self.mons[i].alive)
    }
    /// the living mon directly behind a FRONT mon (same lane), if any
    fn behind(&self, t: usize) -> Option<usize> {
        let tm = &self.mons[t];
        if !is_front(tm.slot) {
            return None;
        }
        self.at_slot(tm.side, lane_partner(tm.slot))
    }
    fn at_slot(&self, side: usize, slot: u8) -> Option<usize> {
        self.sides[side].iter().copied().find(|&i| self.mons[i].alive && self.mons[i].slot == slot)
    }
    fn single_targets(&self, side: usize) -> Few {
        let mut out = Few::new();
        for &i in &self.sides[side] {
            let m = &self.mons[i];
            if !m.alive {
                continue;
            }
            if is_front(m.slot) || self.at_slot(side, lane_partner(m.slot)).is_none() {
                out.push(i);
            }
        }
        out
    }
    #[inline]
    fn total_tokens(&self, side: usize) -> i64 {
        self.tokens[side].iter().sum()
    }
    fn add_token(&mut self, side: usize, tok: usize, n: i64, src: Option<usize>) {
        let room = TOKEN_CAP - self.total_tokens(side);
        let n = n.min(room);
        if n > 0 {
            self.tokens[side][tok] += n;
            if let Some(s) = src {
                self.mons[s].c_util += (3 * n) as f64;
            }
        }
    }

    // ------------------------------------------------------------- statuses
    fn apply_buff(&mut self, m: usize, b: usize, dur: i64, src: Option<usize>, from_move: bool) {
        let mut dur = dur;
        if !self.mons[m].alive || dur <= 0 {
            return;
        }
        if let Some(opp) = opp_of_buff(b) {
            let have = self.mons[m].debuffs[opp];
            if have > 0 {
                if have > dur {
                    self.mons[m].debuffs[opp] -= dur;
                    return;
                }
                self.mons[m].debuffs[opp] = 0;
                dur -= have;
                if dur <= 0 {
                    return;
                }
            }
        }
        self.mons[m].buffs[b] = (self.mons[m].buffs[b] + dur).min(99);
        if b == HEXPROOF && from_move {
            self.mons[m].debuffs = [0; N_DEBUFFS];
        }
        let w = if b == HEXPROOF { self.hexproof_value(m, true) } else { buff_value(b) };
        match src {
            Some(s) if s != m => self.mons[s].c_util += w * dur.min(3) as f64,
            Some(_) => {
                let f = if matches!(b, DEFUP | RESUP | INVINCIBLE | EVADE | REGEN | HEXPROOF | BURROW) { 1.0 } else { 0.0 };
                self.mons[m].c_tank += w * dur.min(3) as f64 * f;
            }
            None => {}
        }
    }

    fn apply_debuff(&mut self, m: usize, d: usize, dur: i64, src: Option<usize>) {
        let mut dur = dur;
        if !self.mons[m].alive || dur <= 0 {
            return;
        }
        if self.mons[m].buffs[HEXPROOF] > 0 || self.mons[m].buffs[BURROW] > 0 {
            return;
        }
        // RIBBON: the holder cannot be debuffed
        if self.mons[m].xi == it::RIBBON {
            self.mons[m].k_item = true;
            return;
        }
        if let Some(opp) = opp_of_debuff(d) {
            let have = self.mons[m].buffs[opp];
            if have > 0 {
                if have > dur {
                    self.mons[m].buffs[opp] -= dur;
                    return;
                }
                self.mons[m].buffs[opp] = 0;
                dur -= have;
                if dur <= 0 {
                    return;
                }
            }
        }
        self.mons[m].debuffs[d] = (self.mons[m].debuffs[d] + dur).min(99);
        if d == POISON {
            self.mons[m].dot_src[0] = src;
        } else if d == BURN {
            self.mons[m].dot_src[1] = src;
        }
        if let Some(s) = src {
            if !is_dot(d) {
                self.mons[s].c_util += debuff_value(d) * dur.min(3) as f64 * 0.5;
            }
        }
    }

    fn remove_buffs(&mut self, m: usize, n: i64) -> i64 {
        let idx: Vec<usize> = (0..N_BUFFS).filter(|&i| self.mons[m].buffs[i] > 0).collect();
        if idx.is_empty() {
            return 0;
        }
        if n < 0 || n as usize >= idx.len() {
            for &i in &idx {
                self.mons[m].buffs[i] = 0;
            }
            return idx.len() as i64;
        }
        for i in self.rng.sample_small(&idx, n as usize) {
            self.mons[m].buffs[i] = 0;
        }
        n
    }

    fn remove_debuffs(&mut self, m: usize, n: i64) -> i64 {
        let idx: Vec<usize> = (0..N_DEBUFFS).filter(|&i| self.mons[m].debuffs[i] > 0).collect();
        if idx.is_empty() {
            return 0;
        }
        if n < 0 || n as usize >= idx.len() {
            for &i in &idx {
                self.mons[m].debuffs[i] = 0;
            }
            return idx.len() as i64;
        }
        for i in self.rng.sample_small(&idx, n as usize) {
            self.mons[m].debuffs[i] = 0;
        }
        n
    }

    fn tick_durations(&mut self, m: usize) {
        let mon = &mut self.mons[m];
        for x in mon.buffs.iter_mut() {
            if *x > 0 {
                *x -= 1;
            }
        }
        for x in mon.debuffs.iter_mut() {
            if *x > 0 {
                *x -= 1;
            }
        }
    }

    // ------------------------------------------------------------- hp changes
    fn raw_damage(&mut self, m: usize, dmg: i64) -> i64 {
        let mon = &mut self.mons[m];
        let mut dmg = dmg;
        // HEROIC SASH: while in the FRONT, a BRAWLER holder takes at most 40% MAX HP from one damage instance
        if mon.xi == it::HEROIC_SASH && is_front(mon.slot) && dmg > mon.maxhp * 2 / 5 {
            dmg = mon.maxhp * 2 / 5;
            mon.k_item = true;
        }
        dmg = dmg.min(DMG_CAP);
        let mut absorbed = 0;
        if mon.shield > 0 {
            absorbed = mon.shield.min(dmg);
            mon.shield -= absorbed;
            dmg -= absorbed;
        }
        if dmg > 0 {
            mon.hp -= dmg;
            if mon.hp < 0 {
                mon.hp = 0;
            }
            // PENDULUM: a WHIMSICAL holder that would faint is set to 1 HP instead, once per battle
            if mon.hp == 0 && mon.xi == it::PENDULUM && !mon.once_pend {
                mon.hp = 1;
                mon.once_pend = true;
                mon.k_item = true;
            }
        }
        absorbed
    }

    fn heal(&mut self, m: usize, amount: i64, src: Option<usize>, trigger: bool) -> i64 {
        if !self.mons[m].alive || amount <= 0 {
            return 0;
        }
        if self.mons[m].debuffs[NOHEAL] > 0 {
            return 0;
        }
        let mon = &mut self.mons[m];
        let applied = amount.min(mon.maxhp - mon.hp);
        mon.hp += applied;
        let pct = 100.0 * applied as f64 / mon.maxhp as f64;
        match src {
            Some(s) if s != m => self.mons[s].c_util += pct,
            _ => self.mons[m].c_tank += pct,
        }
        if trigger && amount > 0 && self.mons[m].has(p::HEALING_GROVE) && self.rng.random() < 0.5 {
            let side = self.mons[m].side;
            self.mons[m].reveal(p::HEALING_GROVE);
            self.add_token(side, LEAF, 1, Some(m));
        }
        applied
    }

    fn give_shield(&mut self, m: usize, amount: i64, src: Option<usize>) -> i64 {
        let mut amount = amount;
        if !self.mons[m].alive || amount <= 0 {
            return 0;
        }
        if self.mons[m].has(p::STEEL_SKIN) {
            amount = rnd(amount as f64 * 1.15);
            self.mons[m].reveal(p::STEEL_SKIN);
        }
        let mon = &mut self.mons[m];
        let before = mon.shield;
        mon.shield = mon.maxhp.min(mon.shield + amount);
        let gained = mon.shield - before;
        let pct = 100.0 * gained as f64 / mon.maxhp as f64;
        match src {
            Some(s) if s != m => self.mons[s].c_util += pct * 0.8,
            _ => self.mons[m].c_tank += pct,
        }
        if self.mons[m].has(p::COUNTER_STANCE) {
            self.mons[m].reveal(p::COUNTER_STANCE);
            self.apply_buff(m, ATKUP, 3, Some(m), false);
        }
        if self.mons[m].has(p::OVERGUARD) {
            self.mons[m].reveal(p::OVERGUARD);
            self.apply_buff(m, DEFUP, 2, Some(m), false);
            self.apply_buff(m, RESUP, 2, Some(m), false);
        }
        gained
    }

    fn faint(&mut self, m: usize) {
        if !self.mons[m].alive {
            return;
        }
        let mon = &mut self.mons[m];
        mon.alive = false;
        mon.hp = 0;
        mon.shield = 0;
        let fs = 1 - mon.side;
        for k in 0..self.sides[fs].len() {
            let f = self.sides[fs][k];
            if self.mons[f].alive && self.mons[f].has(p::APEX_MON) {
                self.mons[f].reveal(p::APEX_MON);
                self.mons[f].meter = (100.0f64).min(self.mons[f].meter + 50.0);
            }
        }
    }

    fn check_dead(&mut self, m: usize) -> bool {
        if self.mons[m].alive && self.mons[m].hp <= 0 {
            self.faint(m);
            return true;
        }
        false
    }

    // ------------------------------------------------------------- damage
    fn crit_chance(&self, a: usize, mv: &Move) -> i64 {
        let am = &self.mons[a];
        let mut c = CRIT_BASE + mv.crit_bonus + 5 * self.tokens[am.side][SUNLIGHT];
        if am.has(p::WARP_SPEED) && am.buffs[HASTE] > 0 {
            c += 30;
        }
        // CLAYMORE: an IRONCLAD holder gets +50 crit chance (percentage points)
        if am.xi == it::CLAYMORE {
            c += 50;
        }
        // DRAGON SCALE: +20 crit chance while in the FRONT
        if am.spec.item == it::DRAGON_SCALE && is_front(am.slot) {
            c += 20;
        }
        c.clamp(0, 100)
    }

    fn reduction(&self, t: usize) -> f64 {
        let tm = &self.mons[t];
        let mut r = 0.0;
        if tm.has(p::BLUBBER) {
            r += 10.0;
        }
        if tm.has(p::CHUBBY) && tm.hp * 2 >= tm.maxhp {
            r += 15.0;
        }
        if tm.spec.item == it::TUFT_OF_FUR && is_front(tm.slot) {
            r += 5.0;
        }
        r
    }

    /// test hook (dmgtest): one hit of move mi at a fixed roll, no crit / miss
    pub fn test_damage(&self, a: usize, t: usize, mi: usize, roll: f64) -> i64 {
        let mv = &self.mons[a].spec.moves[mi];
        rnd(self.base_damage(a, t, mv, mv.power) * roll).max(1)
    }

    /// spread-meta test rules: multiplier on damage from this move to t
    fn spread_mult(&self, a: usize, t: usize, mv: &Move) -> f64 {
        let (tax, cover, ward) = *SPREAD_CFG;
        let spread = if *SPREAD_AE_ONLY { mv.target == Tgt::AE } else { matches!(mv.target, Tgt::FE | Tgt::BE | Tgt::AE) };
        let mut m = 1.0;
        if mv.kaiju && (self.kaiju_on || self.sides[1 - self.mons[a].side].iter().filter(|&&i| self.mons[i].alive).count() > 1) {
            m = 0.75;
        }
        if mv.target == Tgt::RE && mv.trig > 1 && !SPREAD_CURVE.is_empty() && *RANDOM_CURVE {
            // random multi-hit: expected number of different foes hit, rounded (n foes, h hits: n * (1 - (1 - 1/n)^h))
            let n = self.living(1 - self.mons[a].side).len().max(1) as f64;
            let e = (n * (1.0 - (1.0 - 1.0 / n).powi(mv.trig as i32))).round().max(1.0) as usize;
            m *= SPREAD_CURVE[(e - 1).min(SPREAD_CURVE.len() - 1)];
        }
        if spread && !SPREAD_CURVE.is_empty() {
            // damage per target depends on how many foes the move hits (1 target = full damage)
            // speed: count the targets without building the list (same count as targets_for)
            let es = 1 - self.mons[a].side;
            let n = self.sides[es].iter().filter(|&&i| self.mons[i].alive && match mv.target {
                Tgt::FE => is_front(self.mons[i].slot),
                Tgt::BE => is_back(self.mons[i].slot),
                _ => true,
            }).count().max(1);
            m *= SPREAD_CURVE[(n - 1).min(SPREAD_CURVE.len() - 1)];
        }
        if spread {
            m *= 1.0 - tax / 100.0;
            let tm = &self.mons[t];
            if cover > 0.0 && is_back(tm.slot) && self.at_slot(tm.side, lane_partner(tm.slot)).is_some() {
                m *= 1.0 - cover / 100.0;
            }
        }
        if ward > 0.0 && mv.target != Tgt::SE && self.mons[t].spec.item == it::WARD_CHARM {
            m *= 1.0 - ward / 100.0;
        }
        m
    }

    /// the move's power against this target (SATS TOSS only has power against a SHIELD)
    #[inline]
    fn hit_power(&self, t: usize, mv: &Move, power: i64) -> i64 {
        if mv.shielded_power > 0 && self.mons[t].shield > 0 { power + mv.shielded_power } else { power }
    }

    /// the move as it will be used right now: DELUGE with a SHELL is an ALL ENEMIES move for every passive
    #[inline]
    fn eff_move<'m>(&self, a: usize, mv: &'m Move) -> &'m Move {
        match (&mv.alt, mv.consume) {
            (Some(alt), Some(c)) if self.tokens[self.mons[a].side][c.tok] > 0 => alt,
            _ => mv,
        }
    }

    /// SLIMEY STUFF: while buffed, crits against it are regular hits
    #[inline]
    fn crit_proof(&self, t: usize) -> bool {
        self.mons[t].has(p::SLIMEY_STUFF) && self.mons[t].has_any_buff()
    }

    /// damage EXPUNGE's poison triggers would do to t right now (the AI's estimate, on max HP mh)
    fn expunge_dmg(&self, a: usize, t: usize, mh: f64) -> f64 {
        let st = self.mons[t].debuffs[POISON].min(3);
        if st <= 0 {
            return 0.0;
        }
        let per: i64 = 1 + self.sides[self.mons[a].side].iter().filter(|&&f| self.mons[f].alive).map(|&f| self.mons[f].dot_n(POISON)).sum::<i64>();
        (st * per) as f64 * (mh * 0.1).min(DMG_CAP as f64)
    }

    /// what the damage itself gives the user (NECTAR DRAIN, SHIELD BASH), less the future poison EXPUNGE uses up
    fn drain_value(&self, a: usize, t: usize, mv: &Move, dealt: f64, kill: bool) -> f64 {
        let am = &self.mons[a];
        let mh = am.maxhp as f64;
        let mut v = 0.0;
        if mv.drain_heal > 0.0 && am.debuffs[NOHEAL] <= 0 {
            v += 110.0 * (dealt * mv.drain_heal).min((am.maxhp - am.hp) as f64) / mh;
        }
        if mv.drain_shield > 0.0 {
            v += 55.0 * (dealt * mv.drain_shield).min((am.maxhp - am.shield) as f64) / mh * self.exposure(a);
        }
        if mv.expunge && !kill {
            v -= 0.5 * self.expunge_dmg(a, t, 100.0);
        }
        v
    }

    fn base_damage(&self, a: usize, t: usize, mv: &Move, power: i64) -> f64 {
        let (am, tm) = (&self.mons[a], &self.mons[t]);
        let off = am.eff(mv.stat);
        let de = tm.eff(if mv.phys { DEF } else { RES });
        let mut dmg = (off * self.hit_power(t, mv, power) as f64 * 0.015 + 2.0) * (80.0 / (80.0 + de)) * mv.mul;
        dmg *= self.g.house_mult(mv.house, &tm.spec.houses);
        if am.spec.houses.contains(&mv.house) {
            dmg *= 1.25;
        }
        let mut bonus = mv.dmg_pct;
        if am.has(p::BERSERKER) {
            dmg *= 1.0 + (am.maxhp - am.hp) as f64 / am.maxhp as f64;
        }
        // WAR PAINT: +30% damage below 50% HP
        if am.spec.item == it::WAR_PAINT && am.hp * 2 <= am.maxhp {
            bonus += 30.0;
        }
        dmg *= 1.0 + bonus / 100.0;
        dmg *= 1.0 - (100.0f64).min(self.reduction(t)) / 100.0;
        dmg *= self.spread_mult(a, t, mv);
        dmg *= (1.0f64).min((0.1f64).max(1.0 - self.tokens[tm.side][SHELL] as f64 * 0.02));
        dmg
    }

    // ---- hidden information: the AI judges an enemy only by what a player sees
    fn ai_eff(&self, t: usize, s: usize) -> f64 {
        if s == HP {
            return self.ai_maxhp(t);
        }
        let tm = &self.mons[t];
        let mut v = tm.spec.est[s] as f64;
        if let Some(b) = stat_buff(s) {
            if tm.buffs[b] > 0 {
                v *= UP_MULT;
            }
        }
        if let Some(d) = stat_debuff(s) {
            if tm.debuffs[d] > 0 {
                v *= BRK_MULT;
            }
        }
        v
    }

    fn ai_maxhp(&self, t: usize) -> f64 {
        let tm = &self.mons[t];
        let mut h = tm.spec.est[HP] as f64;
        if tm.known(p::BIG_HEART) {
            h *= 1.2;
        }
        if tm.known(p::MIGHTY_FLUFF) {
            h *= 2.0;
        }
        h
    }

    fn ai_reduction(&self, t: usize) -> f64 {
        let tm = &self.mons[t];
        let mut r = 0.0;
        if tm.known(p::BLUBBER) {
            r += 10.0;
        }
        if tm.known(p::CHUBBY) && tm.hp * 2 >= tm.maxhp {
            r += 15.0;
        }
        if tm.k_item && tm.spec.item == it::TUFT_OF_FUR && is_front(tm.slot) {
            r += 5.0;
        }
        r
    }

    fn ai_hit_chance(&self, a: usize, t: usize) -> f64 {
        let tm = &self.mons[t];
        if tm.buffs[BURROW] > 0 {
            return 0.0;
        }
        let pr = if self.mons[a].debuffs[BLIND] > 0 { 0.75 } else { 1.0 };
        let mut ev = BASE_MISS + 2 * self.tokens[tm.side][DARKNESS];
        if tm.known(p::PHANTOM) && tm.has_any_buff() {
            ev += 15;
        }
        if tm.known(p::SLIMY_SCALES) && tm.buffs[REGEN] > 0 {
            ev += 15;
        }
        if tm.k_item && tm.spec.item == it::FEATHER && is_back(tm.slot) {
            ev += 15;
        }
        pr * (0.0f64).max(1.0 - ev.min(100) as f64 / 100.0)
    }

    fn expected_hit(&self, a: usize, t: usize, mv: &Move, power: i64) -> f64 {
        let (am, tm) = (&self.mons[a], &self.mons[t]);
        if tm.buffs[INVINCIBLE] > 0 {
            return 0.0;
        }
        let off = am.eff(mv.stat);
        let de = self.ai_eff(t, if mv.phys { DEF } else { RES });
        let mut dmg = (off * self.hit_power(t, mv, power) as f64 * 0.015 + 2.0) * (80.0 / (80.0 + de)) * mv.mul;
        dmg *= self.g.house_mult(mv.house, &tm.spec.houses);
        if am.spec.houses.contains(&mv.house) {
            dmg *= 1.25;
        }
        let mut bonus = mv.dmg_pct;
        if am.has(p::BERSERKER) {
            dmg *= 1.0 + (am.maxhp - am.hp) as f64 / am.maxhp as f64;
        }
        // WAR PAINT: +30% damage below 50% HP
        if am.spec.item == it::WAR_PAINT && am.hp * 2 <= am.maxhp {
            bonus += 30.0;
        }
        dmg *= 1.0 + bonus / 100.0;
        dmg *= 1.0 - (100.0f64).min(self.ai_reduction(t)) / 100.0;
        dmg *= self.spread_mult(a, t, mv);
        dmg *= (1.0f64).min((0.1f64).max(1.0 - self.tokens[tm.side][SHELL] as f64 * 0.02));
        let crit = if tm.known(p::SLIMEY_STUFF) && tm.has_any_buff() { 0.0 } else { self.crit_chance(a, mv) as f64 };
        let mut d = dmg * (1.0 + (CRIT_MULT - 1.0) * crit / 100.0);
        if tm.k_item && tm.xi == it::HEROIC_SASH && is_front(tm.slot) {
            d = d.min(self.ai_maxhp(t) * 0.4);
        }
        d = (1.0f64).max(d.min(DMG_CAP as f64));
        if mv.expunge && tm.debuffs[POISON] > 0 {
            d += self.expunge_dmg(a, t, self.ai_maxhp(t));
        }
        d * self.ai_hit_chance(a, t)
    }

    fn unknown_frac(&self, t: usize) -> f64 {
        let tm = &self.mons[t];
        (tm.spec.moves.len() - tm.k_moves.len()) as f64 / tm.spec.moves.len().max(1) as f64
    }

    fn ai_threat(&self, t: usize) -> f64 {
        let tm = &self.mons[t];
        let mut known: f64 = 0.0;
        for &i in &tm.k_moves {
            let mv = &tm.spec.moves[i];
            if mv.cat == 0 && mv.power > 0 {
                let spread = if matches!(mv.target, Tgt::AE | Tgt::FE | Tgt::BE) { 1.8 } else { 1.0 };
                known = pymax(known, mv.power as f64 * mv.trig as f64 * tm.spec.est[mv.stat] as f64 * spread);
            }
        }
        pymax(known, tm.spec.prior.threat * self.unknown_frac(t))
    }

    fn may_attack(&self, t: usize, phys: bool) -> f64 {
        let tm = &self.mons[t];
        for &i in &tm.k_moves {
            let mv = &tm.spec.moves[i];
            if mv.cat == 0 && mv.power > 0 && mv.phys == phys {
                return 1.0;
            }
        }
        let u = (tm.spec.moves.len() - tm.k_moves.len()) as i32;
        let f = if phys { tm.spec.prior.phys } else { tm.spec.prior.mag };
        1.0 - (1.0 - f).powi(u)
    }

    fn debuff_pot(&self, f: usize, full: bool) -> f64 {
        let fm = &self.mons[f];
        let g = self.g;
        if full {
            let mut v = fm.spec.dval.iter().copied().fold(None, |a: Option<f64>, x| Some(match a { None => x, Some(a) => pymax(a, x) })).unwrap_or(0.0);
            v += fm.spec.passives.iter().map(|&q| g.passive_debuff[q as usize]).sum::<i64>() as f64;
            return v + g.item_debuff[fm.spec.item as usize] as f64;
        }
        let mut v = fm.k_moves.iter().map(|&i| fm.spec.dval[i]).fold(None, |a: Option<f64>, x| Some(match a { None => x, Some(a) => pymax(a, x) })).unwrap_or(0.0);
        v = pymax(v, fm.spec.prior.debuff_mv * if self.unknown_frac(f) > 0.0 { 1.0 } else { 0.0 });
        let kp = fm.k_pass.iter().map(|&q| g.passive_debuff[q as usize]).sum::<i64>() as f64;
        v += pymax(kp, fm.spec.prior.debuff_pass);
        if fm.k_item {
            v += g.item_debuff[fm.spec.item as usize] as f64;
        }
        v
    }

    fn hexproof_value(&self, m: usize, full: bool) -> f64 {
        let fs = 1 - self.mons[m].side;
        let mut tot = 0.0;
        for &f in &self.sides[fs] {
            if self.mons[f].alive {
                tot += self.debuff_pot(f, full);
            }
        }
        (35.0f64).min(0.5 * tot)
    }

    /// a fingerprint of everything a passive can change (HP, shield, statuses, slot, turn meter,
    /// cooldowns, tokens): a passive whose step changed it has visibly done something
    fn board_fp(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for m in &self.mons {
            (m.hp, m.shield, m.buffs, m.debuffs, m.slot, m.alive, m.meter.to_bits()).hash(&mut h);
            m.cds.hash(&mut h);
        }
        self.tokens.hash(&mut h);
        h.finish()
    }

    fn do_hit(&mut self, a: usize, t: usize, mv: &Move, power: i64) -> bool {
        // BURROW: hits from the other side always miss
        if self.mons[t].buffs[BURROW] > 0 && self.mons[a].side != self.mons[t].side {
            self.mons[t].c_tank += 10.0;
            return false;
        }
        if self.mons[a].debuffs[BLIND] > 0 && self.rng.random() < 0.25 {
            return false;
        }
        if self.mons[t].buffs[EVADE] > 0 {
            self.mons[t].buffs[EVADE] = 0;
            self.mons[t].c_tank += 10.0;
            return false;
        }
        let tside = self.mons[t].side;
        let mut ev = BASE_MISS + 2 * self.tokens[tside][DARKNESS];
        let phantom = self.mons[t].has(p::PHANTOM) && self.mons[t].has_any_buff();
        let slimy = self.mons[t].has(p::SLIMY_SCALES) && self.mons[t].buffs[REGEN] > 0;
        if phantom {
            ev += 15;
        }
        if slimy {
            ev += 15;
        }
        // FEATHER: +15% evasion while in the BACK
        let feather = self.mons[t].spec.item == it::FEATHER && is_back(self.mons[t].slot);
        if feather {
            ev += 15;
        }
        if self.rng.random() * 100.0 < ev as f64 {
            if phantom {
                self.mons[t].reveal(p::PHANTOM);
            }
            if slimy {
                self.mons[t].reveal(p::SLIMY_SCALES);
            }
            if feather {
                self.mons[t].k_item = true;
            }
            return false;
        }
        for q in [p::BLUBBER, p::CHUBBY, p::BIG_HEART, p::MIGHTY_FLUFF] {
            if self.mons[t].has(q) {
                self.mons[t].reveal(q);
            }
        }
        if self.mons[t].spec.item == it::TUFT_OF_FUR && is_front(self.mons[t].slot) {
            self.mons[t].k_item = true;
        }
        // the attacker's damage passives show once they change a hit
        if self.mons[a].has(p::BERSERKER) && self.mons[a].hp < self.mons[a].maxhp {
            self.mons[a].reveal(p::BERSERKER);
        }
        let mut dmg = self.base_damage(a, t, mv, power) * self.rng.uniform(0.9, 1.1);
        if self.rng.random() * 100.0 < self.crit_chance(a, mv) as f64 {
            if self.mons[a].has(p::WARP_SPEED) && self.mons[a].buffs[HASTE] > 0 {
                self.mons[a].reveal(p::WARP_SPEED);
            }
            if !self.crit_proof(t) {
                dmg *= CRIT_MULT;
            } else if self.mons[t].has(p::SLIMEY_STUFF) {
                self.mons[t].reveal(p::SLIMEY_STUFF);
            }
        }
        let mut dmg = rnd(dmg).max(1);
        if self.mons[t].buffs[INVINCIBLE] > 0 {
            self.mons[t].c_tank += 100.0 * dmg as f64 / self.mons[t].maxhp as f64;
            dmg = 0;
        }
        let hp_before = self.mons[t].hp;
        // the hit's full damage after the caps: what NECTAR DRAIN / SHIELD BASH work from
        let tm = &self.mons[t];
        let sash = if tm.xi == it::HEROIC_SASH && is_front(tm.slot) { tm.maxhp * 2 / 5 } else { DMG_CAP };
        let dealt = dmg.min(sash).min(DMG_CAP);
        let absorbed = self.raw_damage(t, dmg);
        let lost = hp_before - self.mons[t].hp;
        if self.hit_log.is_some() {
            self.hit_mid = Some(self.hit_snap());
        }
        let tmax = self.mons[t].maxhp as f64;
        self.mons[a].c_dmg += 100.0 * (lost + absorbed) as f64 / tmax;
        self.mons[t].c_tank += 100.0 * (lost + absorbed) as f64 / tmax;
        if dealt > 0 && self.mons[a].alive {
            if mv.drain_heal > 0.0 {
                self.heal(a, rnd(dealt as f64 * mv.drain_heal).max(1), Some(a), false);
            }
            if mv.drain_shield > 0.0 {
                // v0.829: an ON SHIELDED gain like any other (COUNTER STANCE, OVERGUARD, STEEL SKIN)
                self.give_shield(a, rnd(dealt as f64 * mv.drain_shield).max(1), Some(a));
            }
        }
        // ON ATTACK (per hit). The game (ApplyDamageToTarget) runs these BEFORE the move's own effects:
        // the attacker's passives in list order (SCOUNDREL at its place), then the held item.
        // So e.g. VENOMOUS' POISON is still blocked by HEXPROOF when the move then removes all BUFFS.
        let k = mv.scoundrel_at.min(mv.hit_extra.len());
        if k > 0 {
            self.apply_effects(a, t, mv, &mv.hit_extra[..k]);
        }
        if self.mons[t].alive && self.mons[a].has(p::SCOUNDREL) && self.rng.random() < 0.5 && self.remove_buffs(t, 1) > 0 {
            self.mons[a].reveal(p::SCOUNDREL);
        }
        if k < mv.hit_extra.len() {
            self.apply_effects(a, t, mv, &mv.hit_extra[k..]);
        }
        if self.mons[t].alive && self.mons[a].spec.item == it::BALL_OF_FIRE && self.rng.random() < 0.5 {
            self.mons[a].k_item = true;
            self.apply_debuff(t, BURN, 2, Some(a));
        }
        self.apply_effects(a, t, mv, &mv.effects);
        // EXPUNGE: up to 3 of the target's POISON stacks trigger at once and are used up
        if mv.expunge && self.mons[t].hp > 0 && self.mons[t].debuffs[POISON] > 0 {
            let used = self.mons[t].debuffs[POISON].min(3);
            self.mons[t].debuffs[POISON] -= used;
            let n = used * self.dot_triggers(t, POISON);
            self.dot_hits(t, n, Some(a));
        }
        if self.mons[t].hp > 0 && self.mons[a].alive {
            self.on_damaged(t, a);
        }
        self.check_dead(t);
        true
    }

    fn on_damaged(&mut self, t: usize, a: usize) {
        let spec = self.mons[t].spec;
        let tside = self.mons[t].side;
        for &q in &spec.passives {
            let fp0 = self.board_fp();
            match q {
                p::STALWART => {
                    let amt = rnd(self.mons[t].maxhp as f64 * 0.05);
                    self.give_shield(t, amt, Some(t));
                }
                p::TACTICIAN => self.mons[t].meter = (100.0f64).min(self.mons[t].meter + 15.0),
                p::FLIGHT => {
                    if self.rng.random() < 0.25 {
                        self.apply_buff(t, EVADE, 1, Some(t), false);
                    }
                }
                p::COPYCAT => {
                    for b in 0..BURROW { // v0.830: every buff but BURROW (the last one)
                        if self.mons[a].buffs[b] > 0 {
                            let d = self.mons[a].buffs[b];
                            self.apply_buff(t, b, d, Some(t), false);
                        }
                    }
                }
                p::SAPROLING => {
                    if self.rng.random() < 0.5 {
                        self.add_token(tside, LEAF, 1, Some(t));
                    }
                }
                p::SLUDGE => {
                    if self.rng.random() < 0.5 {
                        self.mons[t].reveal(q);
                        self.apply_debuff(a, SLOW, 2, Some(t));
                    }
                }
                p::CURSED => {
                    if self.rng.random() < 0.5 {
                        self.mons[t].reveal(q);
                        let d = self.rng.below(N_DEBUFFS);
                        self.apply_debuff(a, d, 2, Some(t));
                    }
                }
                p::TOXIC_BODY => {
                    if self.rng.random() < 0.5 {
                        self.mons[t].reveal(q);
                        self.apply_debuff(a, POISON, 2, Some(t));
                    }
                }
                p::DARK_HARVEST => {
                    if self.rng.random() < 0.25 {
                        self.add_token(tside, DARKNESS, 1, Some(t));
                    }
                }
                p::TUNNELER => {
                    if !self.mons[t].once.has(q) && self.rng.random() < 0.5 {
                        self.mons[t].once.add(q);
                        self.mons[t].reveal(q);
                        self.apply_buff(t, BURROW, 2, Some(t), false);
                    }
                }
                p::ROCK_ARMOR => {
                    self.apply_buff(t, DEFUP, 2, Some(t), false);
                    self.apply_buff(t, RESUP, 2, Some(t), false);
                }
                _ => {}
            }
            // the enemy card shows a passive once it has done something
            if self.board_fp() != fp0 {
                self.mons[t].reveal(q);
            }
        }
        match spec.item {
            it::PEBBLES => {
                let amt = rnd(self.mons[t].maxhp as f64 * 0.05);
                self.give_shield(t, amt, Some(t));
            }
            it::SPIKY_URCHIN => {
                self.mons[t].k_item = true;
                self.apply_debuff(a, POISON, 2, Some(t));
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------- effects
    fn apply_effects(&mut self, a: usize, t: usize, mv: &Move, effects: &[Eff]) {
        for e in effects {
            let ch = e.ch();
            if ch < 100 && self.rng.random() * 100.0 >= ch as f64 {
                continue;
            }
            match *e {
                Eff::Debuff { d, dur, .. } => self.apply_debuff(t, d, dur, Some(a)),
                Eff::Buff { b, dur, .. } => self.apply_buff(t, b, dur, Some(a), true),
                Eff::SelfBuff { b, dur, .. } => self.apply_buff(a, b, dur, Some(a), true),
                Eff::Token { t: tok, n, .. } => {
                    let s = self.mons[a].side;
                    self.add_token(s, tok, n, Some(a));
                }
                Eff::Shuffle { .. } => {
                    if !mv.slugger {
                        self.shuffle(t);
                    }
                }
                Eff::Swap { .. } => self.swap(a, t),
                Eff::RmBuff { n, .. } => {
                    let k = self.remove_buffs(t, n);
                    self.mons[a].c_util += (4 * k) as f64;
                }
                Eff::RmDebuff { n, .. } => {
                    let k = self.remove_debuffs(t, n);
                    self.mons[a].c_util += (6 * k) as f64;
                }
                Eff::RmTok { n, .. } => {
                    let side = 1 - self.mons[a].side;
                    let cnt;
                    if n < 0 {
                        cnt = self.total_tokens(side);
                        self.tokens[side] = [0; 4];
                    } else {
                        let mut c = 0;
                        for _ in 0..n {
                            let have: Vec<usize> = (0..4).filter(|&i| self.tokens[side][i] > 0).collect();
                            if have.is_empty() {
                                break;
                            }
                            let j = self.rng.below(have.len());
                            self.tokens[side][have[j]] -= 1;
                            c += 1;
                        }
                        cnt = c;
                    }
                    self.mons[a].c_util += (3 * cnt) as f64;
                }
                Eff::Cd { n, .. } => {
                    let tm = &mut self.mons[t];
                    for (i, m2) in tm.spec.moves.iter().enumerate() {
                        if m2.cd > 0 {
                            tm.cds[i] = 0.max(m2.cd.min(tm.cds[i] + n));
                        }
                    }
                    self.mons[a].c_util += 5.0;
                }
                Eff::Meter { n, .. } => {
                    self.mons[t].meter = (0.0f64).max((100.0f64).min(self.mons[t].meter + n as f64));
                    self.mons[a].c_util += n.abs() as f64 / 5.0;
                }
                Eff::DblTok { .. } => {
                    let side = self.mons[a].side;
                    for i in 0..4 {
                        let cur = self.tokens[side][i];
                        self.add_token(side, i, cur, Some(a));
                    }
                }
                Eff::RndBuff { dur, .. } => {
                    let b = self.rng.below(BURROW); // any buff but BURROW, like the game's random buff
                    self.apply_buff(t, b, dur, Some(a), true); // v0.830: HEXPROOF from it clears debuffs too
                }
            }
        }
    }

    fn shuffle(&mut self, m: usize) {
        if !self.mons[m].alive {
            return;
        }
        let other_slot = lane_partner(self.mons[m].slot);
        let other = self.at_slot(self.mons[m].side, other_slot);
        let old = self.mons[m].slot;
        self.mons[m].slot = other_slot;
        if let Some(o) = other {
            self.mons[o].slot = old;
            self.on_swap(o);
        }
        self.on_swap(m);
    }

    fn swap(&mut self, a: usize, b: usize) {
        if a == b || !self.mons[a].alive || !self.mons[b].alive || self.mons[a].side != self.mons[b].side {
            return;
        }
        let s = self.mons[a].slot;
        self.mons[a].slot = self.mons[b].slot;
        self.mons[b].slot = s;
        self.on_swap(a);
        self.on_swap(b);
    }

    fn on_swap(&mut self, m: usize) {
        if self.mons[m].has(p::ELASTIC) {
            self.mons[m].reveal(p::ELASTIC);
            self.apply_buff(m, INVINCIBLE, 2, Some(m), false);
        }
    }

    // ------------------------------------------------------------- battle start
    fn battle_start(&mut self) {
        for m in 0..self.mons.len() {
            let spec = self.mons[m].spec;
            let side = self.mons[m].side;
            let team = self.sides[side].clone();
            let foes = self.sides[1 - side].clone();
            for &q in &spec.passives {
                if BATTLE_START_SEEN.contains(&q) && ((q != p::BRUISER && q != p::BUSHIDO) || self.mons[m].front()) {
                    self.mons[m].reveal(q);
                }
                let fp0 = self.board_fp();
                match q {
                    p::ANIMATED => self.apply_buff(m, HASTE, 2, Some(m), false),
                    p::STINKY => {
                        for &f in &foes {
                            if self.mons[f].alive && self.mons[f].front() {
                                self.apply_debuff(f, SLOW, 2, Some(m));
                            }
                        }
                    }
                    p::GALEFORCE => {
                        for &al in &team {
                            self.apply_buff(al, HASTE, 2, Some(m), false);
                        }
                    }
                    p::MY_HERO => {
                        self.apply_buff(m, INVINCIBLE, 1, Some(m), false);
                    }
                    p::FOREST_GUARD => {
                        for &al in &team {
                            let amt = rnd(self.mons[al].maxhp as f64 * 0.15);
                            self.give_shield(al, amt, Some(m));
                        }
                    }
                    p::SUNFLARE => self.add_token(side, SUNLIGHT, 2, Some(m)),
                    p::SEASHORE => {
                        if self.rng.random() < 0.75 {
                            self.add_token(side, SHELL, 1, Some(m));
                        }
                    }
                    p::REGROWTH => {
                        if self.rng.random() < 0.75 {
                            self.add_token(side, LEAF, 1, Some(m));
                        }
                    }
                    p::SUPERCHARGE => self.apply_buff(m, MAGUP, 2, Some(m), false),
                    p::CLOUD_SEED => {
                        for &al in &team {
                            self.apply_buff(al, REGEN, 5, Some(m), false);
                        }
                    }
                    p::BRUISER => {
                        if self.mons[m].front() {
                            self.apply_buff(m, ATKUP, 2, Some(m), false);
                            self.apply_buff(m, DEFUP, 2, Some(m), false);
                        }
                    }
                    p::BUSHIDO => {
                        if self.mons[m].front() {
                            self.apply_buff(m, ATKUP, 3, Some(m), false);
                            self.apply_buff(m, HASTE, 3, Some(m), false);
                        }
                    }
                    p::SPELLSHIELD => self.apply_buff(m, HEXPROOF, 5, Some(m), false),
                    p::SLIMEY_STUFF => self.apply_buff(m, HEXPROOF, 3, Some(m), false),
                    p::ATOMIC_ROAR => {
                        for d in [MAGBRK, ATKBRK] {
                            for &f in &foes {
                                if self.mons[f].alive && self.rng.random() < 0.25 {
                                    self.apply_debuff(f, d, 1, Some(m));
                                }
                            }
                        }
                    }
                    p::WONDER_CHIRP => {
                        for &al in &team {
                            let b = self.rng.below(BURROW); // v0.829: any buff but BURROW (the last one)
                            self.apply_buff(al, b, 1, Some(m), false);
                        }
                    }
                    p::GUARD => self.apply_buff(m, DEFUP, 3, Some(m), false),
                    p::BARRIER => self.apply_buff(m, RESUP, 3, Some(m), false),
                    p::QUICK_SHIELD => {
                        let amt = rnd(self.mons[m].maxhp as f64 * 0.10);
                        self.give_shield(m, amt, Some(m));
                    }
                    _ => {}
                }
                if self.board_fp() != fp0 {
                    self.mons[m].reveal(q);
                }
            }
            match spec.item {
                it::NOCONUT => {
                    // v0.829: 50% chance, like the other fruits
                    if self.rng.random() < 0.5 {
                        let amt = rnd(self.mons[m].maxhp as f64 * 0.15);
                        self.give_shield(m, amt, Some(m));
                    }
                }
                it::IRON_BARK => {
                    let amt = rnd(self.mons[m].maxhp as f64 * 0.10);
                    self.give_shield(m, amt, Some(m));
                }
                it::CHAMPION_RING => self.apply_buff(m, INVINCIBLE, 99, Some(m), false),
                it::RIBBON if self.mons[m].xi == it::RIBBON => {
                    self.mons[m].k_item = true;
                    self.apply_buff(m, REGEN, 99, Some(m), false);
                }
                it::GHOSTBERRY => {
                    if self.rng.random() < 0.5 {
                        self.apply_buff(m, EVADE, 1, Some(m), false);
                    }
                }
                it::CARROT => {
                    if self.rng.random() < 0.5 {
                        self.apply_buff(m, REGEN, 3, Some(m), false);
                    }
                }
                it::CABBAGE => {
                    if self.rng.random() < 0.5 {
                        self.apply_buff(m, DEFUP, 2, Some(m), false);
                    }
                }
                it::PUNKIN => {
                    if self.rng.random() < 0.5 {
                        let inc = rnd(self.mons[m].maxhp as f64 * 0.10);
                        self.mons[m].maxhp += inc;
                        self.mons[m].hp += inc;
                    }
                }
                it::CORN => {
                    if self.rng.random() < 0.5 {
                        self.apply_buff(m, HASTE, 2, Some(m), false);
                    }
                }
                it::EGGPLANT => {
                    if self.rng.random() < 0.5 {
                        self.apply_buff(m, MAGUP, 2, Some(m), false);
                    }
                }
                it::ONION => {
                    if self.rng.random() < 0.5 {
                        for &f in &foes {
                            if self.mons[f].alive && self.mons[f].front() {
                                self.apply_debuff(f, BLIND, 2, Some(m));
                            }
                        }
                    }
                }
                it::POTATO => {
                    if self.rng.random() < 0.5 {
                        self.apply_buff(m, ATKUP, 2, Some(m), false);
                    }
                }
                it::BROCKLY => {
                    if self.rng.random() < 0.5 {
                        self.apply_buff(m, HEXPROOF, 2, Some(m), false);
                    }
                }
                it::TURNOP => {
                    if self.rng.random() < 0.5 {
                        self.apply_buff(m, INVINCIBLE, 1, Some(m), false);
                    }
                }
                it::MYSTERY_SKULL => {
                    for &f in &foes {
                        if self.mons[f].alive && self.rng.random() < 0.5 {
                            let d = if self.rng.random() < 0.5 { DEFBRK } else { RESBRK };
                            self.apply_debuff(f, d, 2, Some(m));
                        }
                    }
                }
                _ => {}
            }
            // v0.830: after the holder's other battle-start effects, so DEF UP / DEF BREAK count
            if self.mons[m].has(p::EXOSKELETON) {
                let amt = rnd(self.mons[m].eff(DEF) * 0.25).max(1);
                self.give_shield(m, amt, Some(m));
            }
        }
        for m in 0..self.mons.len() {
            // v0.825 (GetStartingTurnMeter): random part 0-15 -> 0-5, so turn order follows SPD more closely
            let v = self.mons[m].eff_spd() + LEVEL * 0.25 + self.rng.uniform(0.0, 5.0);
            self.mons[m].meter = (99.0f64).min(v);
        }
    }

    // ------------------------------------------------------------- turn pieces
    fn turn_start_passives(&mut self, m: usize) {
        let spec = self.mons[m].spec;
        let side = self.mons[m].side;
        for &q in &spec.passives {
            if !self.mons[m].alive {
                return;
            }
            let hpfrac = self.mons[m].hpf();
            let fp0 = self.board_fp();
            match q {
                p::SHORT_REST => {
                    if hpfrac <= 0.75 {
                        let amt = rnd(self.mons[m].maxhp as f64 * 0.10);
                        self.heal(m, amt, Some(m), false);
                    }
                }
                p::LONG_REST => {
                    if hpfrac <= 0.5 && !self.mons[m].once.has(q) {
                        self.mons[m].once.add(q);
                        let amt = self.mons[m].maxhp;
                        self.heal(m, amt, Some(m), false);
                    }
                }
                p::APOCALYPSE => {
                    if hpfrac <= 0.25 {
                        for c in self.mons[m].cds.iter_mut() {
                            *c = 0;
                        }
                    }
                }
                p::VICIOUS => {
                    self.mons[m].reveal(q);
                    for f in self.sides[1 - side].clone() {
                        if self.mons[f].alive && self.mons[f].front() {
                            self.apply_debuff(f, DEFBRK, 2, Some(m));
                        }
                    }
                }
                p::LAST_STAND => {
                    if hpfrac <= 0.5 && !self.mons[m].once.has(q) {
                        self.mons[m].once.add(q);
                        self.apply_buff(m, INVINCIBLE, 2, Some(m), false);
                    }
                }
                p::LUCKY_CHARM => {
                    if self.rng.random() < 0.25 {
                        self.apply_buff(m, EVADE, 2, Some(m), false);
                    }
                }
                p::SMOLDER => {
                    let foes = self.living(1 - side);
                    self.mons[m].reveal(q);
                    if !foes.is_empty() {
                        let f = foes[self.rng.below(foes.len())];
                        self.apply_debuff(f, BURN, 2, Some(m));
                    }
                }
                p::HOT_HEAD => self.add_token(side, SUNLIGHT, 1, Some(m)),
                p::CALM_MIST => {
                    for al in self.sides[side].clone() {
                        let amt = rnd(self.mons[al].maxhp as f64 * 0.05);
                        self.heal(al, amt, Some(m), false);
                    }
                }
                p::SEASHORE => {
                    if self.rng.random() < 0.75 {
                        self.add_token(side, SHELL, 1, Some(m));
                    }
                }
                p::REGROWTH => {
                    if self.rng.random() < 0.75 {
                        self.add_token(side, LEAF, 1, Some(m));
                    }
                }
                p::RAINBOW_AURA => {
                    if hpfrac <= 0.75 {
                        self.apply_buff(m, REGEN, 3, Some(m), false);
                    }
                }
                p::RANDOM_POISON => {
                    let foes = self.living(1 - side);
                    self.mons[m].reveal(q);
                    if !foes.is_empty() {
                        let f = foes[self.rng.below(foes.len())];
                        self.apply_debuff(f, POISON, 2, Some(m));
                    }
                }
                p::CHAOS => {
                    let foes = self.living(1 - side);
                    self.mons[m].reveal(q);
                    if !foes.is_empty() {
                        let f = foes[self.rng.below(foes.len())];
                        let d = self.rng.below(N_DEBUFFS);
                        self.apply_debuff(f, d, 1, Some(m));
                    }
                }
                p::SHADOW_GIFT => {
                    if self.rng.random() < 0.5 {
                        self.add_token(side, DARKNESS, 1, Some(m));
                    }
                }
                p::DRAGOON_SOUL => {
                    if hpfrac <= 0.5 && !self.mons[m].once.has(q) {
                        self.mons[m].once.add(q);
                        self.mons[m].debuffs = [0; N_DEBUFFS];
                        let amt = self.mons[m].maxhp;
                        self.heal(m, amt, Some(m), false);
                    }
                }
                _ => {}
            }
            if self.board_fp() != fp0 {
                self.mons[m].reveal(q);
            }
        }
        let mon = &self.mons[m];
        if spec.item == it::PLUMBERRY && mon.hp * 2 <= mon.maxhp && !mon.once_plum {
            self.mons[m].once_plum = true;
            let amt = rnd(self.mons[m].maxhp as f64 * 0.15);
            self.heal(m, amt, Some(m), false);
        } else if spec.item == it::TIME_SHARD {
            for c in self.mons[m].cds.iter_mut() {
                if *c > 0 {
                    *c -= 1;
                }
            }
        } else if spec.item == it::WILD_MOSS {
            // WILD MOSS: TURN START removes all its debuffs
            if self.remove_debuffs(m, 99) > 0 {
                self.mons[m].k_item = true;
            }
        } else if spec.item == it::SMOOTH_SHELL && self.rng.random() < 0.3 {
            self.add_token(side, SHELL, 1, Some(m));
        }
    }

    fn turn_end_passives(&mut self, m: usize) {
        if !self.mons[m].alive {
            return;
        }
        let spec = self.mons[m].spec;
        for &q in &spec.passives {
            if q == p::REGEN_SCALES {
                let amt = rnd(self.mons[m].maxhp as f64 * 0.10);
                if self.heal(m, amt, Some(m), false) > 0 {
                    self.mons[m].reveal(q);
                }
            } else if q == p::HEAVY_PLATE {
                let amt = rnd(self.mons[m].maxhp as f64 * 0.10);
                self.give_shield(m, amt, Some(m));
                self.mons[m].reveal(q);
            }
        }
    }

    /// the turn's LEAF token, plus one more if a standing teammate has MULTI LEAF
    fn leaf_heal(&mut self, m: usize) {
        if !self.leaf_one(m) {
            return;
        }
        let side = self.mons[m].side;
        let multi = self.sides[side].iter().copied().find(|&i| self.mons[i].alive && self.mons[i].has(p::MULTI_LEAF));
        if let Some(x) = multi {
            if self.leaf_one(m) {
                self.mons[x].reveal(p::MULTI_LEAF);
            }
        }
    }

    /// HOT ENGINE: TURN START, use 1 SUNLIGHT to trigger BURN on every burned enemy (the BURN stays)
    fn hot_engine(&mut self, m: usize) {
        if !self.mons[m].alive || !self.mons[m].has(p::HOT_ENGINE) {
            return;
        }
        let side = self.mons[m].side;
        let burned: Vec<usize> = self.living(1 - side).iter().copied().filter(|&f| self.mons[f].debuffs[BURN] > 0).collect();
        if self.tokens[side][SUNLIGHT] <= 0 || burned.is_empty() {
            return;
        }
        self.tokens[side][SUNLIGHT] -= 1;
        self.mons[m].reveal(p::HOT_ENGINE);
        for f in burned {
            let n = self.dot_triggers(f, BURN);
            self.dot_hits(f, n, Some(m));
        }
    }

    /// how many times one POISON / BURN trigger hits m: 1, plus 1 per living enemy with MAX POISON / MAX BURN / MAX POLLEN
    fn dot_triggers(&mut self, m: usize, d: usize) -> i64 {
        let mut n = 1;
        let fs = 1 - self.mons[m].side;
        for k in 0..self.sides[fs].len() {
            let f = self.sides[fs][k];
            if self.mons[f].alive && self.mons[f].dot_n(d) > 0 {
                n += self.mons[f].dot_n(d);
                for q in [dot_max(d), p::MAX_POLLEN] {
                    if self.mons[f].has(q) {
                        self.mons[f].reveal(q);
                    }
                }
            }
        }
        n
    }

    /// n status hits of 10% MAX HP each
    fn dot_hits(&mut self, m: usize, n: i64, src: Option<usize>) {
        for _ in 0..n {
            if !self.mons[m].alive {
                break;
            }
            let dmg = rnd(self.mons[m].maxhp as f64 * 0.1).max(1);
            let before = self.mons[m].hp;
            let ab = self.raw_damage(m, dmg);
            let pct = 100.0 * (before - self.mons[m].hp + ab) as f64 / self.mons[m].maxhp as f64;
            self.mons[m].c_tank += pct;
            if let Some(s) = src {
                self.mons[s].c_dmg += pct;
            }
            self.check_dead(m);
        }
    }

    fn leaf_one(&mut self, m: usize) -> bool {
        let side = self.mons[m].side;
        if self.tokens[side][LEAF] <= 0 {
            return false;
        }
        let mut best = None;
        let mut low = 1.0;
        for &al in &self.sides[side] {
            let am = &self.mons[al];
            if am.alive {
                let f = am.hpf();
                if f <= 0.75 && f < low {
                    best = Some(al);
                    low = f;
                }
            }
        }
        let Some(b) = best else { return false };
        self.tokens[side][LEAF] -= 1;
        let amt = rnd(self.mons[b].maxhp as f64 * 0.15);
        self.heal(b, amt, None, false);
        true
    }

    fn end_of_turn_ticks(&mut self, m: usize) {
        for d in [POISON, BURN] {
            if !self.mons[m].alive || self.mons[m].debuffs[d] <= 0 {
                continue;
            }
            let n = self.dot_triggers(m, d);
            let src = self.mons[m].dot_src[if d == POISON { 0 } else { 1 }];
            self.dot_hits(m, n, src);
        }
        // Dec 14 2026 game update: REGEN heals at the end of the turn, after POISON and BURN (was: start of turn)
        if self.mons[m].alive && self.mons[m].buffs[REGEN] > 0 {
            let amt = rnd(self.mons[m].maxhp as f64 * 0.1).max(1);
            self.heal(m, amt, Some(m), false);
        }
    }

    fn advance_cds(&mut self, m: usize, used: Option<usize>) {
        let mon = &mut self.mons[m];
        for c in mon.cds.iter_mut() {
            if *c > 0 {
                *c -= 1;
            }
        }
        if let Some(u) = used {
            if mon.spec.moves[u].cd > 0 {
                mon.cds[u] = mon.spec.moves[u].cd;
            }
        }
    }

    fn available(&self, m: usize) -> Few {
        let mon = &self.mons[m];
        let sil = mon.debuffs[SILENCE] > 0;
        let mut out = Few::new();
        for i in 0..mon.spec.moves.len() {
            if mon.cds[i] <= 0 && !(sil && mon.spec.moves[i].cd > 0) {
                out.push(i);
            }
        }
        out
    }

    // ------------------------------------------------------------- targeting
    fn targets_for(&self, a: usize, code: Tgt, chosen: Option<usize>) -> Few {
        let aside = self.mons[a].side;
        let es = 1 - aside;
        let pick = |side: usize, f: &dyn Fn(u8) -> bool| -> Few {
            let mut o = Few::new();
            for &i in &self.sides[side] {
                if self.mons[i].alive && f(self.mons[i].slot) {
                    o.push(i);
                }
            }
            o
        };
        let one = |x: usize| { let mut o = Few::new(); o.push(x); o };
        match code {
            Tgt::SE | Tgt::SA => match chosen {
                Some(c) if self.mons[c].alive => one(c),
                _ => Few::new(),
            },
            Tgt::FE => pick(es, &is_front),
            Tgt::BE => pick(es, &is_back),
            Tgt::AE => self.living(es),
            Tgt::FA => pick(aside, &is_front),
            Tgt::BA => pick(aside, &is_back),
            Tgt::AA => pick(aside, &|_| true),
            Tgt::S => {
                if self.mons[a].alive { one(a) } else { Few::new() }
            }
            _ => Few::new(),
        }
    }

    fn random_target(&mut self, a: usize, mv: &Move, enemy: bool) -> Option<usize> {
        let aside = self.mons[a].side;
        let c: Vec<usize> = if enemy {
            self.living(1 - aside).to_vec()
        } else {
            let c: Vec<usize> = self.living(aside).to_vec();
            if mv.cat == 1 {
                let hurt: Vec<usize> = c.iter().copied().filter(|&i| self.mons[i].hp < self.mons[i].maxhp).collect();
                if !hurt.is_empty() { hurt } else { c }
            } else {
                c
            }
        };
        if c.is_empty() {
            None
        } else {
            Some(c[self.rng.below(c.len())])
        }
    }

    // ------------------------------------------------------------- AI
    fn move_power_and_target(&self, a: usize, mv: &Move) -> (i64, i64, Tgt, bool) {
        let (mut power, mut trig, mut target) = (mv.power, mv.trig, mv.target);
        let side = self.mons[a].side;
        // FERAL: +1 trigger at 60% HP or less
        if mv.feral && self.mons[a].hp * 10 <= self.mons[a].maxhp * 6 {
            trig += 1;
        }
        if let Some(c) = mv.consume {
            if self.tokens[side][c.tok] > 0 && c.tok2.map_or(true, |t| self.tokens[side][t] > 0) {
                power += c.power;
                trig += c.trig;
                if c.double {
                    power *= 2;
                }
                if let Some(t) = c.target {
                    target = t;
                }
                return (power, trig, target, true);
            }
        }
        (power, trig, target, false)
    }

    /// HEXPROOF, or a RIBBON the AI has seen
    fn debuff_immune(&self, t: usize) -> bool {
        let tm = &self.mons[t];
        tm.buffs[HEXPROOF] > 0 || tm.buffs[BURROW] > 0 || (tm.k_item && tm.xi == it::RIBBON)
    }

    fn effect_value(&self, a: usize, t: usize, effects: &[Eff], enemy: bool, k: f64, hitch: f64, skip_self: bool) -> f64 {
        let mut v = 0.0;
        let am = &self.mons[a];
        let tm = &self.mons[t];
        for e in effects {
            let q = e.ch() as f64 / 100.0 * hitch;
            let ch = if k == 1.0 { q } else if q >= 1.0 { 1.0 } else { 1.0 - (1.0 - q).powf(k) };
            let exp_n = q * k;
            match *e {
                Eff::Debuff { d, dur, .. } if enemy && is_dot(d) && !self.debuff_immune(t) => {
                    let mut ticks = 1;
                    for &f in &self.sides[am.side] {
                        if self.mons[f].alive {
                            ticks += self.mons[f].dot_n(d);
                        }
                    }
                    let left = 100.0 * (tm.hp + tm.shield) as f64 / tm.maxhp as f64;
                    let dmg = left.min(10.0 * ticks as f64 * dur.min(3) as f64);
                    v += (ch + 0.15 * (0.0f64).max(exp_n - ch)) * dmg * 0.8 * if tm.debuffs[d] > 0 { 0.7 } else { 1.0 };
                }
                Eff::Debuff { d, dur, .. } if enemy => {
                    if !self.debuff_immune(t) && tm.debuffs[d] <= 0 {
                        let mut w = debuff_value(d);
                        if d == ATKBRK || d == MAGBRK {
                            w = 1.0 + (w - 1.0) * self.may_attack(t, d == ATKBRK);
                        } else if d == DEFBRK || d == RESBRK {
                            let want_phys = d == DEFBRK;
                            let any = self.sides[am.side].iter().any(|&m2| {
                                self.mons[m2].alive && self.mons[m2].spec.moves.iter().any(|mm| mm.damaging && mm.phys == want_phys)
                            });
                            if !any {
                                w = 1.0;
                            }
                        } else if d == SLOW {
                            w = self.speed_value(a, t, SLOW);
                        } else if d == NOHEAL {
                            let known_heal = tm.k_moves.iter().any(|&i| tm.spec.moves[i].cat == 1);
                            w = if known_heal { w } else if tm.spec.prior.heal { w * self.unknown_frac(t) } else { 0.0 };
                        }
                        v += (ch + 0.15 * (0.0f64).max(exp_n - ch)) * w * dur.min(3) as f64 * 0.5;
                    }
                }
                Eff::Buff { b, dur, .. } if !enemy => {
                    if tm.buffs[b] <= 0 {
                        let mut w = self.buff_w(t, b, Some(a));
                        if b == ATKUP && !tm.spec.moves.iter().any(|m| m.phys && m.damaging) {
                            w = 1.0;
                        }
                        if b == MAGUP && !tm.spec.moves.iter().any(|m| !m.phys && m.damaging) {
                            w = 1.0;
                        }
                        v += ch * w * dur.min(3) as f64 * 0.6;
                    }
                }
                Eff::SelfBuff { b, dur, .. } => {
                    if !skip_self && am.buffs[b] <= 0 {
                        v += ch * self.buff_w(a, b, Some(a)) * dur.min(3) as f64 * 0.6;
                    }
                }
                Eff::Token { n, .. } => {
                    if !skip_self {
                        v += 3.0 * (exp_n * n as f64).min(0.max(TOKEN_CAP - self.total_tokens(am.side)) as f64);
                    }
                }
                Eff::RmBuff { n, .. } if enemy => {
                    let nb = tm.buffs.iter().filter(|&&x| x > 0).count() as f64;
                    if nb > 0.0 {
                        // each buff is worth what it is worth to them for the turns it has left; random ones go when not all
                        let tot: f64 = (0..N_BUFFS).filter(|&b| tm.buffs[b] > 0).map(|b| self.held_buff_w(t, b)).sum();
                        v += if n < 0 || n as f64 >= nb { ch * tot } else { tot / nb * pymin(nb, exp_n * n as f64) };
                    }
                }
                Eff::RmDebuff { n, .. } if !enemy => {
                    let nd = tm.debuffs.iter().filter(|&&x| x > 0).count() as i64;
                    if nd > 0 {
                        let tot = self.held_debuffs_w(t);
                        v += ch * if n < 0 || n >= nd { tot } else { tot / nd as f64 * n as f64 };
                    }
                }
                Eff::RmTok { n, .. } if enemy => {
                    v += ch * 3.0 * self.total_tokens(tm.side).min(if n < 0 { 50 } else { n }) as f64;
                }
                Eff::Meter { n, .. } => {
                    v += if (n > 0) != enemy { 6.0 * ch } else { 0.0 };
                }
                Eff::Cd { n, .. } => {
                    if (n < 0) != enemy {
                        v += 3.0 * ch * tm.cds.iter().filter(|&&x| x > 0).count() as f64;
                    }
                }
                Eff::DblTok { .. } => {
                    if !skip_self {
                        let tt = self.total_tokens(am.side);
                        v += (3 * tt.min(TOKEN_CAP - tt)) as f64;
                    }
                }
                Eff::RndBuff { dur, .. } => {
                    if !skip_self {
                        // one of the 9 buffs at random (not BURROW); HEXPROOF also clears its debuffs (v0.830)
                        let mut w = 0.0;
                        for b in 0..BURROW {
                            if tm.buffs[b] <= 0 {
                                w += self.buff_w(t, b, Some(a)) * dur.min(3) as f64 * 0.6;
                            }
                        }
                        w += self.held_debuffs_w(t);
                        v += ch * w / BURROW as f64;
                    }
                }
                _ => {}
            }
        }
        v
    }

    /// what a buff a mon already has is worth for the turns it has left (scored like gaining it)
    fn held_buff_w(&self, t: usize, b: usize) -> f64 {
        let tm = &self.mons[t];
        let w = match b {
            HEXPROOF => self.hexproof_value(t, false),
            EVADE => 8.0,
            REGEN if tm.hp as f64 >= tm.maxhp as f64 * 0.9 => 3.0,
            ATKUP if !tm.spec.moves.iter().any(|m| m.phys && m.damaging) => 1.0,
            MAGUP if !tm.spec.moves.iter().any(|m| !m.phys && m.damaging) => 1.0,
            _ => buff_value(b),
        };
        w * tm.buffs[b].min(3) as f64 * 0.6
    }

    /// what clearing all of a mon's debuffs is worth: the damage POISON / BURN would still do, the rest scored
    /// like putting them on (a BREAK only counts when it matters, NOHEAL only on a healer)
    fn held_debuffs_w(&self, t: usize) -> f64 {
        let tm = &self.mons[t];
        let mut v = 0.0;
        for d in 0..N_DEBUFFS {
            let left = tm.debuffs[d];
            if left <= 0 {
                continue;
            }
            if is_dot(d) {
                let mut ticks = 1;
                for &f in &self.sides[1 - tm.side] {
                    if self.mons[f].alive {
                        ticks += self.mons[f].dot_n_known(d);
                    }
                }
                let hp = 100.0 * (tm.hp + tm.shield) as f64 / tm.maxhp as f64;
                v += hp.min(10.0 * ticks as f64 * left.min(3) as f64) * 0.8;
                continue;
            }
            let w = match d {
                ATKBRK if !tm.spec.moves.iter().any(|m| m.phys && m.damaging) => 1.0,
                MAGBRK if !tm.spec.moves.iter().any(|m| !m.phys && m.damaging) => 1.0,
                NOHEAL if !tm.spec.moves.iter().any(|m| m.cat == 1) => 0.0,
                _ => debuff_value(d),
            };
            v += w * left.min(3) as f64 * 0.5;
        }
        v
    }

    fn speed_value(&self, actor: usize, t: usize, b: usize) -> f64 {
        let tm = &self.mons[t];
        let mut v = tm.eff(SPD);
        if b == HASTE {
            if tm.buffs[HASTE] > 0 {
                return 0.0;
            }
            v = if tm.debuffs[SLOW] > 0 { v / BRK_MULT } else { v * UP_MULT };
        } else {
            if tm.debuffs[SLOW] > 0 {
                return 0.0;
            }
            v = if tm.buffs[HASTE] > 0 { v / UP_MULT } else { v * BRK_MULT };
        }
        let n = SPEED_HORIZON;
        // speed (same numbers): the board's meters / speeds are read once for both forecasts
        let (alive, na, met, mut spd) = self.turn_board(actor);
        let mut base = [0usize; SPEED_HORIZON];
        let mut new = [0usize; SPEED_HORIZON];
        forecast(&alive[..na], met, &spd[..na], &mut base);
        if let Some(pos) = alive[..na].iter().position(|&i| i == t) {
            spd[pos] = (1.0f64).max((1.0f64).max(v).powf(0.65));
        }
        forecast(&alive[..na], met, &spd[..na], &mut new);
        let cnt = |o: &[usize]| o.iter().filter(|&&m| m == t).count() as i64;
        let d_turns = (cnt(&new) - cnt(&base)).abs();
        let first = |o: &[usize]| o.iter().position(|&m| m == t).unwrap_or(n) as i64;
        let d_pos = (first(&new) - first(&base)).abs();
        (d_turns as f64 * TURN_WORTH + d_pos as f64 * 4.0) / 3.0
    }

    fn buff_w(&self, t: usize, b: usize, actor: Option<usize>) -> f64 {
        if b == HASTE {
            return self.speed_value(actor.unwrap_or(t), t, HASTE);
        }
        if b == HEXPROOF {
            return self.hexproof_value(t, false);
        }
        if b == EVADE {
            return 8.0;
        }
        let tm = &self.mons[t];
        if b == REGEN && tm.hp as f64 >= tm.maxhp as f64 * 0.9 {
            return 3.0;
        }
        buff_value(b)
    }

    fn hit_effects(&self, a: usize, mv: &Move) -> EffList {
        if mv.effects.len() + mv.hit_extra.len() + 4 > EFF_CAP {
            return EffList::Heap(self.hit_effects_vec(a, mv));
        }
        let mut eff = EffList::Stack([Eff::RmBuff { n: 0, ch: 0 }; EFF_CAP], 0);
        for &e in mv.effects.iter().chain(mv.hit_extra.iter()) {
            eff.push(e);
        }
        match self.mons[a].spec.item {
            it::BALL_OF_FIRE => eff.push(Eff::Debuff { d: BURN, dur: 2, ch: 50 }),
            _ => {}
        }
        match self.mons[a].xi {
            it::FLAMBERGE if mv.target == Tgt::RE => {
                eff.push(Eff::Debuff { d: BURN, dur: 5, ch: 100 });
                eff.push(Eff::Debuff { d: RESBRK, dur: 5, ch: 100 });
            }
            it::ICICLE if mv.target == Tgt::AE => eff.push(Eff::Debuff { d: STUN, dur: 1, ch: 15 }),
            it::BOMB if mv.trig >= 2 => eff.push(Eff::RmBuff { n: 99, ch: 100 }),
            _ => {}
        }
        if self.mons[a].has(p::SCOUNDREL) {
            eff.push(Eff::RmBuff { n: 1, ch: 50 });
        }
        eff
    }

    fn hit_effects_vec(&self, a: usize, mv: &Move) -> Vec<Eff> {
        let mut eff: Vec<Eff> = mv.effects.iter().chain(mv.hit_extra.iter()).copied().collect();
        match self.mons[a].spec.item {
            it::BALL_OF_FIRE => eff.push(Eff::Debuff { d: BURN, dur: 2, ch: 50 }),
            _ => {}
        }
        match self.mons[a].xi {
            it::FLAMBERGE if mv.target == Tgt::RE => {
                eff.push(Eff::Debuff { d: BURN, dur: 5, ch: 100 });
                eff.push(Eff::Debuff { d: RESBRK, dur: 5, ch: 100 });
            }
            it::ICICLE if mv.target == Tgt::AE => eff.push(Eff::Debuff { d: STUN, dur: 1, ch: 15 }),
            it::BOMB if mv.trig >= 2 => eff.push(Eff::RmBuff { n: 99, ch: 100 }),
            _ => {}
        }
        if self.mons[a].has(p::SCOUNDREL) {
            eff.push(Eff::RmBuff { n: 1, ch: 50 });
        }
        eff
    }

    fn retaliation(&self, a: usize, t: usize, k: f64) -> f64 {
        let mut v = 0.0;
        let tm = &self.mons[t];
        let am = &self.mons[a];
        for &q in &tm.k_pass {
            let r = match q {
                p::TOXIC_BODY => Some((POISON, 2.0, 50.0)),
                p::SLUDGE => Some((SLOW, 2.0, 50.0)),
                _ => None,
            };
            if let Some((d, turns, pct)) = r {
                if am.debuffs[d] <= 0 {
                    let mut w = debuff_value(d);
                    if is_dot(d) {
                        let n = self.sides[tm.side].iter().filter(|&&f| self.mons[f].alive).map(|&f| self.mons[f].dot_n_known(d)).sum::<i64>();
                        w *= (1 + n) as f64;
                    }
                    v += (1.0 - (1.0 - pct / 100.0f64).powf(k)) * w * turns * 0.25;
                    continue;
                }
            }
            if r.is_none() && q == p::CURSED {
                v += (1.0 - (0.5f64).powf(k)) * 7.0 * 2.0 * 0.25;
            }
        }
        if tm.k_item && tm.spec.item == it::SPIKY_URCHIN && am.debuffs[POISON] <= 0 {
            let mut w = debuff_value(POISON);
            let n = self.sides[tm.side].iter().filter(|&&f| self.mons[f].alive).map(|&f| self.mons[f].dot_n_known(POISON)).sum::<i64>();
            w *= (1 + n) as f64;
            v += w * 2.0 * 0.25;
        }
        v
    }

    /// predicted next n turns after `actor`'s current one
    /// living mons, their meters (the actor's turn spent) and speeds, in fixed arrays
    fn turn_board(&self, actor: usize) -> ([usize; 16], usize, [f64; 16], [f64; 16]) {
        let mut alive = [0usize; 16];
        let mut met = [0f64; 16];
        let mut spd = [0f64; 16];
        let mut na = 0;
        for (i, x) in self.mons.iter().enumerate() {
            if x.alive {
                alive[na] = i;
                met[na] = if i == actor { (0.0f64).max(x.meter - 100.0) } else { x.meter };
                spd[na] = x.eff_spd();
                na += 1;
            }
        }
        (alive, na, met, spd)
    }

    fn upcoming_turns(&self, actor: usize, n: usize, spd_of: Option<(usize, f64)>) -> Vec<usize> {
        if self.mons.len() <= 16 {
            let (alive, na, met, mut spd) = self.turn_board(actor);
            if let Some((m, s)) = spd_of {
                if let Some(pos) = alive[..na].iter().position(|&i| i == m) {
                    spd[pos] = s;
                }
            }
            let mut out = vec![0usize; n];
            forecast(&alive[..na], met, &spd[..na], &mut out);
            return out;
        }
        let alive: Vec<usize> = (0..self.mons.len()).filter(|&i| self.mons[i].alive).collect();
        let mut met: Vec<f64> = alive.iter().map(|&i| self.mons[i].meter).collect();
        if let Some(pos) = alive.iter().position(|&i| i == actor) {
            met[pos] = (0.0f64).max(met[pos] - 100.0);
        }
        let mut spd: Vec<f64> = alive.iter().map(|&i| self.mons[i].eff_spd()).collect();
        if let Some((m, s)) = spd_of {
            if let Some(pos) = alive.iter().position(|&i| i == m) {
                spd[pos] = s;
            }
        }
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            let mut dt = f64::INFINITY;
            for j in 0..alive.len() {
                let x = (0.0f64).max((100.0 - met[j]) / spd[j]);
                if j == 0 || x < dt {
                    dt = x;
                }
            }
            for j in 0..alive.len() {
                met[j] += spd[j] * dt;
            }
            let mut nb = 0;
            for j in 1..alive.len() {
                if met[j] > met[nb] {
                    nb = j;
                }
            }
            out.push(alive[nb]);
            met[nb] -= 100.0;
        }
        out
    }

    fn threat_w(&self, t: usize) -> f64 {
        if self.dang_on && !self.dang[t].is_nan() {
            return THREAT_LO + THREAT_SPAN * self.dang[t];
        }
        let side = self.mons[t].side;
        let mut top: Option<f64> = None;
        for &m in &self.sides[side] {
            if self.mons[m].alive {
                let x = self.ai_threat(m);
                top = Some(match top { None => x, Some(a) => pymax(a, x) });
            }
        }
        let top = top.unwrap_or(0.0);
        if self.dang_on && !self.dang[t].is_nan() {
            return THREAT_LO + THREAT_SPAN * self.dang[t];
        }
        THREAT_LO + THREAT_SPAN * if top > 0.0 { self.ai_threat(t) / top } else { 0.5 }
    }

    fn target_value(&self, a: usize, t: usize, mv: &Move, power: i64, k: f64, eff: &[Eff], kill_bonus: f64) -> (f64, bool, bool) {
        if self.dang_on && *LOOK_EV {
            return self.target_value_ev(a, t, mv, power, k, eff, kill_bonus);
        }
        let tm = &self.mons[t];
        let blocked = pymin(k, if tm.buffs[EVADE] > 0 { 1.0 } else { 0.0 });
        let k_eff = k - blocked;
        if k_eff <= 0.0 {
            return (2.0, false, false);
        }
        let ph = self.expected_hit(a, t, mv, power);
        let can_damage = ph > 0.0;
        let tot = ph * k_eff;
        let mh = self.ai_maxhp(t);
        let ehp = (tm.hp + tm.shield) as f64 / tm.maxhp as f64 * mh;
        let kill = can_damage && tot >= ehp;
        if kill {
            self.kill_seen.set(true);
            let d = if self.dang[t].is_nan() { 0.5 } else { self.dang[t] };
            let (pd, ph) = self.kill_pri.get();
            self.kill_pri.set((pd.max(d), ph.max(self.hard[t])));
        }
        let tw = self.threat_w(t);
        let hurt = 1.0 - (1.0f64).min(tm.hpf());
        let mut v = 100.0 * pymin(tot, ehp) / mh * (1.0 + FOCUS * hurt) * tw;
        if kill {
            v += kill_bonus * tw;
            if self.dang_on && !self.dang[t].is_nan() {
                v += *LOOK_HARD * self.hard[t] * tw;
            }
            if !self.order.is_empty() {
                let n_turns = 0.max(self.order.iter().filter(|&&m| m == t).count() as i64 - tm.debuffs[STUN]);
                v += DENY * n_turns as f64;
                if self.order[0] == t && tm.debuffs[STUN] <= 0 {
                    v += NEXT;
                }
            }
        }
        if !eff.is_empty() || !tm.k_pass.is_empty() {
            let hc = self.ai_hit_chance(a, t);
            let kk = if !kill { k_eff } else { pymax(1.0, pymin(k_eff, k_eff * ehp / pymax(1.0, tot))) };
            v += self.effect_value(a, t, eff, true, kk, hc, true);
            v -= self.retaliation(a, t, kk * hc);
        }
        if mv.drain_heal > 0.0 || mv.drain_shield > 0.0 || mv.expunge {
            v += self.drain_value(a, t, mv, pymin(tot, ehp), kill);
        }
        (v, kill, can_damage)
    }

    fn score_damage(&self, a: usize, mv: &Move, power: i64, trig: i64, target: Tgt) -> (f64, Option<usize>) {
        let es = 1 - self.mons[a].side;
        let foes = self.living(es);
        if foes.is_empty() {
            return (-1.0, None);
        }
        let eff = self.hit_effects(a, mv);
        let (best, mut bestv, total_hits);
        if target == Tgt::SE {
            let mut b: Option<usize> = None;
            let mut bk: Option<(bool, f64)> = None;
            for t in self.single_targets(es) {
                let (mut v, kill, _) = self.target_value(a, t, mv, power, trig as f64, &eff, 60.0);
                if self.mons[a].xi == it::ANIMA {
                    if let Some(b) = self.behind(t) {
                        v += self.target_value(a, b, mv, power, trig as f64, &eff, 60.0).0;
                    }
                }
                let better = match bk {
                    None => true,
                    Some((bkill, bv)) => (kill && !bkill) || (kill == bkill && v > bv),
                };
                if better {
                    b = Some(t);
                    bk = Some((kill, v));
                }
            }
            if b.is_none() {
                return (-1.0, None);
            }
            best = b;
            bestv = bk.unwrap().1;
            total_hits = trig as f64;
        } else if target == Tgt::RE {
            let mut v = 0.0;
            let n = foes.len() as f64;
            for &t in &foes {
                v += self.target_value(a, t, mv, power, trig as f64 / n, &eff, 40.0).0;
            }
            best = None;
            bestv = v;
            total_hits = trig as f64;
        } else {
            let ts = self.targets_for(a, target, None);
            if ts.is_empty() {
                return (-1.0, None);
            }
            let mut v = 0.0;
            for &t in &ts {
                v += self.target_value(a, t, mv, power, trig as f64, &eff, 60.0).0;
            }
            best = None;
            bestv = v;
            total_hits = (trig * ts.len() as i64) as f64;
        }
        let selfish: Vec<Eff> = eff.iter().copied().filter(|e| matches!(e, Eff::SelfBuff { .. } | Eff::Token { .. } | Eff::DblTok { .. } | Eff::RndBuff { .. })).collect();
        bestv += self.effect_value(a, a, &selfish, true, total_hits, 0.9, false);
        (bestv, best)
    }

    fn support_amount(&self, a: usize, mv: &Move, power: i64) -> i64 {
        let am = &self.mons[a];
        let stab = if am.spec.houses.contains(&mv.house) { 1.25 } else { 1.0 };
        rnd(am.eff(mv.stat) * power as f64 * 0.01 * stab)
    }

    fn exposure(&self, t: usize) -> f64 {
        let tm = &self.mons[t];
        if is_front(tm.slot) {
            return 1.0;
        }
        if self.at_slot(tm.side, lane_partner(tm.slot)).is_some() { 0.35 } else { 1.0 }
    }

    fn score_support(&self, a: usize, mv: &Move, power: i64, trig: i64, target: Tgt) -> (f64, Option<usize>) {
        let amt = self.support_amount(a, mv, power);
        let aside = self.mons[a].side;
        let team = self.living(aside);
        let val = |t: usize, k: i64| -> f64 {
            let tm = &self.mons[t];
            let v;
            if mv.cat == 1 {
                let h = if tm.debuffs[NOHEAL] > 0 { 0 } else { (amt * k).min(tm.maxhp - tm.hp) };
                v = 100.0 * h as f64 / tm.maxhp as f64 * 1.1;
            } else {
                let raw = if tm.has(p::STEEL_SKIN) { (amt * k) as f64 * 1.15 } else { (amt * k) as f64 };
                let g = pymin(raw, (tm.maxhp - tm.shield) as f64);
                let mut vv = 100.0 * g / tm.maxhp as f64 * 0.55 * self.exposure(t);
                if tm.shield as f64 > tm.maxhp as f64 * 0.5 {
                    vv *= 0.3;
                }
                v = vv;
            }
            v + self.effect_value(a, t, &mv.effects, false, 1.0, 1.0, false)
        };
        if target == Tgt::SA {
            let (mut best, mut bestv) = (None, -1.0);
            let am = &self.mons[a];
            let has_swap = mv.effects.iter().any(|e| matches!(e, Eff::Swap { .. }));
            for &t in &team {
                let mut v = val(t, trig);
                let tm = &self.mons[t];
                if t != a && has_swap {
                    if is_front(tm.slot) && is_back(am.slot) && tm.hpf() < 0.45 && 0.45 < am.hpf()
                        && am.spec.bulk >= tm.spec.bulk * 0.8 {
                        v += 15.0;
                    } else if lane_partner(tm.slot) == am.slot || is_front(tm.slot) != is_front(am.slot) {
                        v -= 25.0;
                    }
                    if self.dang_on {
                        v += self.swap_bonus[t];
                    }
                }
                if v > bestv {
                    best = Some(t);
                    bestv = v;
                }
            }
            return (bestv, best);
        }
        if target == Tgt::RA {
            let pool: Vec<usize> = if mv.cat == 1 {
                let hurt: Vec<usize> = team.iter().copied().filter(|&t| self.mons[t].hp < self.mons[t].maxhp).collect();
                if hurt.is_empty() { team.to_vec() } else { hurt }
            } else {
                team.to_vec()
            };
            let mut s = 0.0;
            for &t in &pool {
                s += val(t, 1);
            }
            return (s / pool.len() as f64 * trig as f64, None);
        }
        let ts = self.targets_for(a, target, None);
        if ts.is_empty() {
            return (-1.0, None);
        }
        let mut s = 0.0;
        for &t in &ts {
            s += val(t, trig);
        }
        (s, None)
    }

    /// what EXPLODE costs its user: the whole mon, or (BOMB SCALING) all but 1 HP
    fn faint_cost(&self, m: usize, mv: &Move) -> f64 {
        let h = 100.0 * self.mons[m].hpf();
        if mv.bomb { 0.6 * h } else { h + 40.0 }
    }

    fn choose(&mut self, m: usize, avail: &[usize]) -> (usize, Option<usize>) {
        let mut best = (avail[0], None);
        let mut bestv = -1e9;
        self.order = self.upcoming_turns(m, 5, None);
        let spec = self.mons[m].spec;
        let side = self.mons[m].side;
        let look = *LOOK_AI && LOOK_SIDE.map_or(true, |s| s == side);
        // look-ahead (user, Dec 16): set up a kill for the next ally to act before this mon acts again,
        // if the enemies acting in between (judged only on what they have shown) can't reasonably stop it
        let (mut ally, mut between) = (None, false);
        let mut safe = 1.0;
        // speed (bit-identical): set-up gains only ever apply to "structural" moves (chip set-ups are off),
        // so when this mon has none available, skip the ally / kill / risk work entirely
        let st: Vec<bool> = if look { avail.iter().map(|&i| self.structural(m, &spec.moves[i])).collect() } else { Vec::new() };
        let need = look && (*LOOK_CHIP || st.iter().any(|&x| x));
        if look {
            self.compute_danger(side);
            self.dang_on = true;
            self.fill_swap_bonus(m);
        }
        if need {
            let mut foes_between = Vec::new();
            for &x in &self.order {
                if x == m {
                    break;
                }
                if self.mons[x].side == side {
                    ally = Some(x);
                    break;
                }
                foes_between.push(x);
            }
            if let Some(f) = ally {
                between = !foes_between.is_empty();
                for &e in &foes_between {
                    safe *= 1.0 - self.setup_risk(e, f).min(1.0);
                }
                if safe < 0.05 {
                    ally = None;
                }
            }
        }
        let base_f = ally.map(|f| self.best_next(f).0);
        self.now_kill = None;
        // the damage scores from this pass are reused below (same board, so the same numbers)
        let mut cached: Vec<Option<(f64, Option<usize>)>> = Vec::new();
        if ally.is_some() {
            cached = vec![None; avail.len()];
            for (k, &i) in avail.iter().enumerate() {
                let mv = &spec.moves[i];
                if mv.cat != 0 {
                    continue;
                }
                let mv = self.eff_move(m, mv);
                let (pw, tr, tg, _) = self.move_power_and_target(m, mv);
                self.kill_seen.set(false);
                self.kill_pri.set((-1.0, -1.0));
                let r = self.score_damage(m, mv, pw, tr, tg);
                cached[k] = Some(r);
                if r.0 > -1.0 && self.kill_seen.get() {
                    let (d, h) = self.kill_pri.get();
                    self.now_kill = Some(match self.now_kill { None => (d, h), Some((a, b)) => (a.max(d), b.max(h)) });
                }
            }
        }
        let lw = *LOOK_W * safe;
        for (k, &i) in avail.iter().enumerate() {
            let mv = &spec.moves[i];
            let mv = self.eff_move(m, mv);
            let (power, trig, target, _) = self.move_power_and_target(m, mv);
            let (mut v, mut tgt);
            if mv.cat == 0 {
                let r = match cached.get(k) { Some(Some(r)) => *r, _ => self.score_damage(m, mv, power, trig, target) };
                v = r.0;
                tgt = r.1;
                if let (Some(f), Some(b0)) = (ally, base_f) {
                    if target == Tgt::SE && r.1.is_some() && st[k] {
                        // try every target: the best set-up may not be the best hit
                        let selfish = r.0 - self.se_value(m, mv, power, trig, r.1.unwrap()).0;
                        // kill-first stays: a target this move kills beats any set-up
                        let mut bk: Option<(bool, f64)> = None;
                        let mut bv = -1e9;
                        for t in self.single_targets(1 - side) {
                            let (sv, kill) = self.se_value(m, mv, power, trig, t);
                            let tv = sv + selfish + if kill { 0.0 } else { lw * (self.look_gain(m, i, Some(t), f, b0) - b0) };
                            let better = match bk {
                                None => true,
                                Some((bkill, bvv)) => (kill && !bkill) || (kill == bkill && tv > bvv),
                            };
                            if better {
                                bk = Some((kill, tv));
                                bv = tv;
                                tgt = Some(t);
                            }
                        }
                        v = bv;
                    } else if v > -1.0 && (*LOOK_CHIP || st[k]) {
                        v += lw * (self.look_gain(m, i, tgt, f, b0) - b0);
                    }
                }
                if mv.faint {
                    let alive_f = self.living(1 - self.mons[m].side).len();
                    v -= self.faint_cost(m, mv);
                    if alive_f == 0 {
                        v = -1.0;
                    }
                }
            } else {
                let r = self.score_support(m, mv, power, trig, target);
                v = r.0;
                tgt = r.1;
                if let (Some(f), Some(b0)) = (ally, base_f) {
                    if v > -1.0 && st[k] {
                        v += lw * (self.look_gain(m, i, tgt, f, b0) - b0);
                    }
                }
            }
            if mv.is_song && self.mons[m].has(p::SONGBIRD) {
                v += 9.0;
            }
            v += mv.cd as f64 * 1.5;
            v += self.rng.random() * 0.5;
            if *LOOK_DEBUG {
                eprintln!("    {} -> {:?} score {:.1} (ally {:?} base {:?}, between {})", mv.name, tgt.map(|t| self.mons[t].spec.key.clone()), v,
                    ally.map(|f| self.mons[f].spec.key.clone()), base_f, between);
            }
            if v > bestv {
                bestv = v;
                best = (i, tgt);
            }
        }
        if ally.is_some() {
            self.look_used += 1;
        }
        self.dang_on = false;
        best
    }

    /// test hook: the AI's choice for mon m on the board as it is (move index, target)
    pub fn decide(&mut self, m: usize) -> (usize, Option<usize>) {
        let avail = self.available(m);
        self.choose(m, &avail)
    }

    // ------------------------------------------------------------- look-ahead AI
    /// per hit on t: (damage at the average roll without a crit, crit chance, hit chance, per-hit cap)
    fn hit_parts(&self, a: usize, t: usize, mv: &Move, power: i64) -> (f64, f64, f64, f64) {
        let (am, tm) = (&self.mons[a], &self.mons[t]);
        if tm.buffs[INVINCIBLE] > 0 {
            return (0.0, 0.0, 0.0, f64::INFINITY);
        }
        let off = am.eff(mv.stat);
        let de = self.ai_eff(t, if mv.phys { DEF } else { RES });
        let mut dmg = (off * self.hit_power(t, mv, power) as f64 * 0.015 + 2.0) * (80.0 / (80.0 + de)) * mv.mul;
        dmg *= self.g.house_mult(mv.house, &tm.spec.houses);
        if am.spec.houses.contains(&mv.house) {
            dmg *= 1.25;
        }
        let mut bonus = mv.dmg_pct;
        if am.has(p::BERSERKER) {
            dmg *= 1.0 + (am.maxhp - am.hp) as f64 / am.maxhp as f64;
        }
        if am.spec.item == it::WAR_PAINT && am.hp * 2 <= am.maxhp {
            bonus += 30.0;
        }
        dmg *= 1.0 + bonus / 100.0;
        dmg *= 1.0 - (100.0f64).min(self.ai_reduction(t)) / 100.0;
        dmg *= self.spread_mult(a, t, mv);
        dmg *= (1.0f64).min((0.1f64).max(1.0 - self.tokens[tm.side][SHELL] as f64 * 0.02));
        let cap = if tm.k_item && tm.xi == it::HEROIC_SASH && is_front(tm.slot) { self.ai_maxhp(t) * 0.4 } else { f64::INFINITY }.min(DMG_CAP as f64);
        let crit = if tm.known(p::SLIMEY_STUFF) && tm.has_any_buff() { 0.0 } else { self.crit_chance(a, mv) as f64 };
        (dmg, crit / 100.0, self.ai_hit_chance(a, t), cap)
    }

    /// expected damage of a move on t: (chance the hits add up to a kill, expected damage dealt capped
    /// at what t has left, t's effective HP, t's max HP as the AI sees it)
    fn exp_dmg(&self, a: usize, t: usize, mv: &Move, power: i64, k: f64, eff: &[Eff]) -> (f64, f64, f64, f64) {
        let r = self.exp_dmg3(a, t, mv, power, k, eff);
        (r.0, r.1, r.2, r.3)
    }

    /// exp_dmg plus the plain average total damage (not capped at the HP left)
    fn exp_dmg3(&self, a: usize, t: usize, mv: &Move, power: i64, k: f64, eff: &[Eff]) -> (f64, f64, f64, f64, f64) {
        let tm = &self.mons[t];
        let mh = self.ai_maxhp(t);
        let ehp = (tm.hp + tm.shield) as f64 / tm.maxhp as f64 * mh;
        let (mut d0, c, h, cap) = self.hit_parts(a, t, mv, power);
        if d0 <= 0.0 && h <= 0.0 {
            return (0.0, 0.0, ehp, mh, 0.0);
        }
        // triggers that can reach t, and the chance each one lands on it
        let (n, q) = if mv.target == Tgt::RE {
            let nf = self.living(tm.side).len().max(1) as f64;
            ((k * nf).round().max(0.0) as usize, h / nf)
        } else {
            (k.round().max(0.0) as usize, h)
        };
        // a DEF / RES BREAK landing mid-move makes the later hits of a multi-hit move stronger
        if n >= 2 && !self.debuff_immune(t) {
            let d = if mv.phys { DEFBRK } else { RESBRK };
            if tm.debuffs[d] <= 0 {
                let mut pb: f64 = 0.0;
                for e in eff {
                    if let Eff::Debuff { d: dd, ch, .. } = *e {
                        if dd == d { pb = pb.max(ch as f64 / 100.0); }
                    }
                }
                if pb > 0.0 {
                    let de = self.ai_eff(t, if mv.phys { DEF } else { RES });
                    let f = (80.0 + de) / (80.0 + BRK_MULT * de);
                    let avg: f64 = (1..=n).map(|j| 1.0 - (1.0 - pb).powi(j as i32 - 1)).sum::<f64>() / n as f64;
                    d0 *= 1.0 + (f - 1.0) * avg;
                }
            }
        }
        let (pk, em, mean) = dmg_ev(d0, c, q, n.min(10), ehp, cap);
        (pk, em, ehp, mh, mean)
    }

    /// target_value, scored as an expected result: damage = average damage (roll, crits, misses) capped
    /// at the HP left; the kill rewards are paid in proportion to the chance of the kill
    fn target_value_ev(&self, a: usize, t: usize, mv: &Move, power: i64, k: f64, eff: &[Eff], kill_bonus: f64) -> (f64, bool, bool) {
        let tm = &self.mons[t];
        let blocked = pymin(k, if tm.buffs[EVADE] > 0 { 1.0 } else { 0.0 });
        let k_eff = k - blocked;
        if k_eff <= 0.0 {
            return (2.0, false, false);
        }
        let (pk, em, ehp, mh, mean) = self.exp_dmg3(a, t, mv, power, k_eff, eff);
        let can_damage = em > 0.0;
        let kill = can_damage && pk >= 0.5;
        if kill {
            self.kill_seen.set(true);
            let d = if self.dang[t].is_nan() { 0.5 } else { self.dang[t] };
            let (pd, ph) = self.kill_pri.get();
            self.kill_pri.set((pd.max(d), ph.max(self.hard[t])));
        }
        let tw = self.threat_w(t);
        let hurt = 1.0 - (1.0f64).min(tm.hpf());
        let mut v = 100.0 * em / mh * (1.0 + FOCUS * hurt) * tw;
        if pk > 0.0 {
            let mut kv = kill_bonus * tw;
            if !self.dang[t].is_nan() {
                kv += *LOOK_HARD * self.hard[t] * tw;
            }
            if !self.order.is_empty() {
                let n_turns = 0.max(self.order.iter().filter(|&&m| m == t).count() as i64 - tm.debuffs[STUN]);
                kv += DENY * n_turns as f64;
                if self.order[0] == t && tm.debuffs[STUN] <= 0 {
                    kv += NEXT;
                }
            }
            v += pk * kv;
        }
        if !eff.is_empty() || !tm.k_pass.is_empty() {
            let hc = self.ai_hit_chance(a, t);
            // hits that still land on a living target: all of them, less the share a kill cuts short
            let tot = mean;
            let k_kill = pymax(1.0, pymin(k_eff, k_eff * ehp / pymax(1.0, tot)));
            let kk = (1.0 - pk) * k_eff + pk * k_kill;
            v += self.effect_value(a, t, eff, true, kk, hc, true);
            v -= self.retaliation(a, t, kk * hc);
        }
        if mv.drain_heal > 0.0 || mv.drain_shield > 0.0 || mv.expunge {
            v += self.drain_value(a, t, mv, em, kill);
        }
        (v, kill, can_damage)
    }

    /// value of a single-enemy damage move on target t (the per-target part of score_damage)
    fn se_value(&self, a: usize, mv: &Move, power: i64, trig: i64, t: usize) -> (f64, bool) {
        let eff = self.hit_effects(a, mv);
        let (mut v, kill, _) = self.target_value(a, t, mv, power, trig as f64, &eff, 60.0);
        if self.mons[a].xi == it::ANIMA {
            if let Some(b) = self.behind(t) {
                v += self.target_value(a, b, mv, power, trig as f64, &eff, 60.0).0;
            }
        }
        (v, kill)
    }

    /// does the move change the board in a way the next ally cares about (positions, DEF/RES, buffs)?
    fn structural(&self, a: usize, mv: &Move) -> bool {
        if *LOOK_STRUCT == 1 {
            return mv.slugger || self.hit_effects(a, mv).iter().any(|e| e.ch() >= 50 && matches!(*e, Eff::Shuffle { .. } | Eff::Swap { .. }));
        }
        let th = if *LOOK_EV && *LOOK_EVW { 1 } else { 50 };
        mv.slugger || self.hit_effects(a, mv).iter().any(|e| e.ch() >= th && matches!(*e,
            Eff::Shuffle { .. } | Eff::Swap { .. } | Eff::RmBuff { .. } | Eff::Buff { .. }
            | Eff::Debuff { d: DEFBRK, .. } | Eff::Debuff { d: RESBRK, .. }))
    }

    /// expected damage of enemy e's move on our mon u, counting only what e has shown:
    /// its estimated stats, known passives and a revealed held item
    fn enemy_hit(&self, e: usize, u: usize, mv: &Move, power: i64) -> f64 {
        let (em, um) = (&self.mons[e], &self.mons[u]);
        if um.buffs[INVINCIBLE] > 0 {
            return 0.0;
        }
        let mut off = em.spec.est[mv.stat] as f64;
        if let Some(b) = stat_buff(mv.stat) {
            if em.buffs[b] > 0 { off *= UP_MULT; }
        }
        if let Some(d) = stat_debuff(mv.stat) {
            if em.debuffs[d] > 0 { off *= BRK_MULT; }
        }
        let de = um.eff(if mv.phys { DEF } else { RES });
        let mut dmg = (off * self.hit_power(u, mv, power) as f64 * 0.015 + 2.0) * (80.0 / (80.0 + de)) * mv.mul;
        dmg *= self.g.house_mult(mv.house, &um.spec.houses);
        if em.spec.houses.contains(&mv.house) {
            dmg *= 1.25;
        }
        let mut bonus = mv.dmg_pct;
        if em.known(p::BERSERKER) {
            dmg *= 1.0 + (em.maxhp - em.hp) as f64 / em.maxhp as f64;
        }
        if em.k_item && em.spec.item == it::WAR_PAINT && em.hp * 2 <= em.maxhp {
            bonus += 30.0;
        }
        dmg *= 1.0 + bonus / 100.0;
        dmg *= 1.0 - (100.0f64).min(self.reduction(u)) / 100.0;
        dmg *= self.spread_mult(e, u, mv);
        dmg *= (1.0f64).min((0.1f64).max(1.0 - self.tokens[um.side][SHELL] as f64 * 0.02));
        let mut c = CRIT_BASE + mv.crit_bonus + 5 * self.tokens[em.side][SUNLIGHT];
        if em.known(p::WARP_SPEED) && em.buffs[HASTE] > 0 { c += 30; }
        if em.k_item && em.xi == it::CLAYMORE { c += 50; }
        if em.k_item && em.spec.item == it::DRAGON_SCALE && is_front(em.slot) { c += 20; }
        if self.crit_proof(u) { c = 0; }
        let d = (dmg * (1.0 + (CRIT_MULT - 1.0) * c.clamp(0, 100) as f64 / 100.0)).min(DMG_CAP as f64);
        (1.0f64).max(d) * self.ai_hit_chance(e, u)
    }

    /// damage of one of e's not-yet-seen moves on u: a typical move of its species (median power x hits)
    fn enemy_unknown_hit(&self, e: usize, u: usize) -> f64 {
        let em = &self.mons[e];
        let st = em.spec.est[ATK].max(em.spec.est[MAG]) as f64;
        if st <= 0.0 || em.spec.prior.threat <= 0.0 {
            return 0.0;
        }
        let pw = em.spec.prior.threat / st;
        let um = &self.mons[u];
        let de = 0.5 * (um.eff(DEF) + um.eff(RES));
        (st * pw * 0.015 + 2.0) * (80.0 / (80.0 + de)) * self.ai_hit_chance(e, u)
    }

    /// enemy e's best one-action damage on our side (aggregated over the mons a move hits)
    /// and the most it can do to mon `only` (if given), from shown moves plus a share for unseen ones
    fn enemy_reach(&self, e: usize, side: usize, only: Option<usize>) -> f64 {
        let ours = self.living(side);
        let reach = self.single_targets(side);
        self.enemy_reach_in(e, side, only, &ours, &reach)
    }

    fn enemy_reach_in(&self, e: usize, side: usize, only: Option<usize>, ours: &[usize], reach: &[usize]) -> f64 {
        let em = &self.mons[e];
        let hpof = |u: usize| (self.mons[u].hp + self.mons[u].shield) as f64;
        let mut best: f64 = 0.0;
        for &i in &em.k_moves {
            let mv = &em.spec.moves[i];
            if mv.cat != 0 || !mv.damaging {
                continue;
            }
            let mv = self.eff_move(e, mv);
            let (pw, tr, tg, _) = self.move_power_and_target(e, mv);
            let hits: Vec<(usize, f64)> = match tg {
                Tgt::SE => reach.iter().map(|&u| (u, tr as f64)).collect(),
                Tgt::RE => ours.iter().map(|&u| (u, tr as f64 / ours.len() as f64)).collect(),
                _ => self.targets_for(e, tg, None).into_iter().map(|u| (u, tr as f64)).collect(),
            };
            let d = match (tg, only) {
                (_, Some(o)) => hits.iter().filter(|h| h.0 == o).map(|&(u, k)| (self.enemy_hit(e, u, mv, pw) * k).min(hpof(u))).sum(),
                (Tgt::SE, None) => hits.iter().map(|&(u, k)| (self.enemy_hit(e, u, mv, pw) * k).min(hpof(u))).fold(0.0, f64::max),
                _ => hits.iter().map(|&(u, k)| (self.enemy_hit(e, u, mv, pw) * k).min(hpof(u))).sum(),
            };
            best = best.max(d);
        }
        let uf = self.unknown_frac(e);
        if uf > 0.0 {
            let d = match only {
                Some(o) => if reach.contains(&o) { self.enemy_unknown_hit(e, o).min(hpof(o)) } else { 0.0 },
                None => reach.iter().map(|&u| self.enemy_unknown_hit(e, u).min(hpof(u))).fold(0.0, f64::max),
            };
            best = best.max(d * uf);
        }
        best
    }

    /// chance that enemy e, acting before our ally f, spoils the set-up: it can knock f out,
    /// or has shown a stun / silence / swap / heal / shield it could use first
    fn setup_risk(&self, e: usize, f: usize) -> f64 {
        let em = &self.mons[e];
        let fm = &self.mons[f];
        let fhp = (fm.hp + fm.shield) as f64;
        let mut r: f64 = 0.0;
        // knock out the ally who is meant to take the kill (a major sacrifice)
        let d = self.enemy_reach(e, fm.side, Some(f));
        if d >= fhp {
            r = r.max(0.9);
        } else if d >= 0.7 * fhp {
            r = r.max(0.3);
        }
        for &i in &em.k_moves {
            let mv = &em.spec.moves[i];
            for ef in mv.effects.iter().chain(mv.hit_extra.iter()) {
                let ch = ef.ch() as f64 / 100.0;
                match *ef {
                    Eff::Debuff { d, .. } if d == STUN || d == SILENCE => r = r.max(0.8 * ch),
                    Eff::Swap { .. } | Eff::Shuffle { .. } => r = r.max(0.4 * ch),
                    _ => {}
                }
            }
            // a shown heal / shield could lift the target out of kill range
            if mv.cat != 0 && mv.power > 0 {
                r = r.max(0.35);
            }
        }
        r
    }

    /// chance our mon x is knocked out by the enemies acting before `m` acts again (shown info only)
    fn ko_risk(&self, x: usize, m: usize) -> f64 {
        let xm = &self.mons[x];
        if !xm.alive || xm.buffs[INVINCIBLE] > 0 || xm.buffs[BURROW] > 0 {
            return 0.0;
        }
        let hp = (xm.hp + xm.shield) as f64;
        let mut live = 1.0;
        for &e in &self.order {
            if e == m {
                break;
            }
            if self.mons[e].side == xm.side || !self.mons[e].alive {
                continue;
            }
            let d = self.enemy_reach(e, xm.side, Some(x));
            let r = if d >= hp { 0.9 } else if d >= 0.7 * hp { 0.3 } else { 0.0 };
            live *= 1.0 - r;
        }
        1.0 - live
    }

    /// how good each of our mons is in THIS matchup (user, Dec 16): how much of the enemy team's HP it
    /// takes per action, and how long the enemy team (on what it has shown) needs to knock it out.
    /// 40..80 per mon, indexed by mon id
    fn matchup_worth(&self, side: usize) -> Vec<f64> {
        let mut w = vec![0.0; self.mons.len()];
        let ours = self.living(side);
        let foes = self.living(1 - side);
        if ours.is_empty() || foes.is_empty() {
            return w;
        }
        let foe_hp: f64 = foes.iter().map(|&e| {
            let tm = &self.mons[e];
            (tm.hp + tm.shield) as f64 / tm.maxhp as f64 * self.ai_maxhp(e)
        }).sum::<f64>().max(1.0);
        let mut offs = Vec::new();
        let mut turns = Vec::new();
        for &u in &ours {
            let mut off: f64 = 0.0;
            for mv in self.mons[u].spec.moves.iter() {
                if mv.cat != 0 || !mv.damaging {
                    continue;
                }
                let mv = self.eff_move(u, mv);
                let (pw, tr, tg, _) = self.move_power_and_target(u, mv);
                let d = match tg {
                    Tgt::SE => self.single_targets(1 - side).into_iter().map(|e| self.expected_hit(u, e, mv, pw) * tr as f64).fold(0.0, f64::max),
                    Tgt::RE => foes.iter().map(|&e| self.expected_hit(u, e, mv, pw) * tr as f64 / foes.len() as f64).sum(),
                    _ => self.targets_for(u, tg, None).into_iter().map(|e| self.expected_hit(u, e, mv, pw) * tr as f64).sum(),
                };
                off = off.max(d);
            }
            offs.push(off / foe_hp);
            let um = &self.mons[u];
            let hp = (um.hp + um.shield) as f64;
            let best = foes.iter().map(|&e| self.enemy_reach(e, side, Some(u))).fold(0.0, f64::max);
            turns.push(if best <= 0.0 { HARD_CAP } else { (hp / best).min(HARD_CAP) });
        }
        let mo = offs.iter().cloned().fold(0.0, f64::max);
        let mt = turns.iter().cloned().fold(0.0, f64::max);
        for (j, &u) in ours.iter().enumerate() {
            let on = if mo > 0.0 { offs[j] / mo } else { 0.5 };
            let tn = if mt > 0.0 { turns[j] / mt } else { 0.5 };
            w[u] = 40.0 + 40.0 * (0.5 * on + 0.5 * tn);
        }
        w
    }

    /// expected share of its current HP our mon x loses to the enemies acting before `m` acts again
    fn dmg_share(&self, x: usize, m: usize) -> f64 {
        let xm = &self.mons[x];
        if !xm.alive || xm.buffs[INVINCIBLE] > 0 || xm.buffs[BURROW] > 0 {
            return 0.0;
        }
        let hp = ((xm.hp + xm.shield) as f64).max(1.0);
        let mut d = 0.0;
        for &e in &self.order {
            if e == m {
                break;
            }
            if self.mons[e].side == xm.side || !self.mons[e].alive {
                continue;
            }
            d += self.enemy_reach(e, xm.side, Some(x));
        }
        (d / hp).min(1.0)
    }

    /// for each teammate t: what swapping places with it (m's swap move) is worth in mons saved:
    /// t's knock-out risk drops, m's own risk in t's old spot counts against it
    fn fill_swap_bonus(&mut self, m: usize) {
        for x in self.swap_bonus.iter_mut() {
            *x = 0.0;
        }
        let spec = self.mons[m].spec;
        if *LOOK_SWAP <= 0.0 || !spec.moves.iter().any(|mv| mv.effects.iter().any(|e| matches!(e, Eff::Swap { .. }))) {
            return;
        }
        let side = self.mons[m].side;
        let team = self.living(side);
        let wv = self.matchup_worth(side);
        let worth = |_me: &Self, u: usize| wv[u];
        let (ra0, wa) = (self.ko_risk(m, m), worth(self, m));
        let dw = *LOOK_SWAP_DMG;
        let da0 = if dw > 0.0 { self.dmg_share(m, m) } else { 0.0 };
        for &t in &team {
            if t == m {
                continue;
            }
            let rt0 = self.ko_risk(t, m);
            let dt0 = if dw > 0.0 { self.dmg_share(t, m) } else { 0.0 };
            let (sa, st) = (self.mons[m].slot, self.mons[t].slot);
            self.mons[m].slot = st;
            self.mons[t].slot = sa;
            let (rt1, ra1) = (self.ko_risk(t, m), self.ko_risk(m, m));
            let (dt1, da1) = if dw > 0.0 { (self.dmg_share(t, m), self.dmg_share(m, m)) } else { (0.0, 0.0) };
            self.mons[m].slot = sa;
            self.mons[t].slot = st;
            let wt = worth(self, t);
            self.swap_bonus[t] = *LOOK_SWAP * ((rt0 - rt1) * wt - (ra1 - ra0) * wa + dw * ((dt0 - dt1) * wt - (da1 - da0) * wa));
        }
    }

    /// per enemy of `side`: how dangerous it is (can it wipe us) and how hard it is for us to remove
    fn compute_danger(&mut self, side: usize) {
        for x in self.dang.iter_mut() {
            *x = f64::NAN;
        }
        let ours = self.living(side);
        let foes = self.living(1 - side);
        if ours.is_empty() || foes.is_empty() {
            return;
        }
        let our_hp: f64 = ours.iter().map(|&u| (self.mons[u].hp + self.mons[u].shield) as f64).sum::<f64>().max(1.0);
        let reach = self.single_targets(1 - side);
        let our_reach = self.single_targets(side);
        // speed (same numbers): each of our damage moves' power / hits / targets, worked out once
        let mut umv: Vec<(usize, &Move, i64, i64, Tgt, Few)> = Vec::new();
        for &u in &ours {
            for mv in self.mons[u].spec.moves.iter() {
                if mv.cat != 0 || !mv.damaging {
                    continue;
                }
                let mv = self.eff_move(u, mv);
                let (pw, tr, tg, _) = self.move_power_and_target(u, mv);
                let ft = if matches!(tg, Tgt::FE | Tgt::BE) { self.targets_for(u, tg, None) } else { Few::new() };
                umv.push((u, mv, pw, tr, tg, ft));
            }
        }
        let mut offs = Vec::with_capacity(foes.len());
        let mut turns = Vec::with_capacity(foes.len());
        for &e in &foes {
            // offense: the most of our team's HP this mon can take in one action, judged on what it has shown
            let off = self.enemy_reach_in(e, side, None, &ours, &our_reach);
            offs.push(off / our_hp);
            // defense: how many of our actions it takes to remove it, with the targets we can reach now
            let mut bestd: f64 = 0.0;
            for (u, mv, pw, tr, tg, ft) in &umv {
                let (u, pw, tr, tg) = (*u, *pw, *tr, *tg);
                let k = match tg {
                    Tgt::SE => if reach.contains(&e) { tr as f64 } else { 0.0 },
                    Tgt::RE => tr as f64 / foes.len() as f64,
                    Tgt::AE => tr as f64,
                    Tgt::FE | Tgt::BE => if ft.contains(&e) { tr as f64 } else { 0.0 },
                    _ => 0.0,
                };
                if k > 0.0 {
                    bestd = bestd.max(self.expected_hit(u, e, mv, pw) * k);
                }
            }
            let tm = &self.mons[e];
            let ehp = (tm.hp + tm.shield) as f64 / tm.maxhp as f64 * self.ai_maxhp(e);
            turns.push(if bestd <= 0.0 { HARD_CAP } else { (ehp / bestd).min(HARD_CAP) });
        }
        let mo = offs.iter().cloned().fold(0.0, f64::max);
        let mt = turns.iter().cloned().fold(0.0, f64::max);
        let wo = *LOOK_OFF;
        for (j, &e) in foes.iter().enumerate() {
            let on = if mo > 0.0 { offs[j] / mo } else { 0.5 };
            let tn = if mt > 0.0 { turns[j] / mt } else { 0.5 };
            self.dang[e] = wo * on + (1.0 - wo) * tn;
            self.hard[e] = ((turns[j] - 1.0) / 3.0).clamp(0.0, 1.0);
        }
    }

    /// the best score ally f could get on its next turn from the board as it is now (no randomness)
    fn best_next(&mut self, f: usize) -> (f64, Option<(f64, f64)>) {
        if !self.mons[f].alive || !self.any_living(1 - self.mons[f].side) {
            return (0.0, None);
        }
        let saved = std::mem::take(&mut self.order);
        self.order = self.upcoming_turns(f, 5, None);
        let spec = self.mons[f].spec;
        let mut best: f64 = 0.0;
        let mut bk = None;
        for i in self.available(f) {
            let mv = &spec.moves[i];
            let mv = self.eff_move(f, mv);
            let (pw, tr, tg, _) = self.move_power_and_target(f, mv);
            self.kill_seen.set(false);
            self.kill_pri.set((-1.0, -1.0));
            let mut v = if mv.cat == 0 {
                let mut v = self.score_damage(f, mv, pw, tr, tg).0;
                if mv.faint {
                    v -= self.faint_cost(f, mv);
                }
                v
            } else {
                self.score_support(f, mv, pw, tr, tg).0
            };
            if mv.is_song && self.mons[f].has(p::SONGBIRD) {
                v += 9.0;
            }
            if v > best {
                best = v;
                bk = if mv.cat == 0 && self.kill_seen.get() { Some(self.kill_pri.get()) } else { None };
            }
        }
        self.order = saved;
        (best, bk)
    }

    /// apply the expected result of move i (by mon a, on target tgt) to the board, score ally f's best
    /// next turn, then put the board back exactly as it was. Uses no random numbers.
    fn look_gain(&mut self, a: usize, i: usize, tgt: Option<usize>, f: usize, b0: f64) -> f64 {
        if *LOOK_EV && *LOOK_EVW {
            return self.look_gain_ev(a, i, tgt, f, b0);
        }
        let snap: Vec<(u8, i64, i64, bool, [i64; N_BUFFS], [i64; N_DEBUFFS])> =
            self.mons.iter().map(|x| (x.slot, x.hp, x.shield, x.alive, x.buffs, x.debuffs)).collect();
        let pr = self.approx_apply(a, i, tgt);
        let (v, vk) = if self.mons[f].alive { self.best_next(f) } else { (0.0, None) };
        if *LOOK_DEBUG {
            let keys: Vec<String> = self.mons.iter().map(|x| format!("{}@{}{}", x.spec.key, x.slot, if x.alive { "" } else { "(dead)" })).collect();
            eprintln!("      after {} on {:?}: ally best {:.1} (p {:.2}) board {:?}", self.mons[a].spec.moves[i].name, tgt.map(|t| self.mons[t].spec.key.clone()), v, pr, keys);
        }
        for (x, s) in self.mons.iter_mut().zip(snap) {
            x.slot = s.0;
            x.hp = s.1;
            x.shield = s.2;
            x.alive = s.3;
            x.buffs = s.4;
            x.debuffs = s.5;
        }
        // a set-up that only happens some of the time is worth that share of the gain
        let g = match *LOOK_MODE {
            0 => v - b0,
            1 => (v - b0).max(0.0),
            // set-up only for a kill; if we can already kill now, only for a more dangerous or harder target
            _ => match (vk, self.now_kill) {
                (None, _) => 0.0,
                (Some(_), None) => (v - b0).max(0.0),
                (Some((d, h)), Some((nd, nh))) => if d > nd + 1e-9 || h > nh + 1e-9 { (v - b0).max(0.0) } else { 0.0 },
            },
        };
        b0 + g * pr
    }

    /// the gain rule on one outcome board: set-up only for a kill, and if we can already kill now,
    /// only for a more dangerous or harder target
    fn gain_rule(&self, v: f64, vk: Option<(f64, f64)>, b0: f64) -> f64 {
        match *LOOK_MODE {
            0 => v - b0,
            1 => (v - b0).max(0.0),
            _ => match (vk, self.now_kill) {
                (None, _) => 0.0,
                (Some(_), None) => (v - b0).max(0.0),
                (Some((d, h)), Some((nd, nh))) => if d > nd + 1e-9 || h > nh + 1e-9 { (v - b0).max(0.0) } else { 0.0 },
            },
        }
    }

    /// one outcome board: apply, score the ally's best next turn, put the board back, return the gain
    fn outcome_gain(&mut self, a: usize, i: usize, tgt: Option<usize>, f: usize, b0: f64, mask: u32, kp: Option<bool>) -> f64 {
        let snap: Vec<(u8, i64, i64, bool, [i64; N_BUFFS], [i64; N_DEBUFFS])> =
            self.mons.iter().map(|x| (x.slot, x.hp, x.shield, x.alive, x.buffs, x.debuffs)).collect();
        self.approx_apply_ev(a, i, tgt, Some((mask, kp)));
        let (v, vk) = if self.mons[f].alive { self.best_next(f) } else { (0.0, None) };
        if *LOOK_DEBUG {
            let keys: Vec<String> = self.mons.iter().map(|x| format!("{}@{}{}", x.spec.key, x.slot, if x.alive { "" } else { "(dead)" })).collect();
            eprintln!("      after {} on {:?} (effects {:b}, kill {:?}): ally best {:.1} board {:?}", self.mons[a].spec.moves[i].name, tgt.map(|t| self.mons[t].spec.key.clone()), mask, kp, v, keys);
        }
        for (x, s) in self.mons.iter_mut().zip(snap) {
            x.slot = s.0;
            x.hp = s.1;
            x.shield = s.2;
            x.alive = s.3;
            x.buffs = s.4;
            x.debuffs = s.5;
        }
        self.gain_rule(v, vk, b0)
    }

    /// expected gain (user, Dec 16): the probability-weighted average over the outcomes of the move:
    /// kill or no kill of the main target, and each chance effect landing or not (per hit for multi-hit moves)
    fn look_gain_ev(&mut self, a: usize, i: usize, tgt: Option<usize>, f: usize, b0: f64) -> f64 {
        let spec = self.mons[a].spec;
        let mv = &spec.moves[i];
        let mv = self.eff_move(a, mv);
        let (pw, tr, tg, _) = self.move_power_and_target(a, mv);
        let chance = self.chance_effects(a, mv);
        // chance each set-up effect lands at least once on the main target
        let main = tgt.filter(|&t| self.mons[t].alive).or_else(|| if mv.cat == 0 { self.targets_for(a, tg, None).first().copied() } else { None });
        let probs: Vec<f64> = chance.iter().map(|&(_, ch)| {
            let p1 = ch as f64 / 100.0;
            if mv.cat != 0 {
                return 1.0 - (1.0 - p1).powi(tr as i32);
            }
            let h = main.map_or(1.0, |t| self.ai_hit_chance(a, t));
            let per = if tg == Tgt::RE { h / self.living(1 - self.mons[a].side).len().max(1) as f64 } else { h };
            1.0 - (1.0 - p1 * per).powi(tr as i32)
        }).collect();
        // kill / no-kill of the main target of a single-target damage move
        let mut kills: Vec<(Option<bool>, f64)> = vec![(None, 1.0)];
        if mv.cat == 0 && tg == Tgt::SE {
            if let Some(t) = main {
                let eff = self.hit_effects(a, mv);
                let pk = self.exp_dmg(a, t, mv, pw, tr as f64, &eff).0;
                if pk > 0.01 && pk < 0.99 {
                    kills = vec![(Some(true), pk), (Some(false), 1.0 - pk)];
                }
            }
        }
        let mut g = 0.0;
        for (kp, wk) in kills {
            let g0 = self.outcome_gain(a, i, tgt, f, b0, 0, kp);
            let mut gk = g0;
            for (pos, &pe) in probs.iter().enumerate() {
                if pe > 0.0 {
                    gk += pe * (self.outcome_gain(a, i, tgt, f, b0, 1 << pos, kp) - g0);
                }
            }
            g += wk * gk;
        }
        b0 + g
    }

    fn raw_shuffle(&mut self, t: usize) {
        let other_slot = lane_partner(self.mons[t].slot);
        let other = self.at_slot(self.mons[t].side, other_slot);
        let old = self.mons[t].slot;
        self.mons[t].slot = other_slot;
        if let Some(o) = other {
            self.mons[o].slot = old;
        }
    }

    /// expected board after the move; returns the chance that its set-up effects happen
    fn approx_apply(&mut self, a: usize, i: usize, tgt: Option<usize>) -> f64 {
        self.approx_apply_ev(a, i, tgt, None)
    }

    /// the set-up effects of a move that only happen some of the time (index into its effect list, chance)
    fn chance_effects(&self, a: usize, mv: &Move) -> Vec<(usize, i64)> {
        let eff: Vec<Eff> = if mv.cat == 0 { self.hit_effects(a, mv).to_vec() } else { mv.effects.clone() };
        eff.iter().enumerate().filter(|(_, e)| {
            let ch = e.ch();
            ch > 0 && ch < 100 && matches!(**e, Eff::Shuffle { .. } | Eff::Swap { .. } | Eff::RmBuff { .. } | Eff::Buff { .. }
                | Eff::Debuff { d: DEFBRK, .. } | Eff::Debuff { d: RESBRK, .. })
        }).map(|(k, e)| (k, e.ch())).take(3).collect()
    }

    /// approx_apply; with `ev` = (effects forced on, kill of the main target forced yes / no):
    /// chance effects not in the mask stay off, damage is the expected damage
    fn approx_apply_ev(&mut self, a: usize, i: usize, tgt: Option<usize>, ev: Option<(u32, Option<bool>)>) -> f64 {
        let spec = self.mons[a].spec;
        let mv = &spec.moves[i];
        let mv = self.eff_move(a, mv);
        let (pw, tr, tg, _) = self.move_power_and_target(a, mv);
        let aside = self.mons[a].side;
        let es = 1 - aside;
        let mut pr: f64 = 1.0;
        if mv.cat == 0 {
            let ts: Vec<(usize, f64)> = match tg {
                Tgt::SE => match tgt {
                    Some(t) if self.mons[t].alive => {
                        let mut v = vec![(t, tr as f64)];
                        if self.mons[a].xi == it::ANIMA {
                            if let Some(b) = self.behind(t) {
                                v.push((b, tr as f64));
                            }
                        }
                        v
                    }
                    _ => vec![],
                },
                Tgt::RE => {
                    let l = self.living(es);
                    let n = l.len().max(1) as f64;
                    l.into_iter().map(|t| (t, tr as f64 / n)).collect()
                }
                _ => self.targets_for(a, tg, None).into_iter().map(|t| (t, tr as f64)).collect(),
            };
            let eff = self.hit_effects(a, mv);
            let chance: Vec<usize> = if ev.is_some() { self.chance_effects(a, mv).into_iter().map(|x| x.0).collect() } else { Vec::new() };
            for &(t, k) in &ts {
                if let Some((_, kp)) = ev {
                    let (pk, em, ehp, mh) = self.exp_dmg(a, t, mv, pw, k, &eff);
                    let killed = match kp { Some(b) if Some(t) == tgt => b, _ => pk >= 0.5 };
                    if killed && em > 0.0 {
                        let tm = &mut self.mons[t];
                        tm.alive = false;
                        tm.hp = 0;
                        continue;
                    }
                    // damage given no kill: the expected damage without the kill outcomes
                    let dmg = if pk < 0.999 { ((em - pk * ehp) / (1.0 - pk)).max(0.0).min(ehp * 0.99) } else { ehp * 0.99 };
                    let real = (dmg * self.mons[t].maxhp as f64 / mh.max(1.0)) as i64;
                    let tm = &mut self.mons[t];
                    let s = real.min(tm.shield);
                    tm.shield -= s;
                    tm.hp = (tm.hp - (real - s)).max(1);
                    continue;
                }
                let dmg = self.expected_hit(a, t, mv, pw) * k;
                let mh = self.ai_maxhp(t);
                let tm = &self.mons[t];
                let ehp = (tm.hp + tm.shield) as f64 / tm.maxhp as f64 * mh;
                if dmg > 0.0 && dmg >= ehp {
                    let tm = &mut self.mons[t];
                    tm.alive = false;
                    tm.hp = 0;
                    continue;
                }
                let real = (dmg * self.mons[t].maxhp as f64 / mh.max(1.0)) as i64;
                let tm = &mut self.mons[t];
                let s = real.min(tm.shield);
                tm.shield -= s;
                tm.hp = (tm.hp - (real - s)).max(1);
            }
            // set-up effects on the targets still standing
            for (ei, e) in eff.iter().enumerate() {
                let ch = e.ch();
                if let Some((mask, _)) = ev {
                    if ch < 100 {
                        match chance.iter().position(|&x| x == ei) {
                            Some(pos) if mask & (1 << pos) != 0 => {}
                            _ => continue,
                        }
                    }
                } else if ch < 50 {
                    continue;
                }
                let mut used = false;
                for &(t, _) in &ts {
                    if !self.mons[t].alive || self.mons[t].buffs[BURROW] > 0 {
                        continue;
                    }
                    match *e {
                        Eff::Shuffle { .. } if !mv.slugger => { self.raw_shuffle(t); used = true; }
                        Eff::Debuff { d, dur, .. } if (d == DEFBRK || d == RESBRK) && !self.debuff_immune(t) => {
                            let x = &mut self.mons[t].debuffs[d];
                            *x = (*x).max(dur);
                            used = true;
                        }
                        Eff::RmBuff { .. } => { self.mons[t].buffs = [0; N_BUFFS]; used = true; }
                        _ => {}
                    }
                }
                if used && ch < 100 {
                    pr *= ch as f64 / 100.0;
                }
            }
            if mv.slugger && tg == Tgt::SE {
                if let Some(t) = tgt {
                    if self.mons[t].alive {
                        self.raw_shuffle(t);
                    }
                }
            }
        } else {
            let ts: Vec<usize> = match tg {
                Tgt::SA => vec![tgt.unwrap_or(a)],
                Tgt::RA => vec![],
                _ => self.targets_for(a, tg, None).to_vec(),
            };
            let chance: Vec<usize> = if ev.is_some() { self.chance_effects(a, mv).into_iter().map(|x| x.0).collect() } else { Vec::new() };
            for (ei, e) in mv.effects.iter().enumerate() {
                let ch = e.ch();
                if let Some((mask, _)) = ev {
                    if ch < 100 {
                        match chance.iter().position(|&x| x == ei) {
                            Some(pos) if mask & (1 << pos) != 0 => {}
                            _ => continue,
                        }
                    }
                } else if ch < 50 {
                    continue;
                }
                let mut used = false;
                for &t in &ts {
                    if !self.mons[t].alive {
                        continue;
                    }
                    match *e {
                        Eff::Buff { b, dur, .. } => {
                            let x = &mut self.mons[t].buffs[b];
                            *x = (*x).max(dur);
                            used = true;
                        }
                        Eff::Swap { .. } if t != a => {
                            let s = self.mons[a].slot;
                            self.mons[a].slot = self.mons[t].slot;
                            self.mons[t].slot = s;
                            used = true;
                        }
                        _ => {}
                    }
                }
                if used && ch < 100 {
                    pr *= ch as f64 / 100.0;
                }
            }
        }
        pr
    }

    // ------------------------------------------------------------- resolve move
    /// false = the move had no valid target (v0.828: the turn ends and cooldowns still go down)
    fn resolve(&mut self, a: usize, idx: usize, chosen: Option<usize>) -> bool {
        let spec = self.mons[a].spec;
        let mv = &spec.moves[idx];
        if !self.mons[a].knows_move(idx) {
            self.mons[a].k_moves.push(idx);
        }
        for &q in &spec.modp[idx] {
            self.mons[a].reveal(q);
        }
        if mv.is_song && self.mons[a].has(p::SONGBIRD) {
            self.mons[a].reveal(p::SONGBIRD);
        }
        let mv = self.eff_move(a, mv);
        let (power, trig, target, consumed) = self.move_power_and_target(a, mv);
        let aside = self.mons[a].side;
        if consumed {
            let c = mv.consume.unwrap();
            self.tokens[aside][c.tok] -= 1;
            if let Some(t2) = c.tok2 {
                self.tokens[aside][t2] -= 1;
            }
        }
        if mv.is_song && self.mons[a].has(p::SONGBIRD) {
            for _ in 0..3 {
                let tk = self.rng.below(4);
                self.add_token(aside, tk, 1, Some(a));
            }
        }
        let mut chosen = chosen;
        if target == Tgt::SE && !matches!(chosen, Some(c) if self.mons[c].alive) {
            let ts = self.single_targets(1 - aside);
            chosen = ts.first().copied();
        }
        if target == Tgt::SA && !matches!(chosen, Some(c) if self.mons[c].alive) {
            chosen = Some(a);
        }
        if mv.cat == 0 {
            let mut fixed: Vec<usize> = Vec::new();
            if target != Tgt::RE && target != Tgt::RA {
                fixed = self.targets_for(a, target, chosen).to_vec();
                if fixed.is_empty() {
                    return false;
                }
                // ANIMA: a NIGHTWATCH holder's single-target moves also hit the mon behind the target
                if target == Tgt::SE && self.mons[a].xi == it::ANIMA {
                    if let Some(b) = self.behind(fixed[0]) {
                        self.mons[a].k_item = true;
                        fixed.push(b);
                    }
                }
            }
            self.kaiju_on = mv.kaiju && fixed.len() > 1;
            let mut slugged = false;
            let mut hit_list: Vec<usize> = Vec::new();
            for _ in 0..trig {
                let ts: Vec<usize> = if target == Tgt::RE {
                    match self.random_target(a, mv, true) { Some(t) => vec![t], None => vec![] }
                } else if matches!(target, Tgt::FE | Tgt::BE | Tgt::AE) {
                    self.targets_for(a, target, None).to_vec()
                } else {
                    fixed.iter().copied().filter(|&t| self.mons[t].alive).collect()
                };
                if ts.is_empty() {
                    break;
                }
                for t in ts {
                    self.hit_mid = None;
                    if self.mons[t].alive {
                        let hit = self.do_hit(a, t, mv, power);
                        if hit && !hit_list.contains(&t) {
                            hit_list.push(t);
                        }
                        // ICICLE: an ATLANTIAN holder's All Enemies moves have a 15% chance of STUN 1 per hit
                        if hit && target == Tgt::AE && self.mons[a].xi == it::ICICLE && self.rng.random() < 0.15 {
                            self.mons[a].k_item = true;
                            self.apply_debuff(t, STUN, 1, Some(a));
                        }
                        // BOMB: a DRAGOON holder's damage moves with 2+ triggers remove all buffs from the target
                        if hit && trig >= 2 && self.mons[a].xi == it::BOMB && self.mons[t].alive {
                            self.mons[a].k_item = true;
                            self.remove_buffs(t, 99);
                        }
                        if hit && mv.slugger && !slugged && self.mons[t].alive {
                            slugged = true;
                            self.shuffle(t);
                        }
                    }
                    // PvP: snapshot after every single hit on every target, so the client plays them one by one
                    if self.hit_log.is_some() {
                        let now = self.hit_snap();
                        let mid = self.hit_mid.take().filter(|m| *m != now);
                        self.hit_log.as_mut().unwrap().push((t, now, mid));
                    }
                }
                if !self.any_living(1 - aside) {
                    break;
                }
            }
            self.kaiju_on = false;
            // FLAMBERGE: a FIREBORN holder's Random Enemy moves apply BURN 5 and RES BREAK 5, once per move per target hit
            if self.mons[a].xi == it::FLAMBERGE && target == Tgt::RE {
                for &t in &hit_list {
                    if self.mons[t].alive {
                        self.mons[a].k_item = true;
                        self.apply_debuff(t, BURN, 5, Some(a));
                        self.apply_debuff(t, RESBRK, 5, Some(a));
                    }
                }
            }
            if mv.faint && self.mons[a].alive && self.any_living(1 - aside) {
                if mv.bomb {
                    self.mons[a].hp = 1;
                    self.mons[a].shield = 0;
                } else {
                    self.faint(a);
                }
            }
            self.metal_piece(a, mv);
        } else {
            for _ in 0..trig {
                let ts: Vec<usize> = if target == Tgt::RA {
                    match self.random_target(a, mv, false) { Some(t) => vec![t], None => vec![] }
                } else {
                    self.targets_for(a, target, chosen).to_vec()
                };
                for t in ts {
                    let amt = self.support_amount(a, mv, power);
                    if mv.cat == 1 {
                        self.heal(t, amt, Some(a), true);
                        if self.mons[a].has(p::MANA_GIFT) && t != a {
                            self.mons[a].reveal(p::MANA_GIFT);
                            for c in self.mons[t].cds.iter_mut() {
                                if *c > 0 {
                                    *c -= 1;
                                }
                            }
                        }
                    } else {
                        self.give_shield(t, amt, Some(a));
                        if self.mons[a].has(p::PROTECTOR) && self.rng.random() < 0.5 {
                            self.mons[a].reveal(p::PROTECTOR);
                            self.apply_buff(t, DEFUP, 2, Some(a), false);
                        }
                    }
                    self.apply_effects(a, t, mv, &mv.effects);
                }
            }
            self.metal_piece(a, mv);
        }
        true
    }

    /// METAL PIECE: IRONCLAD moves also give the user SHIELD = 5% MAX HP (once per move used)
    fn metal_piece(&mut self, a: usize, mv: &Move) {
        if self.mons[a].spec.item == it::METAL_PIECE && self.mons[a].alive && self.g.houses[mv.house] == "Ironclad" {
            self.mons[a].k_item = true;
            let amt = rnd(self.mons[a].maxhp as f64 * 0.05);
            self.give_shield(a, amt, Some(a));
        }
        // TIDE PEARL: ATLANTIAN moves heal all allies for 15% of the holder's MAG (once per move used)
        if self.mons[a].spec.item == it::TIDE_PEARL && self.mons[a].alive && self.g.houses[mv.house] == "Atlantian" {
            self.mons[a].k_item = true;
            let amt = rnd(self.mons[a].eff(MAG) * 0.15);
            for f in self.living(self.mons[a].side) {
                self.heal(f, amt, Some(a), false);
            }
        }
        // WHITE LOTUS: an OVERGROWTH holder's damage moves also shield every ally for 5% of that ally's MAX HP
        if self.mons[a].xi == it::WHITE_LOTUS && mv.cat == 0 && self.mons[a].alive {
            self.mons[a].k_item = true;
            for f in self.living(self.mons[a].side) {
                let amt = rnd(self.mons[f].maxhp as f64 * 0.05);
                self.give_shield(f, amt, Some(a));
            }
        }
    }

    // ------------------------------------------------------------- main loop
    fn take_turn(&mut self, m: usize) {
        self.mons[m].turns += 1;
        if self.mons[m].debuffs[STUN] > 0 {
            self.mons[m].meter = (0.0f64).max(self.mons[m].meter - 100.0);
            self.advance_cds(m, None);
            self.end_of_turn_ticks(m);
            self.turn_end_passives(m);
            self.tick_durations(m);
            return;
        }
        self.turn_start_passives(m);
        if !self.mons[m].alive {
            return;
        }
        self.leaf_heal(m);
        self.hot_engine(m);
        if !self.any_living(1 - self.mons[m].side) {
            return;
        }
        let avail = self.available(m);
        if avail.is_empty() {
            self.mons[m].meter = (0.0f64).max(self.mons[m].meter - 100.0);
            self.advance_cds(m, None);
            self.end_of_turn_ticks(m);
            self.turn_end_passives(m);
            self.tick_durations(m);
            return;
        }
        let (idx, tgt) = self.choose(m, &avail);
        if let Some(log) = self.log.as_mut() {
            let mm = &self.mons[m];
            log.push((mm.side, mm.slot, idx, tgt.map(|t| (self.mons[t].side, self.mons[t].slot))));
        }
        let ok = self.resolve(m, idx, tgt);
        self.mons[m].meter = (0.0f64).max(self.mons[m].meter - 100.0);
        if self.mons[m].alive {
            self.end_of_turn_ticks(m);
            self.tick_durations(m);
            if ok {
                self.turn_end_passives(m);
            }
        }
        self.advance_cds(m, if ok { Some(idx) } else { None });
    }

    /// play the battle: 0 = side A wins, 1 = side B wins, -1 = draw
    pub fn run(&mut self) -> i32 {
        self.battle_start();
        loop {
            let la = self.any_living(0);
            let lb = self.any_living(1);
            if !la || !lb {
                self.winner = if la { 0 } else if lb { 1 } else { -1 };
                return self.winner;
            }
            if self.turn_count >= MAX_TURNS {
                self.winner = -1;
                return -1;
            }
            let alive: Vec<usize> = (0..self.mons.len()).filter(|&i| self.mons[i].alive).collect();
            let mut ready: Vec<usize> = alive.iter().copied().filter(|&i| self.mons[i].meter >= 99.999).collect();
            if ready.is_empty() {
                let sp: Vec<f64> = alive.iter().map(|&i| self.mons[i].eff_spd()).collect();
                let mut dt = 0.0;
                for (j, &i) in alive.iter().enumerate() {
                    let x = (100.0 - self.mons[i].meter) / sp[j];
                    if j == 0 || x < dt {
                        dt = x;
                    }
                }
                if dt < 0.0 {
                    dt = 0.0;
                }
                for (j, &i) in alive.iter().enumerate() {
                    self.mons[i].meter += sp[j] * dt;
                }
                ready = alive.iter().copied().filter(|&i| self.mons[i].meter >= 99.999).collect();
                if ready.is_empty() {
                    let mut top = alive[0];
                    for &i in &alive[1..] {
                        if self.mons[i].meter > self.mons[top].meter {
                            top = i;
                        }
                    }
                    self.mons[top].meter = 100.0;
                    ready = vec![top];
                }
            }
            let m = if ready.len() == 1 { ready[0] } else { ready[self.rng.below(ready.len())] };
            self.turn_count += 1;
            self.take_turn(m);
        }
    }

    // ------------------------------------------------------------- PvP stepping (same rules as run/take_turn)
    pub fn pvp_start(&mut self) {
        self.battle_start();
    }

    /// advance to the next mon's turn. Turns that need no choice (stun, no move available, fainted at
    /// turn start) are played here and reported as Auto; otherwise the turn-start effects have run and
    /// the mon's owner must call pvp_act.
    /// PvP turn limit: the side with more MoNs standing wins; then the higher total HP % left
    /// (each MoN's HP / max HP, added up); a draw only if both are equal
    pub fn turn_limit_winner(&self) -> i32 {
        let count = |s: usize| self.sides[s].iter().filter(|&&i| self.mons[i].alive).count();
        let hp = |s: usize| -> f64 { self.sides[s].iter().filter(|&&i| self.mons[i].alive).map(|&i| self.mons[i].hp as f64 / self.mons[i].maxhp as f64).sum() };
        let (c0, c1) = (count(0), count(1));
        if c0 != c1 {
            return if c0 > c1 { 0 } else { 1 };
        }
        let (h0, h1) = (hp(0), hp(1));
        if (h0 - h1).abs() > 1e-9 {
            return if h0 > h1 { 0 } else { 1 };
        }
        -1
    }

    pub fn pvp_next(&mut self) -> PvpStep {
        let la = self.any_living(0);
        let lb = self.any_living(1);
        if !la || !lb {
            self.winner = if la { 0 } else if lb { 1 } else { -1 };
            return PvpStep::Over(self.winner);
        }
        if self.turn_count >= MAX_TURNS {
            self.winner = self.turn_limit_winner();
            return PvpStep::Over(self.winner);
        }
        let alive: Vec<usize> = (0..self.mons.len()).filter(|&i| self.mons[i].alive).collect();
        let mut ready: Vec<usize> = alive.iter().copied().filter(|&i| self.mons[i].meter >= 99.999).collect();
        if ready.is_empty() {
            let sp: Vec<f64> = alive.iter().map(|&i| self.mons[i].eff_spd()).collect();
            let mut dt = 0.0;
            for (j, &i) in alive.iter().enumerate() {
                let x = (100.0 - self.mons[i].meter) / sp[j];
                if j == 0 || x < dt {
                    dt = x;
                }
            }
            if dt < 0.0 {
                dt = 0.0;
            }
            for (j, &i) in alive.iter().enumerate() {
                self.mons[i].meter += sp[j] * dt;
            }
            ready = alive.iter().copied().filter(|&i| self.mons[i].meter >= 99.999).collect();
            if ready.is_empty() {
                let mut top = alive[0];
                for &i in &alive[1..] {
                    if self.mons[i].meter > self.mons[top].meter {
                        top = i;
                    }
                }
                self.mons[top].meter = 100.0;
                ready = vec![top];
            }
        }
        let m = if ready.len() == 1 { ready[0] } else { ready[self.rng.below(ready.len())] };
        self.turn_count += 1;
        let ms = self.mons[m].side;
        self.mons[m].turns += 1;
        let auto_end = |b: &mut Self| {
            b.mons[m].meter = (0.0f64).max(b.mons[m].meter - 100.0);
            b.advance_cds(m, None);
            b.end_of_turn_ticks(m);
            b.turn_end_passives(m);
            b.tick_durations(m);
        };
        if self.mons[m].debuffs[STUN] > 0 {
            auto_end(self);
            return PvpStep::Auto(m, "stunned");
        }
        self.turn_start_passives(m);
        if !self.mons[m].alive {
            return PvpStep::Auto(m, "fainted");
        }
        self.leaf_heal(m);
        self.hot_engine(m);
        if !self.any_living(1 - ms) {
            self.winner = ms as i32;
            return PvpStep::Over(self.winner);
        }
        let avail = self.available(m);
        if avail.is_empty() {
            auto_end(self);
            return PvpStep::Auto(m, "no move");
        }
        PvpStep::Need(m, avail.to_vec())
    }

    /// the AI's pick for a mon whose turn pvp_next returned (vs-AI games)
    pub fn pvp_ai(&mut self, m: usize) -> (usize, Option<usize>) {
        let avail = self.available(m);
        self.choose(m, &avail)
    }

    // ------------------------------------------------------------- the game's own AI (v0.828 ChooseAutoMove)
    // What bosses, Archwizards, dungeon guardians and the Tower use in the game. Its rules are copied as they
    // are, including what it ignores: evasion, crits, tokens, damage cuts, its own debuff effects.

    /// does the move remove buffs?
    fn game_strips(&self, raw: &Move) -> bool {
        raw.effects.iter().any(|e| matches!(e, Eff::RmBuff { ch, .. } if *ch > 0))
    }
    /// the mons of a side in the game's slot order: front row, then back row
    fn game_row(&self, side: usize, slots: &[u8]) -> Vec<usize> {
        slots.iter().filter_map(|&s| self.at_slot(side, s)).collect()
    }
    /// SINGLE ENEMY: lowest HP, protected mons last (an INVINCIBLE one first if the move strips it)
    fn game_foe(&self, m: usize, strips: bool) -> Option<usize> {
        let es = 1 - self.mons[m].side;
        let front = self.game_row(es, &[2, 4]);
        let pool = if front.is_empty() { self.game_row(es, &[1, 3]) } else { front };
        pool.into_iter().min_by_key(|&t| {
            let x = &self.mons[t];
            let (inv, bur) = (x.buffs[INVINCIBLE] > 0, x.buffs[BURROW] > 0);
            if strips && inv && !bur { x.hp - 1_000_000 } else if inv || bur { x.hp + 100_000 } else { x.hp }
        })
    }
    /// SINGLE ALLY: lowest HP%
    fn game_ally(&self, m: usize) -> Option<usize> {
        self.game_row(self.mons[m].side, &[2, 4, 1, 3]).into_iter().min_by(|&a, &b| self.mons[a].hpf().total_cmp(&self.mons[b].hpf()))
    }
    fn game_foes(&self, m: usize, tgt: Tgt, strips: bool) -> Vec<usize> {
        let es = 1 - self.mons[m].side;
        match tgt {
            Tgt::SE => self.game_foe(m, strips).into_iter().collect(),
            Tgt::FE => self.game_row(es, &[2, 4]),
            Tgt::BE => self.game_row(es, &[1, 3]),
            Tgt::AE | Tgt::RE => self.game_row(es, &[2, 4, 1, 3]),
            _ => Vec::new(),
        }
    }
    fn game_allies(&self, m: usize, tgt: Tgt) -> Vec<usize> {
        let side = self.mons[m].side;
        match tgt {
            Tgt::S => vec![m],
            Tgt::FA => self.game_row(side, &[2, 4]),
            Tgt::BA => self.game_row(side, &[1, 3]),
            _ => self.game_row(side, &[2, 4, 1, 3]),
        }
    }
    /// all hits' damage on t, before and after the attacker's own multipliers (STAB, +% damage)
    fn game_damage(&self, m: usize, t: usize, mv: &Move) -> (f64, f64) {
        let (a, d) = (&self.mons[m], &self.mons[t]);
        let hits = (mv.trig + (mv.feral && a.hp * 10 <= a.maxhp * 6) as i64).max(1);
        let def = d.eff(if mv.phys { DEF } else { RES }).round().max(1.0);
        let base = a.eff(mv.stat).round().max(1.0) * mv.power.max(0) as f64 * 0.015 + 2.0;
        let pct = mv.dmg_pct + if a.spec.item == it::WAR_PAINT && a.hp * 2 <= a.maxhp { 30.0 } else { 0.0 };
        let own = (1.0 + pct / 100.0) * if a.spec.houses.contains(&mv.house) { 1.25 } else { 1.0 };
        (base * 80.0 / (80.0 + def) * self.g.house_mult(mv.house, &d.spec.houses) * hits as f64, own)
    }
    fn game_kills(&self, m: usize, mv: &Move, raw: &Move) -> bool {
        if raw.power <= 0 {
            return false;
        }
        let foes = self.game_foes(m, mv.target, false);
        let n = foes.iter().filter(|&&t| {
            let (dmg, own) = self.game_damage(m, t, mv);
            dmg * own >= (self.mons[t].hp + self.mons[t].shield) as f64
        }).count();
        if mv.target == Tgt::RE { n > 0 && n == foes.len() } else { n > 0 }
    }
    fn game_score(&self, m: usize, mv: &Move, raw: &Move) -> f64 {
        let strips = self.game_strips(raw);
        let foes = self.game_foes(m, mv.target, strips);
        let (mut sum, mut own) = (0.0, 1.0);
        for &t in &foes {
            let x = &self.mons[t];
            let (dmg, o) = self.game_damage(m, t, mv);
            own = o;
            sum += if x.buffs[BURROW] > 0 || x.buffs[INVINCIBLE] > 0 {
                if strips && x.buffs[BURROW] <= 0 { x.hp as f64 * 0.5 } else { 0.0 }
            } else {
                dmg.min((x.hp + x.shield) as f64)
            };
        }
        if mv.target == Tgt::RE && !foes.is_empty() {
            sum /= foes.len() as f64;
        }
        sum * own
    }

    /// the game AI's pick for a mon whose turn pvp_next returned (vs-AI games)
    pub fn pvp_game_ai(&mut self, m: usize) -> (usize, Option<usize>) {
        let avail = self.available(m).to_vec();
        let idx = self.game_move(m, &avail);
        let strips = self.game_strips(&self.g.moves[&self.mons[m].spec.moves[idx].name]);
        let tgt = match self.pvp_target_kind(m, idx) {
            Tgt::SE => self.game_foe(m, strips),
            Tgt::SA => self.game_ally(m),
            _ => None,
        };
        (idx, tgt)
    }

    fn game_move(&mut self, m: usize, avail: &[usize]) -> usize {
        let g = self.g;
        let spec = self.mons[m].spec;
        let mv = |i: usize| &spec.moves[i];
        let raw = |i: usize| &g.moves[&spec.moves[i].name];
        let amount = |i: usize| raw(i).power * raw(i).trig.max(1);
        // the first of the best, like the game's OrderByDescending().First()
        fn first_best<K: PartialOrd>(v: &[usize], key: impl Fn(usize) -> K) -> Option<usize> {
            let mut best: Option<(usize, K)> = None;
            for &i in v {
                let k = key(i);
                if best.as_ref().map_or(true, |b| k > b.1) {
                    best = Some((i, k));
                }
            }
            best.map(|b| b.0)
        }
        let of = |c: u8| avail.iter().copied().filter(|&i| raw(i).cat == c).collect::<Vec<_>>();

        // 1. someone at 35% HP or less: the biggest heal
        let heals = of(1);
        let low = self.game_allies(m, Tgt::AA).iter().map(|&i| self.mons[i].hpf()).fold(1.0, f64::min);
        if low <= 0.35 {
            if let Some(i) = first_best(&heals, amount) {
                return i;
            }
        }
        // 2. a move that knocks something out: the one with the best damage score
        let dmg = of(0);
        let score = |i: usize| self.game_score(m, mv(i), raw(i)) + raw(i).cd as f64 * 0.01;
        let kills: Vec<usize> = dmg.iter().copied().filter(|&i| self.game_kills(m, mv(i), raw(i))).collect();
        if let Some(i) = first_best(&kills, score) {
            return i;
        }
        // 3. a team or long-cooldown SHIELD, if an ally it covers has less than 25% of its max HP in SHIELD
        let team = |i: usize| matches!(raw(i).target, Tgt::FA | Tgt::BA | Tgt::AA);
        let shields: Vec<usize> = of(2).into_iter().filter(|&i| (team(i) || raw(i).cd >= 3)
            && self.game_allies(m, raw(i).target).iter().any(|&a| (self.mons[a].shield as f64) < self.mons[a].maxhp as f64 * 0.25)).collect();
        if let Some(i) = first_best(&shields, |i| (team(i), raw(i).cd, amount(i))) {
            return i;
        }
        // 4. the best damage score
        if let Some(i) = first_best(&dmg, score) {
            return i;
        }
        // 5. no damage move: a random one among the longest cooldowns, skipping heals nobody needs
        let mut pool: Vec<usize> = avail.iter().copied().filter(|&i| raw(i).cat != 1
            || self.game_allies(m, raw(i).target).iter().any(|&a| self.mons[a].hp < self.mons[a].maxhp)).collect();
        if pool.is_empty() {
            pool = avail.to_vec();
        }
        let cd = pool.iter().map(|&i| raw(i).cd).max().unwrap();
        pool.retain(|&i| raw(i).cd == cd);
        pool[self.rng.below(pool.len())]
    }

    /// the target kind the move has right now (token consumption can change it)
    pub fn pvp_target_kind(&self, m: usize, idx: usize) -> Tgt {
        self.move_power_and_target(m, &self.mons[m].spec.moves[idx]).2
    }

    /// legal picked targets for a move: single enemy -> the enemies not covered by a front mon,
    /// single ally -> any living ally (self included); other target kinds need no pick
    pub fn pvp_targets(&self, m: usize, idx: usize) -> Vec<usize> {
        let side = self.mons[m].side;
        match self.pvp_target_kind(m, idx) {
            Tgt::SE => self.single_targets(1 - side).to_vec(),
            Tgt::SA => self.living(side).to_vec(),
            _ => Vec::new(),
        }
    }

    fn hit_snap(&self) -> Vec<HitSnap> {
        self.mons.iter().map(|m| (m.hp, m.shield, m.buffs, m.debuffs)).collect()
    }

    pub fn pvp_available(&self, m: usize) -> Vec<usize> {
        self.available(m).to_vec()
    }

    /// play the chosen move for the mon whose turn it is (the rest of take_turn)
    pub fn pvp_act(&mut self, m: usize, idx: usize, tgt: Option<usize>) {
        self.hit_log = Some(Vec::new());
        let ok = self.resolve(m, idx, tgt);
        // one hit is only sent when its damage and what reacted to it (PEBBLES, STALWART, ...) need showing apart
        if self.hit_log.as_ref().is_some_and(|l| l.len() < 2 && !l.iter().any(|x| x.2.is_some())) {
            self.hit_log = None;
        }
        self.mons[m].meter = (0.0f64).max(self.mons[m].meter - 100.0);
        if self.mons[m].alive {
            self.end_of_turn_ticks(m);
            self.tick_durations(m);
            if ok {
                self.turn_end_passives(m);
            }
        }
        self.advance_cds(m, if ok { Some(idx) } else { None });
    }

    /// predicted order of the next n turns (shown to players). `m` = the mon whose turn it is now,
    /// or None between turns (its turn meter is already spent)
    pub fn pvp_order(&self, m: Option<usize>, n: usize) -> Vec<usize> {
        if !self.mons.iter().any(|x| x.alive) {
            return vec![];
        }
        self.upcoming_turns(m.unwrap_or(usize::MAX), n, None)
    }
}

pub enum PvpStep {
    Auto(usize, &'static str),
    Need(usize, Vec<usize>),
    Over(i32),
}

/// Python max(a, b) for floats: returns a unless b is strictly greater
#[inline]
fn pymax(a: f64, b: f64) -> f64 {
    if b > a { b } else { a }
}
/// Python min(a, b): returns a unless b is strictly smaller
#[inline]
fn pymin(a: f64, b: f64) -> f64 {
    if b < a { b } else { a }
}

/// error function (Abramowitz & Stegun 7.1.26, max error 1.5e-7)
fn erf(x: f64) -> f64 {
    let sg = if x < 0.0 { -1.0 } else { 1.0 };
    let x = x.abs();
    let t = 1.0 / (1.0 + 0.3275911 * x);
    let y = 1.0 - (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t + 0.254829592) * t * (-x * x).exp();
    sg * y
}
fn norm_cdf(z: f64) -> f64 { 0.5 * (1.0 + erf(z / std::f64::consts::SQRT_2)) }
fn norm_pdf(z: f64) -> f64 { (-0.5 * z * z).exp() / (2.0 * std::f64::consts::PI).sqrt() }
fn binom(n: usize, k: usize) -> f64 {
    let mut r = 1.0;
    for i in 0..k { r = r * (n - i) as f64 / (i + 1) as f64; }
    r
}

/// total damage of n triggers that each land with chance q, each a crit with chance c, each rolled
/// x0.9-1.1 (crit x1.5, every hit capped at `cap`): (P(total >= ehp), E[min(total, ehp)]).
/// Exact over the number of hits and crits; the sum of the rolls is taken as normal.
fn dmg_ev(d0: f64, c: f64, q: f64, n: usize, ehp: f64, cap: f64) -> (f64, f64, f64) {
    let dn = d0.max(1.0).min(cap);
    let dc = (d0 * CRIT_MULT).max(1.0).min(cap);
    let mean = n as f64 * q * ((1.0 - c) * dn + c * dc);
    // fast path: even every hit landing as a max-roll crit can't reach ehp -> no kill, plain average
    if n as f64 * dc * 1.1 < ehp {
        return (0.0, mean, mean);
    }
    let vu = 0.2 * 0.2 / 12.0;
    let (mut pk, mut em) = (0.0, 0.0);
    for h in 0..=n {
        let ph = binom(n, h) * q.powi(h as i32) * (1.0 - q).powi((n - h) as i32);
        if ph <= 0.0 { continue; }
        for j in 0..=h {
            let w = ph * binom(h, j) * c.powi(j as i32) * (1.0 - c).powi((h - j) as i32);
            if w <= 0.0 { continue; }
            if h == 0 {
                if ehp <= 0.0 { pk += w; }
                continue;
            }
            let mu = (h - j) as f64 * dn + j as f64 * dc;
            let sd = (vu * ((h - j) as f64 * dn * dn + j as f64 * dc * dc)).sqrt();
            if sd <= 1e-12 {
                if mu >= ehp { pk += w; }
                em += w * mu.min(ehp);
                continue;
            }
            let z = (ehp - mu) / sd;
            let tail = 1.0 - norm_cdf(z);
            pk += w * tail;
            em += w * (mu - ((mu - ehp) * tail + sd * norm_pdf(z)));
        }
    }
    (pk.clamp(0.0, 1.0), em.max(0.0), mean)
}

/// the turn-order forecast of upcoming_turns, on fixed arrays (same arithmetic, same order)
fn forecast(alive: &[usize], mut met: [f64; 16], spd: &[f64], out: &mut [usize]) {
    let na = alive.len();
    for o in out.iter_mut() {
        let mut dt = f64::INFINITY;
        for j in 0..na {
            let x = (0.0f64).max((100.0 - met[j]) / spd[j]);
            if j == 0 || x < dt {
                dt = x;
            }
        }
        for j in 0..na {
            met[j] += spd[j] * dt;
        }
        let mut nb = 0;
        for j in 1..na {
            if met[j] > met[nb] {
                nb = j;
            }
        }
        *o = alive[nb];
        met[nb] -= 100.0;
    }
}

/// a short list of mon indices kept on the stack (speed: no heap list per call; same order as before)
#[derive(Clone, Copy, Debug)]
pub struct Few { a: [usize; 8], n: usize }
impl Few {
    #[inline] fn new() -> Self { Few { a: [0; 8], n: 0 } }
    #[inline] fn push(&mut self, x: usize) { self.a[self.n] = x; self.n += 1; }
    #[inline] pub fn to_vec(&self) -> Vec<usize> { self.a[..self.n].to_vec() }
}
impl std::ops::Deref for Few {
    type Target = [usize];
    #[inline] fn deref(&self) -> &[usize] { &self.a[..self.n] }
}
impl IntoIterator for Few {
    type Item = usize;
    type IntoIter = std::iter::Take<std::array::IntoIter<usize, 8>>;
    #[inline] fn into_iter(self) -> Self::IntoIter { self.a.into_iter().take(self.n) }
}
impl<'b> IntoIterator for &'b Few {
    type Item = &'b usize;
    type IntoIter = std::slice::Iter<'b, usize>;
    #[inline] fn into_iter(self) -> Self::IntoIter { self.a[..self.n].iter() }
}

const EFF_CAP: usize = 16;
/// a move's on-hit effects, on the stack when they fit (speed: same list, same order)
pub enum EffList { Stack([Eff; EFF_CAP], usize), Heap(Vec<Eff>) }
impl EffList {
    #[inline] fn push(&mut self, e: Eff) {
        match self {
            EffList::Stack(a, n) => { a[*n] = e; *n += 1; }
            EffList::Heap(v) => v.push(e),
        }
    }
}
impl std::ops::Deref for EffList {
    type Target = [Eff];
    #[inline] fn deref(&self) -> &[Eff] {
        match self {
            EffList::Stack(a, n) => &a[..*n],
            EffList::Heap(v) => v,
        }
    }
}

#[cfg(test)]
#[path = "rules_tests.rs"]
mod rules_tests;
