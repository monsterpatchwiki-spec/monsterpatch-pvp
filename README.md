# Monsterpatch PvP (rough version)

Two players battle in the browser using the balance sim's battle engine (game data v0.827).
One room = one battle. No accounts or ladder yet.

## Run it on your PC
```
cargo build --release
target/release/mppvp        (Windows: target\release\mppvp.exe)
```
Open http://localhost:8080. Port: set `PORT`. Data file: `MPPVP_DATA` (default `data/game_data.json`).

## How to play
1. Load a team: IMPORT SQUAD FILE (team builder → EXPORT SQUAD), paste the JSON, or RANDOM TEAM.
   Set each MoN's position (front/back, left/right).
2. CREATE ROOM and send the link/code to your opponent, who presses JOIN ROOM. Or PLAY VS AI.
3. When one of your MoNs is up, click a move; for single-target moves click the glowing target.

Rules come straight from the sim engine: turn meter order, front/back cover (back MoNs can only be
picked when nothing stands in front), cooldowns, passives, items, tokens. Everyone is level 100.
Only fully evolved MoNs are in the battle data. CHAMPION RING is blocked.

## Put it online free (Render)
1. Push this folder to a GitHub repo.
2. render.com → New → Web Service → pick the repo → Runtime: Docker → Instance type: Free.
3. Deploy. Render gives you a URL like https://monsterpatch-pvp.onrender.com — share that.
The free tier sleeps after ~15 minutes idle (first visit then takes ~30-60 s to wake). Rooms live in
memory, so a restart or sleep ends battles in progress.

## Files
- `src/main.rs` — HTTP server, rooms, team import, hidden-information views
- `src/engine.rs`, `src/data.rs` — copy of the sim engine (look-ahead AI) with PvP stepping added
  (`pvp_next` / `pvp_act`) and `compile_custom` for team-builder builds
- `web/` — the client (index.html, app.js, style.css) and sprites from the team builder

## Battle background and attack effects
- `web/assets/battle_bg.png` — the game's battle background (440x340 at 3x). Your team stands on the
  left rings, the opponent's on the right; the rings nearer the middle are the front row.
- `web/fx/<MOVE>.png` — each move's battle-effect frames straight from the game (MoveScriptableObject
  `sprites`, 6-10 frames per move), with `web/fx/fx.json` (frame count and size). Re-export after a game
  update: `python tools/export_fx.py web/fx` (needs UnityPy, Pillow and the schema.json /
  game_data_dump.py in `Downloads/folder 2`).
