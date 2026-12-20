//! Accounts, sessions, ratings, matches and admin data.
//!
//! Everything lives in memory (one Mutex) and every change is also written to storage by a background
//! writer thread, so requests never wait on the network:
//!   - DATABASE_URL set (a Neon Postgres connection string): Neon's HTTPS SQL endpoint
//!   - otherwise: a local JSON file (data/local_db.json), for running on your own PC
//! Passwords are hashed with Argon2id. Session and reset tokens are random 256-bit values; only their
//! SHA-256 hash is stored, so a copy of the database can't be used to log in.
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const START_RATING: f64 = 1000.0;
pub const SESSION_DAYS: i64 = 30;
const RESET_MINUTES: i64 = 60;

/// the two ranked ladders: each has its own queue, ratings, records and leaderboard
pub const RESTRICTED: usize = 0;
pub const UNRESTRICTED: usize = 1;
pub const MODE_NAMES: [&str; 2] = ["restricted", "unrestricted"];

/// a player's standing on one ladder
#[derive(Clone, Debug)]
pub struct Rank {
    pub rating: f64,
    pub wins: i64,
    pub losses: i64,
    pub draws: i64,
}
impl Rank {
    pub const NEW: Rank = Rank { rating: START_RATING, wins: 0, losses: 0, draws: 0 };
}

#[derive(Clone, Debug)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub email: String,
    pub pw: String,
    /// [RESTRICTED, UNRESTRICTED]
    pub rank: [Rank; 2],
    pub banned: bool,
    pub ban_reason: String,
    pub created: i64,
}

#[derive(Clone, Debug)]
pub struct Match {
    pub id: i64,
    pub mode: usize,
    pub p: [i64; 2],
    /// 0 / 1 = that side won, -1 = draw
    pub winner: i32,
    pub delta: [f64; 2],
    pub at: i64,
    pub voided: bool,
    /// how it ended: "ko", "forfeit", "timeout", "draw"
    pub how: String,
}

/// a finished battle of any kind with both full teams (admin page: TEAMS USED)
#[derive(Clone, Debug)]
pub struct BattleRec {
    pub id: String,
    pub at: i64,
    /// "ranked restricted", "ranked unrestricted", "friendly", "princess ai" or "game ai"
    pub kind: String,
    /// account ids; GUEST, AI or DELETED when there is no account
    pub p: [i64; 2],
    /// 0 / 1 = that side won, -1 = draw, -2 = never finished
    pub winner: i32,
    pub how: String,
    /// both teams as JSON text: [[mon, ...], [mon, ...]]
    pub teams: String,
}
const KEEP_BATTLES: i64 = 50_000;
pub const GUEST: i64 = 0;
pub const AI: i64 = -1;
pub const DELETED: i64 = -2;

#[derive(Default)]
pub struct Db {
    pub users: HashMap<i64, User>,
    /// token hash -> (user id, expiry unix seconds)
    pub sessions: HashMap<String, (i64, i64)>,
    pub resets: HashMap<String, (i64, i64)>,
    pub matches: Vec<Match>,
    /// each account's saved teams (the page's team list, as JSON text)
    pub teams: HashMap<i64, String>,
    pub next_uid: i64,
    pub next_mid: i64,
    /// bumped whenever the leaderboard could have changed (long-poll)
    pub version: u64,
}

impl Db {
    pub fn by_name(&self, name: &str) -> Option<&User> {
        let n = name.to_lowercase();
        self.users.values().find(|u| u.name.to_lowercase() == n)
    }
    pub fn by_email(&self, email: &str) -> Option<&User> {
        let n = email.to_lowercase();
        self.users.values().find(|u| u.email == n)
    }
    pub fn session_user(&self, token: &str) -> Option<&User> {
        let (uid, exp) = self.sessions.get(&hash_token(token))?;
        if *exp < now() {
            return None;
        }
        self.users.get(uid).filter(|u| !u.banned)
    }
}

pub enum Op {
    User(User),
    DelUser(i64),
    Session(String, i64, i64),
    DelSession(String),
    Reset(String, i64, i64),
    DelReset(String),
    Match(Match),
    AdminLog(String, String, String),
    Teams(i64, String),
    DelTeams(i64),
    Battle(BattleRec),
    /// a deleted account's battles keep the teams but not who played them
    ForgetBattles(i64),
}

pub struct Store {
    pub db: Mutex<Db>,
    pub cv: Condvar,
    tx: Mutex<Sender<Op>>,
}

static STORE: OnceLock<Store> = OnceLock::new();
pub fn store() -> &'static Store {
    STORE.get().expect("accounts::init")
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64
}

pub fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    getrandom::getrandom(&mut b).expect("OS random");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn hash_token(t: &str) -> String {
    Sha256::digest(t.as_bytes()).iter().map(|x| format!("{x:02x}")).collect()
}

// ------------------------------------------------------------------ passwords
/// Argon2id is deliberately slow and memory hungry; at most 2 hashes run at once and a long queue is
/// refused, so a flood of logins can't exhaust the (tiny) server.
/// (running, waiting)
static HASHING: Mutex<(u32, u32)> = Mutex::new((0, 0));
static HASH_CV: Condvar = Condvar::new();

fn with_hash_slot<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    let busy = || Err("the server is busy, try again in a moment".to_string());
    {
        let mut st = HASHING.lock().unwrap();
        if st.1 >= 8 {
            return busy();
        }
        st.1 += 1;
        let start = Instant::now();
        while st.0 >= 2 {
            let left = Duration::from_secs(10).saturating_sub(start.elapsed());
            if left.is_zero() {
                st.1 -= 1;
                return busy();
            }
            st = HASH_CV.wait_timeout(st, left).unwrap().0;
        }
        st.1 -= 1;
        st.0 += 1;
    }
    let r = f();
    HASHING.lock().unwrap().0 -= 1;
    HASH_CV.notify_one();
    Ok(r)
}

pub fn hash_password(pw: &str) -> Result<String, String> {
    use argon2::password_hash::{PasswordHasher, SaltString};
    let mut salt = [0u8; 16];
    getrandom::getrandom(&mut salt).map_err(|e| e.to_string())?;
    let salt = SaltString::encode_b64(&salt).map_err(|e| e.to_string())?;
    with_hash_slot(|| argon2::Argon2::default().hash_password(pw.as_bytes(), &salt).map(|h| h.to_string()).map_err(|e| e.to_string()))?
}

pub fn check_password(pw: &str, stored: &str) -> Result<bool, String> {
    use argon2::password_hash::{PasswordHash, PasswordVerifier};
    let Ok(h) = PasswordHash::new(stored) else { return Ok(false) };
    with_hash_slot(|| argon2::Argon2::default().verify_password(pw.as_bytes(), &h).is_ok())
}

/// a valid hash to compare against when the account doesn't exist, so a wrong username takes as long
/// as a wrong password (no timing hint about which accounts exist)
pub fn dummy_hash() -> &'static str {
    static D: OnceLock<String> = OnceLock::new();
    D.get_or_init(|| hash_password(&random_hex(16)).unwrap_or_default())
}

pub fn valid_name(n: &str) -> Result<(), String> {
    if !(3..=16).contains(&n.chars().count()) || !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err("usernames are 3-16 letters, numbers or _".into());
    }
    Ok(())
}
pub fn valid_email(e: &str) -> Result<(), String> {
    let ok = e.len() <= 254 && !e.contains(char::is_whitespace) && e.split_once('@').is_some_and(|(a, d)| !a.is_empty() && d.contains('.') && !d.starts_with('.') && !d.ends_with('.') && !d.contains('@'));
    if ok { Ok(()) } else { Err("that email address doesn't look right".into()) }
}
/// the passwords guessed first in every attack
const COMMON: &[&str] = &["password", "password1", "password12", "password123", "password1234", "passw0rd", "p@ssw0rd", "p@ssword", "12345678", "123456789",
    "1234567890", "0123456789", "87654321", "987654321", "0987654321", "11223344", "12341234", "123123123", "1q2w3e4r", "1q2w3e4r5t", "1qaz2wsx", "qwertyui", "qwertyuiop", "qwerty12",
    "qwerty123", "qwerty1234", "asdfghjk", "asdfghjkl", "zxcvbnm1", "abcdefgh", "abcd1234", "abc12345", "abc123456", "a1b2c3d4", "iloveyou", "iloveyou1", "sunshine", "princess",
    "princess1", "football", "football1", "baseball", "superman", "superman1", "batman123", "trustno1", "letmein1", "letmein123", "welcome1", "welcome123", "admin123", "admin1234",
    "administrator", "computer", "internet", "starwars", "pokemon1", "pokemon123", "dragon123", "monkey123", "michael1", "charlie1", "jennifer", "whatever", "changeme", "changeme1",
    "minecraft", "monsterpatch", "monsterpatch1", "monsterpatch123"];
pub fn valid_password(p: &str) -> Result<(), String> {
    if p.chars().count() < 8 || p.len() > 128 {
        return Err("passwords are 8-128 characters".into());
    }
    let l = p.to_lowercase();
    let first = l.chars().next();
    if COMMON.contains(&l.as_str()) || l.chars().all(|c| Some(c) == first) {
        return Err("that password is too common, pick something harder to guess".into());
    }
    Ok(())
}

// ------------------------------------------------------------------ rate limiting
static LIMITS: Mutex<Option<HashMap<String, (u32, Instant)>>> = Mutex::new(None);

/// true if `key` has already been used `max` times in the last `window` seconds (and counts this use)
pub fn limited(key: &str, max: u32, window: u64) -> bool {
    let mut g = LIMITS.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(HashMap::new);
    if m.len() > 50_000 {
        m.retain(|_, (_, t)| t.elapsed() < Duration::from_secs(3600));
    }
    let e = m.entry(key.to_string()).or_insert((0, Instant::now()));
    if e.1.elapsed() > Duration::from_secs(window) {
        *e = (0, Instant::now());
    }
    e.0 += 1;
    e.0 > max
}

// ------------------------------------------------------------------ ratings
/// Elo, K = 32. Returns the rating change for each side.
pub fn elo(r: [f64; 2], winner: i32) -> [f64; 2] {
    let e0 = 1.0 / (1.0 + 10f64.powf((r[1] - r[0]) / 400.0));
    let s0 = match winner { 0 => 1.0, 1 => 0.0, _ => 0.5 };
    let d = 32.0 * (s0 - e0);
    [d, -d]
}

pub fn record_match(db: &mut Db, mode: usize, p: [i64; 2], winner: i32, how: &str) -> Match {
    let r = [db.users[&p[0]].rank[mode].rating, db.users[&p[1]].rank[mode].rating];
    let delta = elo(r, winner);
    for s in 0..2 {
        let u = db.users.get_mut(&p[s]).unwrap();
        let k = &mut u.rank[mode];
        k.rating += delta[s];
        match winner { -1 => k.draws += 1, w if w == s as i32 => k.wins += 1, _ => k.losses += 1 }
        send(Op::User(u.clone()));
    }
    db.next_mid += 1;
    let m = Match { id: db.next_mid, mode, p, winner, delta, at: now(), voided: false, how: how.to_string() };
    db.matches.push(m.clone());
    send(Op::Match(m.clone()));
    db.version += 1;
    m
}

/// undo a match's rating change and record (admin)
pub fn void_match(db: &mut Db, id: i64) -> Result<(), String> {
    let Some(m) = db.matches.iter_mut().find(|m| m.id == id) else { return Err("no match with that id".into()) };
    if m.voided {
        return Err("that match is already voided".into());
    }
    m.voided = true;
    let m = m.clone();
    for s in 0..2 {
        if let Some(u) = db.users.get_mut(&m.p[s]) {
            let k = &mut u.rank[m.mode];
            k.rating -= m.delta[s];
            match m.winner { -1 => k.draws -= 1, w if w == s as i32 => k.wins -= 1, _ => k.losses -= 1 }
            send(Op::User(u.clone()));
        }
    }
    send(Op::Match(m));
    db.version += 1;
    Ok(())
}

pub fn send(op: Op) {
    let _ = store().tx.lock().unwrap_or_else(|e| e.into_inner()).send(op);
}

pub fn new_session(db: &mut Db, uid: i64) -> String {
    let token = random_hex(32);
    let exp = now() + SESSION_DAYS * 86400;
    let h = hash_token(&token);
    db.sessions.insert(h.clone(), (uid, exp));
    send(Op::Session(h, uid, exp));
    token
}
pub fn end_sessions_of(db: &mut Db, uid: i64) {
    let gone: Vec<String> = db.sessions.iter().filter(|(_, (u, _))| *u == uid).map(|(h, _)| h.clone()).collect();
    for h in gone {
        db.sessions.remove(&h);
        send(Op::DelSession(h));
    }
}
/// delete an account for good (admin): its login, sessions, password resets and saved teams.
/// Its matches stay, so opponents keep their rating and record; it shows as "?" in match lists.
pub fn delete_user(db: &mut Db, uid: i64) {
    end_sessions_of(db, uid);
    drop_resets(db, uid);
    if db.teams.remove(&uid).is_some() {
        send(Op::DelTeams(uid));
    }
    if db.users.remove(&uid).is_some() {
        send(Op::DelUser(uid));
        send(Op::ForgetBattles(uid));
    }
    db.version += 1;
}
/// cancel every unused password-reset link of an account
pub fn drop_resets(db: &mut Db, uid: i64) {
    let gone: Vec<String> = db.resets.iter().filter(|(_, (u, _))| *u == uid).map(|(h, _)| h.clone()).collect();
    for h in gone {
        db.resets.remove(&h);
        send(Op::DelReset(h));
    }
}
pub fn new_reset(db: &mut Db, uid: i64) -> String {
    let token = random_hex(32);
    let h = hash_token(&token);
    drop_resets(db, uid); // only the newest link works
    db.resets.retain(|_, (_, e)| *e > now());
    db.resets.insert(h.clone(), (uid, now() + RESET_MINUTES * 60));
    send(Op::Reset(h, uid, now() + RESET_MINUTES * 60));
    token
}

// ------------------------------------------------------------------ email (password resets)
/// Brevo's free email API (300 emails a day). Needs BREVO_API_KEY and MAIL_FROM (a sender address
/// verified in Brevo). Without them, password reset says it isn't set up.
pub fn mail_ready() -> bool {
    std::env::var("BREVO_API_KEY").is_ok_and(|k| !k.is_empty()) && std::env::var("MAIL_FROM").is_ok_and(|k| !k.is_empty())
}
pub fn send_mail(to: &str, subject: &str, text: &str) {
    let (Ok(key), Ok(from)) = (std::env::var("BREVO_API_KEY"), std::env::var("MAIL_FROM")) else { return };
    let body = json!({"sender": {"name": "Monsterpatch PvP", "email": from}, "to": [{"email": to}], "subject": subject, "textContent": text});
    let r = agent().post("https://api.brevo.com/v3/smtp/email").set("api-key", &key).set("accept", "application/json")
        .timeout(Duration::from_secs(15)).send_json(body);
    if let Err(e) = r {
        eprintln!("email failed: {e}");
    }
}

// ------------------------------------------------------------------ storage
enum Backend {
    Local(String),
    Neon { endpoint: String, url: String },
}

/// DNS lookup with a 10 s limit, so a stuck lookup fails with an error instead of hanging startup
fn timed_resolve(addr: &str) -> std::io::Result<Vec<std::net::SocketAddr>> {
    use std::net::ToSocketAddrs;
    let (tx, rx) = std::sync::mpsc::channel();
    let a = addr.to_string();
    std::thread::spawn(move || { let _ = tx.send(a.to_socket_addrs().map(|i| i.collect::<Vec<_>>())); });
    rx.recv_timeout(std::time::Duration::from_secs(10))
        .unwrap_or_else(|_| Err(std::io::Error::new(std::io::ErrorKind::TimedOut, format!("DNS lookup for {addr} took over 10 s"))))
}

/// one shared HTTPS client using native-tls (ureq has no TLS backend unless one is given)
fn agent() -> &'static ureq::Agent {
    static A: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    A.get_or_init(|| {
        let tls = native_tls::TlsConnector::new().expect("TLS setup");
        ureq::AgentBuilder::new().tls_connector(std::sync::Arc::new(tls)).resolver(timed_resolve).timeout_connect(std::time::Duration::from_secs(10)).timeout(std::time::Duration::from_secs(20)).build()
    })
}

fn neon(endpoint: &str, url: &str, query: &str, params: Vec<Value>) -> Result<Value, String> {
    let r = agent().post(endpoint).set("Neon-Connection-String", url).set("Neon-Raw-Text-Output", "true").set("Neon-Array-Mode", "false")
        .timeout(Duration::from_secs(20)).send_json(json!({"query": query, "params": params}));
    match r {
        Ok(resp) => resp.into_json::<Value>().map_err(|e| e.to_string()),
        Err(ureq::Error::Status(c, resp)) => Err(format!("{c}: {}", resp.into_string().unwrap_or_default())),
        Err(e) => Err(e.to_string()),
    }
}

/// Neon returns every value as text (raw text output); these read them back
fn vi(v: &Value) -> i64 {
    v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).unwrap_or(0)
}
fn vf(v: &Value) -> f64 {
    v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).unwrap_or(0.0)
}
fn vb(v: &Value) -> bool {
    v.as_bool().unwrap_or_else(|| matches!(v.as_str(), Some("t") | Some("true")))
}
fn vs(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}

fn user_json(u: &User) -> Value {
    let [n, l] = &u.rank;
    json!({"id": u.id, "name": u.name, "email": u.email, "pw": u.pw, "rating": l.rating, "wins": l.wins, "losses": l.losses,
           "draws": l.draws, "nl_rating": n.rating, "nl_wins": n.wins, "nl_losses": n.losses, "nl_draws": n.draws, "banned": u.banned, "ban_reason": u.ban_reason, "created": u.created})
}
fn user_from(v: &Value) -> User {
    User { id: vi(&v["id"]), name: vs(&v["name"]), email: vs(&v["email"]), pw: vs(&v["pw"]),
           rank: [Rank { rating: if v["nl_rating"].is_null() { START_RATING } else { vf(&v["nl_rating"]) }, wins: vi(&v["nl_wins"]), losses: vi(&v["nl_losses"]), draws: vi(&v["nl_draws"]) },
                  Rank { rating: vf(&v["rating"]), wins: vi(&v["wins"]), losses: vi(&v["losses"]), draws: vi(&v["draws"]) }],
           banned: vb(&v["banned"]),
           ban_reason: vs(&v["ban_reason"]), created: vi(&v["created"]) }
}
fn match_json(m: &Match) -> Value {
    json!({"id": m.id, "p0": m.p[0], "p1": m.p[1], "winner": m.winner, "d0": m.delta[0], "d1": m.delta[1], "at": m.at, "voided": m.voided, "how": m.how, "mode": m.mode})
}
fn match_from(v: &Value) -> Match {
    Match { id: vi(&v["id"]), mode: if v["mode"].is_null() { UNRESTRICTED } else { (vi(&v["mode"]) as usize).min(1) }, p: [vi(&v["p0"]), vi(&v["p1"])], winner: vi(&v["winner"]) as i32, delta: [vf(&v["d0"]), vf(&v["d1"])],
            at: vi(&v["at"]), voided: vb(&v["voided"]), how: vs(&v["how"]) }
}

const SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS users (id BIGINT PRIMARY KEY, name TEXT NOT NULL, email TEXT NOT NULL, pw TEXT NOT NULL, rating DOUBLE PRECISION NOT NULL, wins BIGINT NOT NULL, losses BIGINT NOT NULL, draws BIGINT NOT NULL, banned BOOLEAN NOT NULL, ban_reason TEXT NOT NULL, created BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS sessions (hash TEXT PRIMARY KEY, uid BIGINT NOT NULL, expires BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS resets (hash TEXT PRIMARY KEY, uid BIGINT NOT NULL, expires BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS matches (id BIGINT PRIMARY KEY, p0 BIGINT NOT NULL, p1 BIGINT NOT NULL, winner INT NOT NULL, d0 DOUBLE PRECISION NOT NULL, d1 DOUBLE PRECISION NOT NULL, at BIGINT NOT NULL, voided BOOLEAN NOT NULL, how TEXT NOT NULL)",
    // the first ranked ladder allowed every MoN, so the original columns are the unrestricted ladder
    "ALTER TABLE users ADD COLUMN IF NOT EXISTS nl_rating DOUBLE PRECISION NOT NULL DEFAULT 1000, ADD COLUMN IF NOT EXISTS nl_wins BIGINT NOT NULL DEFAULT 0, ADD COLUMN IF NOT EXISTS nl_losses BIGINT NOT NULL DEFAULT 0, ADD COLUMN IF NOT EXISTS nl_draws BIGINT NOT NULL DEFAULT 0",
    "ALTER TABLE matches ADD COLUMN IF NOT EXISTS mode INT NOT NULL DEFAULT 1",
    // IP addresses used to be kept here; delete them from older databases
    "ALTER TABLE users DROP COLUMN IF EXISTS last_ip",
    "DROP TABLE IF EXISTS banned_ips",
    "CREATE TABLE IF NOT EXISTS teams (uid BIGINT PRIMARY KEY, data TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS battle_teams (seq BIGSERIAL PRIMARY KEY, id TEXT NOT NULL UNIQUE, at BIGINT NOT NULL, kind TEXT NOT NULL, p0 BIGINT NOT NULL, p1 BIGINT NOT NULL, winner INT NOT NULL, how TEXT NOT NULL, teams TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS admin_log (at BIGINT NOT NULL, admin TEXT NOT NULL, action TEXT NOT NULL, detail TEXT NOT NULL)",
];

fn op_sql(op: &Op) -> (&'static str, Vec<Value>) {
    match op {
        Op::User(u) => ("INSERT INTO users (id,name,email,pw,rating,wins,losses,draws,banned,ban_reason,created,nl_rating,nl_wins,nl_losses,nl_draws) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15) ON CONFLICT (id) DO UPDATE SET name=$2,email=$3,pw=$4,rating=$5,wins=$6,losses=$7,draws=$8,banned=$9,ban_reason=$10,nl_rating=$12,nl_wins=$13,nl_losses=$14,nl_draws=$15",
                        vec![json!(u.id), json!(u.name), json!(u.email), json!(u.pw), json!(u.rank[1].rating), json!(u.rank[1].wins), json!(u.rank[1].losses), json!(u.rank[1].draws), json!(u.banned), json!(u.ban_reason), json!(u.created),
                             json!(u.rank[0].rating), json!(u.rank[0].wins), json!(u.rank[0].losses), json!(u.rank[0].draws)]),
        Op::DelUser(u) => ("DELETE FROM users WHERE id=$1", vec![json!(u)]),
        Op::DelTeams(u) => ("DELETE FROM teams WHERE uid=$1", vec![json!(u)]),
        Op::Session(h, u, e) => ("INSERT INTO sessions (hash,uid,expires) VALUES ($1,$2,$3) ON CONFLICT (hash) DO NOTHING", vec![json!(h), json!(u), json!(e)]),
        Op::DelSession(h) => ("DELETE FROM sessions WHERE hash=$1", vec![json!(h)]),
        Op::Reset(h, u, e) => ("INSERT INTO resets (hash,uid,expires) VALUES ($1,$2,$3) ON CONFLICT (hash) DO NOTHING", vec![json!(h), json!(u), json!(e)]),
        Op::DelReset(h) => ("DELETE FROM resets WHERE hash=$1", vec![json!(h)]),
        Op::Match(m) => ("INSERT INTO matches (id,p0,p1,winner,d0,d1,at,voided,how,mode) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) ON CONFLICT (id) DO UPDATE SET voided=$8",
                         vec![json!(m.id), json!(m.p[0]), json!(m.p[1]), json!(m.winner), json!(m.delta[0]), json!(m.delta[1]), json!(m.at), json!(m.voided), json!(m.how), json!(m.mode)]),
        Op::Teams(u, t) => ("INSERT INTO teams (uid,data) VALUES ($1,$2) ON CONFLICT (uid) DO UPDATE SET data=$2", vec![json!(u), json!(t)]),
        Op::Battle(b) => ("INSERT INTO battle_teams (id,at,kind,p0,p1,winner,how,teams) VALUES ($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT (id) DO NOTHING",
                          vec![json!(b.id), json!(b.at), json!(b.kind), json!(b.p[0]), json!(b.p[1]), json!(b.winner), json!(b.how), json!(b.teams)]),
        Op::ForgetBattles(u) => ("UPDATE battle_teams SET p0 = CASE WHEN p0=$1 THEN -2 ELSE p0 END, p1 = CASE WHEN p1=$1 THEN -2 ELSE p1 END WHERE p0=$1 OR p1=$1", vec![json!(u)]),
        Op::AdminLog(a, act, d) => ("INSERT INTO admin_log (at,admin,action,detail) VALUES ($1,$2,$3,$4)", vec![json!(now()), json!(a), json!(act), json!(d)]),
    }
}

fn local_snapshot(db: &Db, log: &[Value], battles: &[Value]) -> Value {
    json!({
        "users": db.users.values().map(user_json).collect::<Vec<_>>(),
        "sessions": db.sessions.iter().map(|(h, (u, e))| json!([h, u, e])).collect::<Vec<_>>(),
        "resets": db.resets.iter().map(|(h, (u, e))| json!([h, u, e])).collect::<Vec<_>>(),
        "matches": db.matches.iter().map(match_json).collect::<Vec<_>>(),
        "teams": db.teams.iter().map(|(u, t)| json!([u, t])).collect::<Vec<_>>(),
        "admin_log": log,
        "battle_teams": battles,
    })
}

pub fn init(data_dir: &std::path::Path) {
    let backend = match std::env::var("DATABASE_URL") {
        Ok(url) if !url.is_empty() => {
            // postgresql://user:pass@HOST/db?sslmode=require -> https://HOST/sql
            let host = url.split_once("://").map(|x| x.1).unwrap_or("").rsplit_once('@').map(|x| x.1).unwrap_or("")
                .split(['/', '?', ':']).next().unwrap_or("").to_string();
            if host.is_empty() {
                panic!("DATABASE_URL doesn't look like a postgres connection string");
            }
            eprintln!("accounts: connecting to Neon at {host}");
            Backend::Neon { endpoint: format!("https://{host}/sql"), url }
        }
        _ => Backend::Local(data_dir.join("local_db.json").to_string_lossy().into_owned()),
    };
    let mut db = Db::default();
    let mut log: Vec<Value> = Vec::new();
    let mut battles: Vec<Value> = Vec::new();
    match &backend {
        Backend::Neon { endpoint, url } => {
            eprintln!("accounts: creating tables");
            for q in SCHEMA {
                neon(endpoint, url, q, vec![]).unwrap_or_else(|e| panic!("database setup failed: {e}"));
            }
            let rows = |q: &str| neon(endpoint, url, q, vec![]).unwrap_or_else(|e| panic!("database read failed: {e}"))["rows"].as_array().cloned().unwrap_or_default();
            for r in rows("SELECT * FROM users") {
                let u = user_from(&r);
                db.users.insert(u.id, u);
            }
            for r in rows(&format!("SELECT * FROM sessions WHERE expires > {}", now())) {
                db.sessions.insert(vs(&r["hash"]), (vi(&r["uid"]), vi(&r["expires"])));
            }
            for r in rows(&format!("SELECT * FROM resets WHERE expires > {}", now())) {
                db.resets.insert(vs(&r["hash"]), (vi(&r["uid"]), vi(&r["expires"])));
            }
            for r in rows("SELECT * FROM matches ORDER BY id") {
                db.matches.push(match_from(&r));
            }
            for r in rows("SELECT * FROM teams") {
                db.teams.insert(vi(&r["uid"]), vs(&r["data"]));
            }
            let _ = neon(endpoint, url, &format!("DELETE FROM sessions WHERE expires < {}", now()), vec![]);
            let _ = neon(endpoint, url, &format!("DELETE FROM resets WHERE expires < {}", now()), vec![]);
            println!("accounts: Neon database, {} users", db.users.len());
        }
        Backend::Local(path) => {
            if let Ok(t) = std::fs::read_to_string(path) {
                let v: Value = serde_json::from_str(&t).unwrap_or(Value::Null);
                for u in v["users"].as_array().into_iter().flatten() {
                    let u = user_from(u);
                    db.users.insert(u.id, u);
                }
                for s in v["sessions"].as_array().into_iter().flatten() {
                    if vi(&s[2]) > now() { db.sessions.insert(vs(&s[0]), (vi(&s[1]), vi(&s[2]))); }
                }
                for s in v["resets"].as_array().into_iter().flatten() {
                    if vi(&s[2]) > now() { db.resets.insert(vs(&s[0]), (vi(&s[1]), vi(&s[2]))); }
                }
                db.matches = v["matches"].as_array().into_iter().flatten().map(match_from).collect();
                for t in v["teams"].as_array().into_iter().flatten() {
                    db.teams.insert(vi(&t[0]), vs(&t[1]));
                }
                log = v["admin_log"].as_array().cloned().unwrap_or_default();
                battles = v["battle_teams"].as_array().cloned().unwrap_or_default();
            }
            println!("accounts: local file {path} ({} users) - set DATABASE_URL to use Neon", db.users.len());
        }
    }
    // also past the ids of deleted accounts that still have matches, so a new account never takes over old matches
    db.next_uid = db.users.keys().copied().chain(db.matches.iter().flat_map(|m| m.p)).max().unwrap_or(0);
    db.next_mid = db.matches.iter().map(|m| m.id).max().unwrap_or(0);
    let (tx, rx) = channel::<Op>();
    STORE.set(Store { db: Mutex::new(db), cv: Condvar::new(), tx: Mutex::new(tx) }).ok().expect("init once");
    std::thread::spawn(move || {
        let (mut log, mut battles) = (log, battles);
        let mut saved = 0u32;
        for op in rx {
            match &backend {
                Backend::Neon { endpoint, url } => {
                    // keep the newest KEEP_BATTLES recorded battles, so they can never fill up the database
                    if matches!(op, Op::Battle(_)) {
                        if saved % 200 == 0 {
                            let q = format!("DELETE FROM battle_teams WHERE seq <= (SELECT COALESCE(MAX(seq), 0) FROM battle_teams) - {KEEP_BATTLES}");
                            if let Err(e) = neon(endpoint, url, &q, vec![]) { eprintln!("old battles not removed: {e}"); }
                        }
                        saved += 1;
                    }
                    let (q, p) = op_sql(&op);
                    let mut tries = 0;
                    while let Err(e) = neon(endpoint, url, q, p.clone()) {
                        tries += 1;
                        eprintln!("database write failed (try {tries}): {e}");
                        if tries >= 5 { break; }
                        std::thread::sleep(Duration::from_secs(2 * tries));
                    }
                }
                Backend::Local(path) => {
                    if let Op::AdminLog(a, act, d) = &op {
                        log.push(json!({"at": now(), "admin": a, "action": act, "detail": d}));
                    }
                    if let Op::Battle(b) = &op {
                        battles.push(json!({"seq": battles.len() + 1, "id": b.id, "at": b.at, "kind": b.kind, "p0": b.p[0], "p1": b.p[1],
                                            "winner": b.winner, "how": b.how, "teams": b.teams}));
                    }
                    if let Op::ForgetBattles(u) = &op {
                        for b in battles.iter_mut() {
                            for k in ["p0", "p1"] { if vi(&b[k]) == *u { b[k] = json!(DELETED); } }
                        }
                    }
                    let snap = { let db = store().db.lock().unwrap_or_else(|e| e.into_inner()); local_snapshot(&db, &log, &battles) };
                    let tmp = format!("{path}.tmp");
                    if std::fs::write(&tmp, snap.to_string()).is_ok() {
                        let _ = std::fs::rename(&tmp, path);
                    }
                }
            }
        }
    });
}

/// recorded battles between players (vs AI ones are stored but not listed), newest first, older than `before` (a seq number); at most `limit`
pub fn battles(before: i64, limit: usize) -> Result<Vec<Value>, String> {
    let rows = match std::env::var("DATABASE_URL") {
        Ok(url) if !url.is_empty() => {
            let host = url.split_once("://").map(|x| x.1).unwrap_or("").rsplit_once('@').map(|x| x.1).unwrap_or("")
                .split(['/', '?', ':']).next().unwrap_or("").to_string();
            let v = neon(&format!("https://{host}/sql"), &url, &format!("SELECT * FROM battle_teams WHERE seq < $1 AND p1 <> {AI} ORDER BY seq DESC LIMIT {limit}"), vec![json!(before)])?;
            v["rows"].as_array().cloned().ok_or("the database sent no rows")?
        }
        _ => {
            let path = std::path::Path::new(&std::env::var("MPPVP_DATA").unwrap_or_else(|_| "data/game_data.json".into())).with_file_name("local_db.json");
            let v: Value = std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
            v["battle_teams"].as_array().into_iter().flatten().rev().filter(|b| vi(&b["seq"]) < before && vi(&b["p1"]) != AI).take(limit).cloned().collect()
        }
    };
    Ok(rows.iter().map(|r| json!({"seq": vi(&r["seq"]), "at": vi(&r["at"]), "kind": vs(&r["kind"]), "p0": vi(&r["p0"]), "p1": vi(&r["p1"]), "winner": vi(&r["winner"]),
        "how": vs(&r["how"]), "teams": serde_json::from_str::<Value>(&vs(&r["teams"])).unwrap_or(Value::Null)})).collect())
}

/// the admin log, newest first (Neon: read from the table; local: from the file)
pub fn admin_log() -> Vec<Value> {
    match std::env::var("DATABASE_URL") {
        Ok(url) if !url.is_empty() => {
            let host = url.split_once("://").map(|x| x.1).unwrap_or("").rsplit_once('@').map(|x| x.1).unwrap_or("")
                .split(['/', '?', ':']).next().unwrap_or("").to_string();
            neon(&format!("https://{host}/sql"), &url, "SELECT * FROM admin_log ORDER BY at DESC LIMIT 200", vec![])
                .ok().and_then(|v| v["rows"].as_array().cloned()).unwrap_or_default()
                .iter().map(|r| json!({"at": vi(&r["at"]), "admin": vs(&r["admin"]), "action": vs(&r["action"]), "detail": vs(&r["detail"])})).collect()
        }
        _ => {
            let path = std::path::Path::new(&std::env::var("MPPVP_DATA").unwrap_or_else(|_| "data/game_data.json".into())).with_file_name("local_db.json");
            let v: Value = std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
            let mut l = v["admin_log"].as_array().cloned().unwrap_or_default();
            l.reverse();
            l.truncate(200);
            l
        }
    }
}
