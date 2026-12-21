# Monsterpatch PvP

Monsterpatch battles in the browser, using the balance sim's battle engine (game data v0.828).
Live site: https://monsterpatchpvp.com

## Tabs
- **RANKED** — two modes, each with its own queue, rating and leaderboard: RESTRICTED (no Raivern, Wrathalisk or Lycana) and
  UNRESTRICTED (every MoN). Log in, pick a mode, press FIND MATCH and you're paired with someone near your rating (no room code).
  Elo rating (start 1000, K=32). Each move has a 45-second clock; running out of time loses.
- **FRIENDLY** — CREATE ROOM and send the code/link; your friend presses JOIN ROOM. Not rated.
- **PRACTICE** — pick the AI: PRINCESS AI (the sim's, plans ahead) or GAME AI (the one Monsterpatch's bosses use, v0.828).
  Then pick its team: RANDOM TEAM or SIM TEAM (one of the sim's top 100). Any mix works.
- **TEAM BUILDER** — build teams right on the page (see "Team rules"). Import/export squad JSON,
  copy, rename, random team. Edits are kept only when you press SAVE TEAM. Logged in, your teams are saved to your account and load on any device;
  as a guest they're kept in this browser and added to your account the first time you log in.
- **LEADERBOARD** — live top 100 for each ranked mode, your rank, players online and in the queue.
- **ACCOUNT** — sign up (username, password, email for password resets), log in, change password, delete the account.
- **ADMIN** — only for the admin account (see "Admin").

## Battle rules
Straight from the sim engine: turn meter order, front/back cover (back MoNs can only be targeted when
nothing stands in front), cooldowns, passives, items, tokens, shields. Everyone is level 100. Only fully
evolved MoNs. CHAMPION RING is blocked. Slots: 1/3 back, 2/4 front; 1/2 top row, 3/4 bottom row.
A random check of 300 battles gave identical results to the sim. `cargo test` checks the v0.829 rules one by one.

## Team rules (same as the sim)
- The starting move, plus one pick from each level-up row (move, stat or passive rows).
- One starting passive: the MoN's own, or one bred passive from the sim's pool (`data/starter_pool.json`).
  BUSHIDO and BRUISER can only be bred onto front MoNs.
- Up to 4 equipped moves, all from moves the build learned.
- Stat growth has to fit the stat rows. The server checks every team when you play.

## Admin
List admin usernames in `data/admins.txt` (one per line; `ADMIN_USERS` also works). Only an account that already exists when the server starts becomes
admin (locked to the account, so nobody can take the name later): sign up first, then add the name and redeploy
(then redeploy). The admin page asks for your password again and locks after 30 unused minutes. Admin tools: search players, see their matches, ban/unban (with reason,
bans end their sessions), delete an account for good (its past matches stay), reset or set rating, void one match or all of a player's
matches. Every admin action is logged. Both teams of every battle (ranked, friendly, vs AI) are recorded when it ends, with all
build choices and final stats; the admin page shows the latest and downloads them all as CSV or JSON, leaving out vs AI battles. Guests are not
named, and deleting an account takes its name off its battles.

## Security
Argon2id passwords (common ones refused); one-use reset links, cancelled by a password change; random session tokens stored hashed; HttpOnly SameSite=Strict cookies (Secure on
HTTPS); POSTs need the `X-MP` header and a matching Origin; strict security headers and CSP; request size,
rate and per-visitor connection limits (IP addresses are never stored or shown: the limits use a scrambled
key kept in memory only); room tokens checked in constant time; the container runs as a
non-root user.

## Settings (Render → Environment)
| Variable | What it does |
|---|---|
| `DATABASE_URL` | Neon Postgres connection string. Without it, accounts are kept in `data/local_db.json`, which Render wipes on every restart. |
| `ADMIN_USERS` | Optional extra admin username(s), comma separated (main list: `data/admins.txt`). |
| `BREVO_API_KEY`, `MAIL_FROM` | Optional: send password-reset emails through Brevo. |
| `PORT` | Port (Render sets it). |
| `MPPVP_DATA` | Game data file (default `data/game_data.json`). |

## Run it on your PC
```
cargo build --release
target/release/mppvp        (Windows: target\release\mppvp.exe)
```
Open http://localhost:8080.

## Deploy (Render)
Docker web service on the free tier. Push the repo, then in Render use Manual Deploy → Deploy latest
commit. The free tier sleeps after ~15 minutes idle (the first visit then takes ~30-60 s to wake).
Battles live in memory, so a restart or sleep ends battles in progress; accounts, ratings and saved
teams are kept in the database.

## Files
- `src/main.rs` — HTTP server, routes, rooms, ranked queue and clock, team checks, admin API
- `src/ws.rs` — WebSocket push (`/ws`): the page subscribes to its battle, the ranked queue and the leaderboard, and the server pushes each as it changes (same JSON as `/api/state`, `/api/queue`, `/api/leaderboard`, which stay as the fallback if the socket can't connect). Moves and other actions are still POSTs.
- `src/accounts.rs` — accounts, sessions, ratings, matches, bans, saved teams, storage (Neon or local file)
- `src/engine.rs`, `src/data.rs` — copy of the sim engine with PvP stepping (`pvp_next` / `pvp_act`)
  and `compile_custom` for team-builder builds
- `web/` — the client: index.html, app.js (battle), builder.js (team builder), lobby.js (tabs,
  accounts, queue, leaderboard, admin), style.css, sprites

## Battle background and attack effects
- `web/assets/battle_bg.png` — the game's battle background. Your team stands on the left rings, the
  opponent's on the right; the rings nearer the middle are the front row.
- `web/fx/<MOVE>.png` — each move's battle-effect frames from the game, with `web/fx/fx.json`.
  Re-export after a game update: `python tools/export_fx.py web/fx` (needs UnityPy, Pillow and the
  schema.json / game_data_dump.py in `Downloads/folder 2`).

## Practice vs AI teams
RESTRICTED (no legendaries on either team) and UNRESTRICTED each have their own pool in `web/ai_teams.json`. Refresh it from a finished sim with
`python tools/export_ai_teams.py <rust_sim folder> <run tag> "<note>"`; every build is checked against `data/game_data.json`.
