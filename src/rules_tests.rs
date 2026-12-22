//! v0.829 rules, checked one by one on hand-made boards (`cargo test`). Same file in the sim, except the game AI tests at the end (PvP only).
use super::*;
use crate::rng::PyRandom;

fn game() -> &'static Game {
    static G: std::sync::OnceLock<Game> = std::sync::OnceLock::new();
    G.get_or_init(|| Game::load(&std::env::var("TEST_DATA").unwrap_or_else(|_| "data/game_data.json".into())))
}
fn sv(x: &[&str]) -> Vec<String> { x.iter().map(|s| s.to_string()).collect() }
fn spec(key: &str, passives: &[&str], moves: &[&str]) -> &'static Spec { spec_item(key, passives, moves, None) }
fn spec_item(key: &str, passives: &[&str], moves: &[&str], item: Option<&str>) -> &'static Spec {
    Box::leak(Box::new(compile(game(), key, &sv(passives), &sv(moves), &item.map(|s| s.to_string()))))
}
fn compile(g: &Game, key: &str, passives: &[String], moves: &[String], item: &Option<String>) -> Spec {
    g.compile_custom(key, passives, &[0; 6], &[1.0; 6], &None, moves, item)
}
type B = Battle<'static, 'static, PyRandom>;
/// side A: one attacker in slot 2; side B: two front mons (no passives)
fn board(a: &'static Spec, b: &'static Spec, seed: u64) -> B {
    let mut x = Battle::new(game(), &[(a, 2)], &[(b, 2), (b, 4)], PyRandom::new(seed));
    for m in x.mons.iter_mut() { m.meter = 50.0; }
    x
}
const FOE: &str = "Protoslime";
fn foe() -> &'static Spec { spec(FOE, &[], &["BONK"]) }
/// does `f` on fresh boards until the move hit (2% base miss), then returns the board
fn hitting(a: &'static Spec, b: &'static Spec, setup: impl Fn(&mut B), tgt: Option<usize>) -> B {
    for seed in 1..60 {
        let mut x = board(a, b, seed);
        setup(&mut x);
        let before: Vec<i64> = x.mons.iter().map(|m| m.hp + m.shield).collect();
        assert!(x.resolve(0, 0, tgt));
        let t = tgt.unwrap_or(1);
        if x.mons[t].hp + x.mons[t].shield < before[t] { return x; }
    }
    panic!("never hit");
}

#[test]
fn new_moves_read_right() {
    let m = |n: &str| game().moves[n].clone();
    for (n, pw, tr, tg, cd, st) in [("HEATWAVE", 25, 1, Tgt::AE, 2, MAG), ("ERUPTION", 60, 1, Tgt::AE, 3, ATK), ("NECTAR DRAIN", 50, 1, Tgt::SE, 2, MAG),
        ("BLACK STORM", 45, 1, Tgt::AE, 3, ATK), ("NULLIFY", 10, 1, Tgt::AE, 2, MAG), ("MIRROR BURST", 35, 1, Tgt::AE, 2, RES), ("METAL MAGIC", 50, 1, Tgt::SE, 2, MAG),
        ("DISARM", 50, 1, Tgt::SE, 2, ATK), ("SHIELD BASH", 50, 1, Tgt::SE, 2, DEF), ("SHRAPNEL", 35, 1, Tgt::AE, 2, DEF), ("BELLY FLOP", 40, 1, Tgt::SE, 2, HP),
        ("TYPHOON", 20, 3, Tgt::RE, 1, MAG), ("EXPUNGE", 10, 1, Tgt::SE, 3, MAG), ("THUNDER SLASH", 30, 2, Tgt::FE, 2, ATK), ("SATS TOSS", 0, 1, Tgt::SE, 3, ATK), ("PETRIFY", 40, 1, Tgt::SE, 2, ATK)] {
        let x = m(n);
        assert_eq!((x.power, x.trig, x.target, x.cd, x.stat), (pw, tr, tg, cd, st), "{n}");
    }
    assert_eq!(m("HEATWAVE").effects, vec![Eff::Debuff { d: BURN, dur: 2, ch: 50 }]);
    assert_eq!(m("ERUPTION").effects, vec![Eff::Debuff { d: BURN, dur: 3, ch: 50 }]);
    assert_eq!(m("BLACK STORM").effects, vec![Eff::Debuff { d: ATKBRK, dur: 2, ch: 50 }]);
    assert_eq!(m("NULLIFY").effects, vec![Eff::Debuff { d: MAGBRK, dur: 2, ch: 50 }, Eff::Debuff { d: SILENCE, dur: 1, ch: 25 }]);
    assert_eq!(m("METAL MAGIC").effects, vec![Eff::Debuff { d: MAGBRK, dur: 2, ch: 50 }]);
    assert_eq!(m("DISARM").effects, vec![Eff::Debuff { d: ATKBRK, dur: 2, ch: 100 }]);
    assert_eq!(m("SHRAPNEL").effects, vec![Eff::RmTok { n: -1, ch: 100 }]);
    assert_eq!(m("THUNDER SLASH").effects, vec![Eff::Shuffle { ch: 100 }]);
    assert_eq!(m("PETRIFY").effects, vec![Eff::Debuff { d: STUN, dur: 1, ch: 100 }]);
}

#[test]
fn drain_moves() {
    let x = hitting(spec("Flamora", &[], &["NECTAR DRAIN"]), foe(), |b| b.mons[0].hp = 10, Some(1));
    let dealt = x.mons[1].maxhp - x.mons[1].hp;
    assert_eq!(x.mons[0].hp, (10 + rnd(dealt as f64 * 0.5).max(1)).min(x.mons[0].maxhp));
    let x = hitting(spec("Flamora", &[], &["NECTAR DRAIN"]), foe(), |b| { b.mons[0].hp = 10; b.mons[0].debuffs[NOHEAL] = 2; }, Some(1));
    assert_eq!(x.mons[0].hp, 10, "NOHEAL stops it");
    let x = hitting(spec("Adamantis", &["COUNTER STANCE"], &["SHIELD BASH"]), foe(), |_| (), Some(1));
    let dealt = x.mons[1].maxhp - x.mons[1].hp;
    assert_eq!(x.mons[0].shield, rnd(dealt as f64 * 0.5).max(1));
    assert_eq!(x.mons[0].buffs[ATKUP], 3, "v0.829: an ON SHIELDED gain");
    let x = hitting(spec("Flamora", &[], &["NECTAR DRAIN"]), foe(), |b| { b.mons[0].hp = 10; b.mons[1].buffs[INVINCIBLE] = 0; }, Some(1));
    assert!(x.mons[0].hp > 10);
}

#[test]
fn expunge_uses_poison() {
    for (pass, per) in [(&[][..], 1), (&["MAX POISON"][..], 2), (&["MAX POISON", "MAX POLLEN"][..], 3)] {
        let a = spec("Noxecution", pass, &["EXPUNGE"]);
        let x = hitting(a, foe(), |b| { b.mons[1].maxhp = 100_00; b.mons[1].hp = 100_00; b.mons[1].debuffs[POISON] = 5; }, Some(1));
        assert_eq!(x.mons[1].debuffs[POISON], 2);
        let lost = 10000 - x.mons[1].hp;
        let ticks = 3 * per * 999; // 10% of 10,000 is over the 999 cap
        assert!(lost > ticks && lost < ticks + 900, "{lost} vs {ticks}");
    }
    let x = hitting(spec("Noxecution", &[], &["EXPUNGE"]), foe(), |_| (), Some(1));
    assert!(x.mons[1].maxhp - x.mons[1].hp < 120, "no poison: just the small hit");
}

#[test]
fn belly_flop_uses_max_hp() {
    let (a, b) = (spec("Protoslime", &[], &["BELLY FLOP"]), spec("Protoslime", &["BIG HEART"], &["BELLY FLOP"]));
    let (x, y) = (board(a, foe(), 1), board(b, foe(), 1));
    assert!((y.mons[0].maxhp as f64 / x.mons[0].maxhp as f64 - 1.2).abs() < 0.01);
    let (d, e) = (x.base_damage(0, 1, &a.moves[0], 40), y.base_damage(0, 1, &b.moves[0], 40));
    let want = |hp: i64| (hp as f64 * 40.0 * 0.015 + 2.0) * 80.0 / (80.0 + foe().stats[DEF] as f64) * game().house_mult(a.moves[0].house, &foe().houses) * if a.houses.contains(&a.moves[0].house) { 1.25 } else { 1.0 };
    assert!((d - want(x.mons[0].maxhp)).abs() < 1e-6 && (e - want(y.mons[0].maxhp)).abs() < 1e-6);
}

#[test]
fn typhoon_needs_both_tokens() {
    let a = spec("Narwallop", &["LIMIT BREAK"], &["TYPHOON"]);
    let mut x = board(a, foe(), 1);
    assert_eq!(x.move_power_and_target(0, &a.moves[0]).0, 30);
    x.tokens[0][LEAF] = 2;
    assert_eq!(x.move_power_and_target(0, &a.moves[0]).0, 30);
    x.tokens[0][SHELL] = 1;
    assert_eq!(x.move_power_and_target(0, &a.moves[0]).0, 60, "(20 + 10) x 2");
    x.resolve(0, 0, None);
    assert_eq!((x.tokens[0][LEAF], x.tokens[0][SHELL]), (1, 0));
}

#[test]
fn sats_toss_only_into_shields() {
    let a = spec("Beakbeard", &[], &["SATS TOSS"]);
    let mut x = board(a, foe(), 1);
    let none = x.base_damage(0, 1, &a.moves[0], 0);
    x.mons[1].shield = 50;
    let full = x.base_damage(0, 1, &a.moves[0], 0);
    let off = a.stats[ATK] as f64;
    assert!((full / none - (off * 1.5 + 2.0) / 2.0).abs() < 1e-6, "{none} {full}");
    // the AI picks the shielded target
    x.mons[0].cds[0] = 0;
    x.mons[1].shield = 0;
    x.mons[2].shield = 200;
    assert_eq!(x.decide(0), (0, Some(2)));
}

#[test]
fn burrow() {
    let a = spec("Pocobo", &[], &["DISARM"]);
    for seed in 1..40 {
        let mut x = board(a, foe(), seed);
        x.mons[1].buffs[BURROW] = 2;
        x.resolve(0, 0, Some(1));
        assert_eq!(x.mons[1].hp, x.mons[1].maxhp);
        assert!(x.mons[1].debuffs.iter().all(|&d| d == 0));
        x.apply_debuff(1, STUN, 2, None);
        assert_eq!(x.mons[1].debuffs[STUN], 0);
        x.tick_durations(1);
        assert_eq!(x.mons[1].buffs[BURROW], 1);
        x.mons[1].buffs[BURROW] = 2;
        assert_eq!(x.decide(0).1, Some(2), "the AI hits the one it can hit");
    }
    // TUNNELER: 50% when damaged, once
    let t = spec(FOE, &["TUNNELER"], &["BONK"]);
    let (mut got, n) = (0, 400);
    for seed in 0..n {
        let mut x = board(a, t, seed + 1);
        x.on_damaged(1, 0);
        if x.mons[1].buffs[BURROW] == 2 {
            got += 1;
            x.mons[1].buffs[BURROW] = 0;
            for _ in 0..20 { x.on_damaged(1, 0); }
            assert_eq!(x.mons[1].buffs[BURROW], 0, "once per battle");
        }
    }
    assert!((160..240).contains(&got), "{got}");
}

#[test]
fn cap_999() {
    let mut x = board(spec("Pocobo", &[], &["BONK"]), foe(), 1);
    x.mons[1].maxhp = 50_000;
    x.mons[1].hp = 50_000;
    x.raw_damage(1, 5_000);
    assert_eq!(x.mons[1].hp, 50_000 - 999);
    x.mons[1].debuffs[POISON] = 1;
    x.end_of_turn_ticks(1);
    assert_eq!(x.mons[1].hp, 50_000 - 2 * 999);
}

#[test]
fn bomb_scaling() {
    let (a, b) = (spec("Explotoad", &[], &["EXPLODE"]), spec("Explotoad", &["BOMB SCALING"], &["EXPLODE"]));
    let big = |x: &mut B| { for m in 1..3 { x.mons[m].maxhp = 9999; x.mons[m].hp = 9999; } x.mons[0].shield = 30; };
    assert!(!hitting(a, foe(), big, None).mons[0].alive);
    let x = hitting(b, foe(), big, None);
    assert!(x.mons[0].alive && x.mons[0].hp == 1 && x.mons[0].shield == 0);
    let d = |s: &'static Spec| board(s, foe(), 1).base_damage(0, 1, &s.moves[0], 150);
    assert!((d(b) / d(a) - 1.2).abs() < 1e-9);
}

#[test]
fn max_pollen_and_hot_engine() {
    for (pass, n) in [(&[][..], 1), (&["MAX POLLEN"][..], 2), (&["MAX POLLEN", "MAX BURN"][..], 3)] {
        let mut x = board(spec("Pocobo", pass, &["BONK"]), foe(), 1);
        let t = rnd(x.mons[1].maxhp as f64 * 0.1);
        x.mons[1].debuffs[BURN] = 2;
        x.end_of_turn_ticks(1);
        assert_eq!(x.mons[1].maxhp - x.mons[1].hp, t * n);
        let mut x = board(spec("Pocobo", pass, &["BONK"]), foe(), 1);
        x.mons[1].debuffs[POISON] = 2;
        x.end_of_turn_ticks(1);
        assert_eq!(x.mons[1].maxhp - x.mons[1].hp, t * if n == 1 { 1 } else { 2 });
    }
    let h = spec("Solareon", &["HOT ENGINE", "MAX BURN"], &["BONK"]);
    let mut x = board(h, foe(), 1);
    let t = rnd(x.mons[1].maxhp as f64 * 0.1);
    x.mons[1].debuffs[BURN] = 3;
    x.hot_engine(0);
    assert_eq!(x.mons[1].hp, x.mons[1].maxhp, "needs a SUNLIGHT");
    x.tokens[0][SUNLIGHT] = 2;
    x.hot_engine(0);
    assert_eq!((x.mons[1].maxhp - x.mons[1].hp, x.mons[2].hp, x.tokens[0][SUNLIGHT], x.mons[1].debuffs[BURN]), (2 * t, x.mons[2].maxhp, 1, 3));
    x.mons[1].debuffs[BURN] = 0;
    x.hot_engine(0);
    assert_eq!(x.tokens[0][SUNLIGHT], 1, "no burned enemy: the token is kept");
}

#[test]
fn multi_leaf() {
    for (pass, used) in [(&[][..], 1), (&["MULTI LEAF"][..], 2)] {
        let mut x = board(spec("Pocobo", pass, &["BONK"]), foe(), 1);
        x.tokens[0][LEAF] = 3;
        x.mons[0].hp = 10;
        x.leaf_heal(0);
        assert_eq!(x.tokens[0][LEAF], 3 - used);
        assert_eq!(x.mons[0].hp, 10 + used * rnd(x.mons[0].maxhp as f64 * 0.15));
        x.mons[0].hp = x.mons[0].maxhp;
        x.leaf_heal(0);
        assert_eq!(x.tokens[0][LEAF], 3 - used);
    }
}

#[test]
fn feral() {
    let a = spec("Grislybear", &["FERAL"], &["BONK", "MIRROR BURST"]);
    let mut x = board(a, foe(), 1);
    assert_eq!(x.move_power_and_target(0, &a.moves[0]).1, 1);
    x.mons[0].hp = x.mons[0].maxhp * 6 / 10;
    assert_eq!(x.move_power_and_target(0, &a.moves[0]).1, 2);
    assert_eq!(x.move_power_and_target(0, &a.moves[1]).1, 1);
}

#[test]
fn atomic_roar_and_slimey_stuff() {
    let a = spec("Gaiazard", &["ATOMIC ROAR"], &["BONK"]);
    let (mut m, mut k, mut both) = (0, 0, 0);
    for seed in 1..=1000 {
        let mut x = Battle::new(game(), &[(a, 2)], &[(foe(), 2), (foe(), 4)], PyRandom::new(seed));
        x.battle_start();
        for t in 1..3 {
            let (p, q) = (x.mons[t].debuffs[MAGBRK] == 1, x.mons[t].debuffs[ATKBRK] == 1);
            m += p as i32; k += q as i32; both += (p && q) as i32;
        }
    }
    assert!((440..560).contains(&m) && (440..560).contains(&k) && (85..165).contains(&both), "{m} {k} {both}");
    let s = spec(FOE, &["SLIMEY STUFF"], &["BONK"]);
    let mut x = Battle::new(game(), &[(a, 2)], &[(s, 2)], PyRandom::new(3));
    x.battle_start();
    assert_eq!(x.mons[1].buffs[HEXPROOF], 3);
    assert!(x.crit_proof(1));
    x.mons[1].buffs = [0; N_BUFFS];
    assert!(!x.crit_proof(1));
}

#[test]
fn deluge_counts_as_all_enemies_with_a_shell() {
    let a = spec("Narwallop", &["DRENCH", "FERAL", "SLUGGER"], &["DELUGE"]);
    let mut x = board(a, foe(), 1);
    x.mons[0].hp = 1;
    let mv = x.eff_move(0, &a.moves[0]);
    assert!(mv.slugger && mv.dmg_pct == 0.0 && x.move_power_and_target(0, mv).1 == 2);
    x.tokens[0][SHELL] = 1;
    let mv = x.eff_move(0, &a.moves[0]);
    let (_, tr, tg, used) = x.move_power_and_target(0, mv);
    assert!(!mv.slugger && mv.dmg_pct == 15.0 && tr == 1 && tg == Tgt::AE && used);
    let x = hitting(a, foe(), |b| b.tokens[0][SHELL] = 1, None);
    assert_eq!(x.tokens[0][SHELL], 0);
    assert!(x.mons[1].hp < x.mons[1].maxhp);
}

#[test]
fn no_target_still_moves_cooldowns() {
    let a = spec("Pocobo", &[], &["THUNDER SLASH", "EXPUNGE"]);
    let mut x = board(a, foe(), 1);
    x.mons[1].slot = 1; // nobody stands in front, so a FRONT ENEMIES move has no target
    x.mons[2].slot = 3;
    x.mons[0].cds[1] = 3;
    assert!(!x.resolve(0, 0, None));
    x.mons[0].cds[0] = 0;
    x.take_turn(0);
    assert_eq!((x.mons[0].cds[0], x.mons[0].cds[1]), (0, 2));
}

#[test]
fn berserker_multiplies() {
    let a = spec_item("Bullzerker", &["BERSERKER"], &["BONK"], Some("CRYSTAL HORN"));
    let mut x = board(a, foe(), 1);
    let d0 = x.base_damage(0, 1, &a.moves[0], 60);
    x.mons[0].hp = x.mons[0].maxhp / 2;
    let f = 1.0 + (x.mons[0].maxhp - x.mons[0].hp) as f64 / x.mons[0].maxhp as f64;
    assert!((x.base_damage(0, 1, &a.moves[0], 60) / d0 - f).abs() < 1e-9);
}

#[test]
fn kaiju_stance_cut_with_multiple_targets() {
    let (a, b) = (spec("Gaiazard", &[], &["LUSTER BEAM"]), spec("Gaiazard", &["KAIJU STANCE"], &["LUSTER BEAM"]));
    assert_eq!(b.moves[0].target, Tgt::AE);
    let d = |s: &'static Spec, alone: bool| {
        let mut x = board(s, foe(), 1);
        if alone { x.mons[2].alive = false; x.mons[2].hp = 0; }
        x.base_damage(0, 1, &s.moves[0], 50)
    };
    assert!((d(b, false) - 0.75 * d(a, false)).abs() < 1e-9);
    assert!((d(b, true) - d(a, true)).abs() < 1e-9, "one target: full damage");
    // the cut is set when the move starts: the first foe fainting mid-move does not lift it
    let hit = |kill: bool| {
        let mut x = board(b, foe(), 7);
        for i in [1, 2] { x.mons[i].maxhp = 100_00; x.mons[i].hp = 100_00; }
        if kill { x.mons[1].hp = 1; }
        assert!(x.resolve(0, 0, None));
        assert_eq!(x.mons[1].alive, !kill);
        assert!(!x.kaiju_on);
        100_00 - x.mons[2].hp
    };
    assert_eq!(hit(true), hit(false));
}

// ---- v0.829
#[test]
fn up_and_break_are_half() {
    let mut x = board(foe(), foe(), 1);
    for (s, b, d) in [(ATK, ATKUP, ATKBRK), (MAG, MAGUP, MAGBRK), (DEF, DEFUP, DEFBRK), (RES, RESUP, RESBRK), (SPD, HASTE, SLOW)] {
        let v = x.mons[0].spec.stats[s] as f64;
        assert_eq!(x.mons[0].eff(s), v);
        x.mons[0].buffs[b] = 2;
        let up = (v * 1.5).round_ties_even();
        assert_eq!(x.mons[0].eff(s), up);
        x.mons[0].debuffs[d] = 2;
        assert_eq!(x.mons[0].eff(s), (up * 0.5).round_ties_even());
        x.mons[0].buffs[b] = 0;
        assert_eq!(x.mons[0].eff(s), (v * 0.5).round_ties_even());
        x.mons[0].debuffs[d] = 0;
    }
}
#[test]
fn wonder_chirp_never_gives_burrow() {
    let a = spec(FOE, &["WONDER CHIRP"], &["BONK"]);
    let mut seen = [0; N_BUFFS];
    for seed in 1..600 {
        let mut x = board(a, foe(), seed);
        x.battle_start();
        for b in 0..N_BUFFS { seen[b] += (x.mons[0].buffs[b] > 0) as i32; }
    }
    assert_eq!(seen[BURROW], 0);
    assert!((0..N_BUFFS).filter(|&b| b != BURROW).all(|b| seen[b] > 20), "{seen:?}");
}
#[test]
fn shield_bash_triggers_on_shielded() {
    let a = spec(FOE, &["COUNTER STANCE", "OVERGUARD"], &["SHIELD BASH"]);
    let x = hitting(a, foe(), |_| {}, Some(1));
    let m = &x.mons[0];
    assert!(m.shield > 0 && m.buffs[ATKUP] > 0 && m.buffs[DEFUP] > 0 && m.buffs[RESUP] > 0);
    let plain = hitting(spec(FOE, &[], &["SHIELD BASH"]), foe(), |_| {}, Some(1));
    assert!(plain.mons[0].shield > 0 && !plain.mons[0].has_any_buff());
}
#[test]
fn on_attack_passives_before_move_effects() {
    // the game runs the attacker's ON ATTACK passives before the move's own effects: HEXPROOF still blocks
    // RES BREAKER's debuff, then HEX removes all BUFFS (HEX: 1 hit, Single Enemy)
    let hexed = |x: &mut B| { for m in x.mons.iter_mut() { m.maxhp = 100_000; m.hp = 100_000; } x.mons[1].buffs[HEXPROOF] = 5; };
    let a = spec(FOE, &["RES BREAKER"], &["HEX"]);
    for seed in 1..=200 {
        let mut x = board(a, foe(), seed);
        hexed(&mut x);
        assert!(x.resolve(0, 0, Some(1)));
        assert_eq!(x.mons[1].debuffs[RESBRK], 0, "seed {seed}");
    }
    // passives in list order: VENOMOUS before SCOUNDREL never poisons through HEXPROOF; SCOUNDREL first can
    let poisoned = |ps: &[&str]| {
        let a = spec(FOE, ps, &["MURK"]);
        (1..=200).filter(|&seed| {
            let mut x = board(a, foe(), seed);
            hexed(&mut x);
            x.resolve(0, 0, Some(1));
            x.mons[1].debuffs[POISON] > 0
        }).count()
    };
    assert_eq!(poisoned(&["VENOMOUS", "SCOUNDREL"]), 0);
    assert!(poisoned(&["SCOUNDREL", "VENOMOUS"]) > 50);
}
#[test]
fn hp_limits_match_the_game() {
    assert_eq!((rnd(10.5), rnd(11.5), rnd(10.51), rnd(0.4)), (10, 12, 11, 0));
    // the game counts the exact line: works at exactly X%, nothing one HP above (user, Dec 21: match the game here)
    let at = |ps: &[&str], item: Option<&str>, hp: i64| {
        let mut x = board(spec_item(FOE, ps, &["BONK"], item), foe(), 1);
        x.mons[0].maxhp = 200;
        x.mons[0].hp = hp;
        x.mons[0].cds[0] = 2;
        x.turn_start_passives(0);
        let m = &x.mons[0];
        (m.hp, m.buffs[INVINCIBLE], m.buffs[REGEN], m.cds[0])
    };
    for (p, lim, at_lim) in [("SHORT REST", 150, (170, 0, 0, 2)), ("LONG REST", 100, (200, 0, 0, 2)), ("DRAGOON SOUL", 100, (200, 0, 0, 2)),
        ("LAST STAND", 100, (100, 2, 0, 2)), ("RAINBOW AURA", 150, (150, 0, 3, 2)), ("APOCALYPSE", 50, (50, 0, 0, 0))] {
        assert_eq!(at(&[p], None, lim), at_lim, "{p} at the limit");
        assert_eq!(at(&[p], None, lim + 1), (lim + 1, 0, 0, 2), "{p} above");
    }
    assert_eq!(at(&[], Some("PLUMBERRY"), 100).0, 130);
    assert_eq!(at(&[], Some("PLUMBERRY"), 101).0, 101);
    // CHUBBY: 50% or more; WAR PAINT: 50% or less (the game's checks)
    let g = game();
    let (b, c, w) = (spec(FOE, &[], &["BONK"]), spec(FOE, &["CHUBBY"], &["BONK"]), spec_item(FOE, &[], &["BONK"], Some("WAR PAINT")));
    let dmg = |a: &'static Spec, ahp: i64, t: &'static Spec, hp: i64| {
        let mut x = board(a, t, 1);
        for i in [0, 1] { x.mons[i].maxhp = 200; }
        x.mons[0].hp = ahp;
        x.mons[1].hp = hp;
        x.base_damage(0, 1, &g.moves["BONK"], 40)
    };
    let d = dmg(b, 200, b, 200);
    assert!((dmg(b, 200, c, 100) - d * 0.85).abs() < 1e-6);
    assert_eq!(dmg(b, 200, c, 99), d);
    assert!((dmg(w, 100, b, 200) - d * 1.3).abs() < 1e-6);
    assert_eq!(dmg(w, 101, b, 200), d);
}

/// moves and passives that do nothing (or the wrong thing) in the live v0.829 build: here they follow their text
#[test]
fn broken_in_game_follow_the_text() {
    let n = 2000;
    // share of plays (that hit) in which `hit` is true
    let rate = |mv: &str, pas: &[&str], setup: &dyn Fn(&mut B), tgt: Option<usize>, hit: &dyn Fn(&B) -> bool| {
        let a = spec(FOE, pas, &[mv]);
        let mut k = 0;
        for seed in 1..=n {
            let mut x = board(a, foe(), seed);
            for m in x.mons.iter_mut() { m.maxhp = 100_000; m.hp = 90_000; }
            setup(&mut x);
            assert!(x.resolve(0, 0, tgt), "{mv}");
            k += hit(&x) as i32;
        }
        k as f64 / n as f64
    };
    let near = |v: f64, want: f64, what: &str| assert!((v - want).abs() < 0.05, "{what}: {v} wanted {want}");
    let buffs = |x: &mut B| for i in [1, 2] { x.mons[i].buffs[ATKUP] = 3; x.mons[i].buffs[MAGUP] = 3; };
    let nb = |x: &B, i: usize| x.mons[i].buffs.iter().filter(|&&b| b > 0).count();
    for mv in ["WHIRL", "DOOMSDAY", "SOUL PUNCH", "RAZOR", "GLITTER", "QUADRA LANCE"] {
        let m = &game().moves[mv];
        let (ch, want) = match mv { "GLITTER" => (50, 1), "QUADRA LANCE" => (25, 1), _ => (100, 1) };
        assert!(m.effects.contains(&Eff::RmBuff { n: want, ch }), "{mv}");
        let t = if m.target == Tgt::SE { Some(1) } else { None };
        assert!(rate(mv, &[], &buffs, t, &|x| nb(x, 1) + nb(x, 2) < 4) > 0.6, "{mv}");
    }
    // own side: 2 debuffs, one is removed (the caster is the only ally)
    let debs = |x: &mut B| { x.mons[0].debuffs[SLOW] = 3; x.mons[0].debuffs[BLIND] = 0; x.mons[0].debuffs[POISON] = 3; };
    let nd = |x: &B| x.mons[0].debuffs.iter().filter(|&&b| b > 0).count();
    for (mv, want) in [("WISPS", 1.0), ("MAGIC SONG", 1.0), ("BLOSSOM", 0.5), ("AETHER HEAL", 0.5)] {
        let t = if game().moves[mv].target == Tgt::SA { Some(0) } else { None };
        near(rate(mv, &[], &debs, t, &|x| nd(x) == 1), want, mv);
    }
    for (mv, left) in [("SCATHE", 1), ("SKEWER", 2)] {
        near(rate(mv, &[], &|x| x.tokens[1] = [1, 1, 1, 0], Some(1), &|x| x.tokens[1].iter().sum::<i64>() == left), 0.98, mv);
    }
    near(rate("CRUSHING JAWS", &[], &|x| x.tokens[1] = [2, 2, 1, 0], Some(1), &|x| x.tokens[1].iter().sum::<i64>() == 2), 0.94, "CRUSHING JAWS");
    near(rate("ARCANA", &[], &|_| {}, None, &|x| x.mons[1].debuffs[RESBRK] == 2), 0.49, "ARCANA");
    let g = |x: &B| nb(x, 0) == 1 && x.mons[0].buffs[BURROW] == 0;
    near(rate("GRAND AURA", &[], &|_| {}, None, &g), 1.0, "GRAND AURA");
    near(rate("LICK", &[], &buffs, Some(1), &|x| nb(x, 1) == 0), 0.49, "LICK buffs");
    near(rate("LICK", &[], &|x| x.tokens[1] = [1, 1, 1, 0], Some(1), &|x| x.tokens[1] == [0; 4]), 0.49, "LICK tokens");
    // SLUGGER shuffles and the move keeps its own effect
    let s = |x: &B| x.mons[1].slot != 2;
    near(rate("LICK", &["SLUGGER"], &buffs, Some(1), &s), 0.98, "SLUGGER + LICK");
    near(rate("HEX", &["SLUGGER"], &buffs, Some(1), &|x| s(x) && nb(x, 1) == 0), 0.98, "SLUGGER + HEX");
    // RADIANCE: the caster's other cooldown goes down by 1
    let mut x = board(spec(FOE, &[], &["RADIANCE", "EXPUNGE"]), foe(), 1);
    x.mons[0].cds[1] = 3;
    assert!(x.resolve(0, 0, None));
    assert_eq!(x.mons[0].cds[1], 2);
    // DARKNESS: +2% each (10 tokens: 2% + 20%)
    near(rate("BONK", &[], &|x| x.tokens[1][DARKNESS] = 10, Some(1), &|x| x.mons[1].hp == 90_000), 0.22, "DARKNESS");
    // COPYCAT, EXOSKELETON
    let x = hitting(foe(), spec(FOE, &["COPYCAT"], &["BONK"]), |x| x.mons[0].buffs[DEFUP] = 3, Some(1));
    assert_eq!(x.mons[1].buffs[DEFUP], 3);
    let e = spec(FOE, &["EXOSKELETON"], &["BONK"]);
    let mut x = board(e, foe(), 1);
    x.battle_start();
    assert_eq!(x.mons[0].shield, rnd(e.stats[DEF] as f64 * 0.25));
    // v0.830: DEF UP from the holder's own GUARD counts, whatever the passive order
    for pas in [["GUARD", "EXOSKELETON"], ["EXOSKELETON", "GUARD"]] {
        let e = spec(FOE, &pas, &["BONK"]);
        let mut x = board(e, foe(), 1);
        x.battle_start();
        assert_eq!(x.mons[0].shield, rnd(rnd(e.stats[DEF] as f64 * 1.5) as f64 * 0.25));
    }
    // v0.830: COPYCAT leaves BURROW behind
    let x = hitting(foe(), spec(FOE, &["COPYCAT"], &["BONK"]), |x| { x.mons[0].buffs[BURROW] = 3; x.mons[0].buffs[DEFUP] = 3; }, Some(1));
    assert_eq!((x.mons[1].buffs[DEFUP], x.mons[1].buffs[BURROW]), (3, 0));
    // v0.830: HEXPROOF from GRAND AURA clears debuffs, the other buffs don't
    let (mut hex, mut other) = (0, 0);
    for seed in 1..200 {
        let mut x = board(spec(FOE, &[], &["GRAND AURA"]), foe(), seed);
        x.mons[0].debuffs[POISON] = 3;
        assert!(x.resolve(0, 0, None));
        if x.mons[0].buffs[HEXPROOF] > 0 { hex += 1; assert_eq!(x.mons[0].debuffs[POISON], 0); } else { other += 1; assert!(x.mons[0].debuffs[POISON] > 0); }
    }
    assert!(hex > 5 && other > 100, "{hex} {other}");
}

#[test]
fn chaos_and_wonder_chirp_last_one_turn() {
    for seed in 1..40 {
        let mut x = board(spec(FOE, &["CHAOS"], &["BONK"]), foe(), seed);
        x.turn_start_passives(0);
        assert_eq!(x.mons[1..].iter().flat_map(|m| m.debuffs.iter()).sum::<i64>(), 1);
        let mut x = board(spec(FOE, &["WONDER CHIRP"], &["BONK"]), foe(), seed);
        x.battle_start();
        assert_eq!(x.mons[0].buffs.iter().sum::<i64>(), 1);
    }
}

#[test]
fn double_resist_is_a_third() {
    let g = game();
    let lo = (0..g.houses.len()).flat_map(|a| (0..g.houses.len()).flat_map(move |b| (0..g.houses.len()).map(move |c| g.house_mult(a, &[b, c]))))
        .fold(9.0, f64::min);
    assert!((lo - 1.0 / 3.0).abs() < 1e-9, "{lo}");
}

#[test]
fn noconut_is_a_coin_flip() {
    let a = spec_item(FOE, &[], &["BONK"], Some("NOCONUT"));
    let mut n = 0;
    for seed in 1..=1000 {
        let mut x = board(a, foe(), seed);
        x.battle_start();
        let m = &x.mons[0];
        if m.shield > 0 { n += 1; assert_eq!(m.shield, (m.maxhp as f64 * 0.15).round() as i64); }
    }
    assert!((430..570).contains(&n), "{n}");
}

#[test]
fn bomb_strips_buffs_each_hit_like_the_game() {
    // game DungeonItemsOnHit: after every hit of a move with 2+ triggers (GHOSTLY counts), even one INVINCIBLE blocked
    let a = spec_item("Demigorgon", &["GHOSTLY", "GHOSTLY"], &["GHOST BREATH"], Some("BOMB"));
    let mut through = 0;
    for seed in 1..=50 {
        let mut x = board(a, foe(), seed);
        for i in 1..3 { x.mons[i].buffs[INVINCIBLE] = 3; x.mons[i].buffs[HEXPROOF] = 5; }
        let before: Vec<i64> = x.mons.iter().map(|m| m.hp + m.shield).collect();
        x.resolve(0, 0, None);
        for i in 1..3 {
            assert_eq!((x.mons[i].buffs[INVINCIBLE], x.mons[i].buffs[HEXPROOF]), (0, 0), "seed {seed}");
            if x.mons[i].hp + x.mons[i].shield < before[i] { through += 1; }
        }
    }
    assert!(through > 90, "{through}");
    // without BOMB every hit is blocked
    let a = spec("Demigorgon", &["GHOSTLY", "GHOSTLY"], &["GHOST BREATH"]);
    for seed in 1..=50 {
        let mut x = board(a, foe(), seed);
        for i in 1..3 { x.mons[i].buffs[INVINCIBLE] = 3; }
        let before: Vec<i64> = x.mons.iter().map(|m| m.hp + m.shield).collect();
        x.resolve(0, 0, None);
        for i in 1..3 { assert_eq!(x.mons[i].hp + x.mons[i].shield, before[i]); assert_eq!(x.mons[i].buffs[INVINCIBLE], 3); }
    }
}

#[test]
fn passives_show_once_they_act() {
    let name = |x: &B, i: usize| x.mons[i].k_pass.iter().map(|&q| game().pnames[q as usize].clone()).collect::<Vec<_>>();
    // ON DAMAGED: STALWART shows after a hit, ROCK ARMOR too
    let b = spec(FOE, &["STALWART", "ROCK ARMOR"], &["BONK"]);
    let x = hitting(foe(), b, |_| {}, Some(1));
    assert!(name(&x, 1).contains(&"STALWART".to_string()) && name(&x, 1).contains(&"ROCK ARMOR".to_string()), "{:?}", name(&x, 1));
    assert!(name(&x, 2).is_empty());
    // a passive that did nothing stays hidden: SHORT REST at full HP
    let mut x = board(spec(FOE, &["SHORT REST"], &["BONK"]), foe(), 1);
    x.turn_start_passives(0);
    assert!(name(&x, 0).is_empty());
    x.mons[0].hp = x.mons[0].maxhp / 2;
    x.turn_start_passives(0);
    assert_eq!(name(&x, 0), vec!["SHORT REST".to_string()]);
    // STEEL SKIN on any shield gain
    let mut x = board(spec(FOE, &["STEEL SKIN"], &["BONK"]), foe(), 1);
    x.give_shield(0, 10, Some(0));
    assert_eq!(name(&x, 0), vec!["STEEL SKIN".to_string()]);
}

#[test]
fn turn_limit_goes_by_mons_then_hp() {
    let mut x = board(foe(), foe(), 1);
    x.turn_count = MAX_TURNS;
    // 1 vs 2 standing: side 1 wins even with less HP
    x.mons[2].hp = 1;
    assert!(matches!(x.pvp_next(), PvpStep::Over(1)));
    // same count: more total HP % wins
    let mut x = Battle::new(game(), &[(foe(), 2), (foe(), 4)], &[(foe(), 2), (foe(), 4)], PyRandom::new(1));
    x.turn_count = MAX_TURNS;
    x.mons[0].hp = x.mons[0].maxhp / 2;
    assert!(matches!(x.pvp_next(), PvpStep::Over(1)));
    x.mons[2].hp = x.mons[2].maxhp / 4;
    assert!(matches!(x.pvp_next(), PvpStep::Over(0)));
    // all equal: draw
    let mut x = Battle::new(game(), &[(foe(), 2)], &[(foe(), 2)], PyRandom::new(1));
    x.turn_count = MAX_TURNS;
    assert!(matches!(x.pvp_next(), PvpStep::Over(-1)));
}

// ---- the game's own AI
fn ai_board(a: &'static Spec, ally: &'static Spec, b: &'static Spec) -> B {
    let mut x = Battle::new(game(), &[(b, 2), (b, 4), (b, 1)], &[(a, 2), (ally, 4)], PyRandom::new(5));
    for m in x.mons.iter_mut() { m.meter = 50.0; }
    x
}
#[test]
fn game_ai_follows_its_order() {
    let a = spec(FOE, &[], &["BONK"]);
    let cat = |n: &str| game().moves[n].cat;
    assert_eq!((cat("BONK"), cat("HEAL DANCE")), (0, 1));
    // healthy team, no kill, no big shield: damage, on the front foe with the least HP
    let mut x = ai_board(spec(FOE, &[], &["BONK", "HEAL DANCE"]), a, foe());
    x.mons[1].hp -= 5;
    x.mons[2].hp = 1; // back row: covered
    assert_eq!(x.pvp_game_ai(3), (0, Some(1)));
    // an ally at 35%: heal first, even with a kill there
    x.mons[1].hp = 1;
    x.mons[4].hp = x.mons[4].maxhp * 35 / 100;
    assert_eq!(x.pvp_game_ai(3).0, 1);
    // above 35%: the kill
    x.mons[4].hp = x.mons[4].maxhp / 2;
    assert_eq!(x.pvp_game_ai(3), (0, Some(1)));
    // a protected foe is picked last
    x.mons[1].buffs[INVINCIBLE] = 2;
    assert_eq!(x.pvp_game_ai(3), (0, Some(0)));
    x.mons[0].alive = false;
    x.mons[0].hp = 0;
    assert_eq!(x.pvp_game_ai(3), (0, Some(1)));
    // no front row left: the back row
    x.mons[1].alive = false;
    assert_eq!(x.pvp_game_ai(3), (0, Some(2)));
}
#[test]
fn game_ai_big_shield_and_buff_strip() {
    let big = game().moves.values().filter(|m| m.cat == 2 && m.target == Tgt::AA && m.consume.is_none()).map(|m| m.name.clone()).min().expect("a team shield");
    let a = spec(FOE, &[], &["BONK", &big]);
    let mut x = ai_board(a, foe(), foe());
    assert_eq!(x.pvp_game_ai(3).0, 1, "{big}");
    for i in [3, 4] { x.mons[i].shield = x.mons[i].maxhp / 2; }
    assert_eq!(x.pvp_game_ai(3).0, 0);
    // a buff-stripping move goes for the INVINCIBLE foe
    let s = game().moves.values().filter(|m| m.cat == 0 && m.target == Tgt::SE && m.consume.is_none() && m.effects.iter().any(|e| matches!(e, Eff::RmBuff { .. }))).map(|m| m.name.clone()).min().unwrap();
    let mut x = ai_board(spec(FOE, &[], &[&s]), foe(), foe());
    x.mons[1].buffs[INVINCIBLE] = 2;
    assert_eq!(x.pvp_game_ai(3), (0, Some(1)), "{s}");
}
