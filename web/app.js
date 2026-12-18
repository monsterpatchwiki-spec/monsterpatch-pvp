// Monsterpatch PvP client: lobby, team import, battle board with animations.
'use strict';
const $ = id => document.getElementById(id);
const HOUSE_COLOR = { Fireborn: '#d15c62', Atlantian: '#4b689f', Overgrowth: '#A2BA9C', Whimsical: '#d8bc6a', Nightwatch: '#874185', Mystic: '#DE9996', Dragoon: '#342420', Ironclad: '#808a91', Brawler: '#89514E', Normal: '#eadfc1' };
const HOUSE_ICON = { Fireborn: 1, Atlantian: 2, Overgrowth: 3, Whimsical: 4, Nightwatch: 5, Brawler: 6, Dragoon: 7, Mystic: 8, Ironclad: 9 };
// moveShade.png slice per house (same order as the game's house sheet); 9 = grey (on cooldown), 10 = cream
const SHADE = { Fireborn: 0, Atlantian: 1, Overgrowth: 2, Whimsical: 3, Nightwatch: 4, Brawler: 5, Dragoon: 6, Mystic: 7, Ironclad: 8, Normal: 10 };
const DARK = new Set(['Fireborn', 'Nightwatch', 'Atlantian', 'Dragoon', 'Brawler', 'Ironclad']);
// slots 1/3 are the back rings, 2/4 the front; 1/2 the top row, 3/4 the bottom row
const SLOT_NAME = { 1: 'Top back', 2: 'Top front', 3: 'Bottom back', 4: 'Bottom front' };
const DEFAULT_SLOTS = [1, 2, 3, 4];
const STATS = ['HP', 'ATK', 'MAG', 'DEF', 'RES', 'SPD'];

let DEX = null;
let team = JSON.parse(localStorage.getItem('mppvp_team') || 'null');
let sess = null;          // {room, token, side}
let state = null;         // latest rendered state
let queue = [];           // events still to animate
let busy = false;
let need = null;          // move request from the server (latest)
let seen = 0, ver = 0, over = null, players = [null, null];
let pickMove = null;

// ------------------------------------------------------------------ helpers
const sleep = ms => new Promise(r => setTimeout(r, ms));
// catching up (page reload / many queued events): skip the waits
const wait = ms => sleep(queue.length > 6 ? 0 : ms);
const esc = s => String(s ?? '').replace(/[&<>"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
async function api(path, body) {
  const r = await fetch(path, body ? { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) } : {});
  const j = await r.json();
  if (j.error) throw new Error(j.error);
  return j;
}
function houseIcons(hs) { return (hs || []).map(h => HOUSE_ICON[h] ? `<img src="assets/House_${HOUSE_ICON[h]}.png" title="${h}">` : '').join(''); }
function moveInfo(name) {
  const m = DEX && DEX.moves[name];
  if (!m) return name;
  const pw = m.type === 'Damage' ? `${m.power}${m.trigger > 1 ? ' x' + m.trigger : ''} ${m.scale}` : `${m.type} ${m.power}`;
  return `<b>${esc(name)}</b> · ${m.house} · ${m.pm === 'P' ? 'Physical' : 'Magic'}<br>${pw} · ${m.target}${m.cd ? ' · CD ' + m.cd : ''}${m.tag ? ' · ' + esc(m.tag) : ''}${m.effect ? '<br>' + esc(m.effect) : ''}`;
}
function passiveInfo(n) { const d = DEX && DEX.passives[n]; return `<b>${esc(n)}</b><br>${esc(typeof d === 'string' ? d : (d && d.description) || '')}`; }
function itemInfo(n) { const d = DEX && DEX.items[n]; return `<b>${esc(n)}</b><br>${esc(d ? d.description : '')}`; }
function showTip(e, html) { const t = $('tip'); t.innerHTML = html; t.classList.remove('hidden'); t.style.left = Math.min(e.clientX + 14, innerWidth - 340) + 'px'; t.style.top = (e.clientY + 14) + 'px'; }
function hideTip() { $('tip').classList.add('hidden'); }
document.addEventListener('mousemove', e => { const el = e.target.closest('[data-tip]'); if (el) showTip(e, el.dataset.tip); else hideTip(); });

// ------------------------------------------------------------------ lobby
function entryOf(slot) {
  if (!DEX || !slot.mon) return null;
  const name = slot.mon.replace(/^\S*\d\S*\s+/, '').trim();
  const key = slot.sparkle ? `${name} (Sparkly)` : name;
  return DEX.entries.find(e => e.key === key) || null;
}
function renderTeam() {
  const v = $('teamView');
  if (!team || !team.length) { v.innerHTML = '<p class="note">No team loaded yet.</p>'; return; }
  v.innerHTML = team.filter(s => s.mon).map((s, i) => {
    const e = entryOf(s);
    const sprite = e ? e.sprite : '';
    const slotSel = `<select data-i="${i}" class="slotSel">${[1, 2, 3, 4].map(x => `<option value="${x}" ${(s.slot || DEFAULT_SLOTS[i]) == x ? 'selected' : ''}>${SLOT_NAME[x]}</option>`).join('')}</select>`;
    return `<div class="tcard" style="order:${s.slot || DEFAULT_SLOTS[i]}"><div><img src="${sprite}" alt=""></div><div>
      <b>${esc(e ? e.key : s.mon)}</b> <span class="houses">${e ? houseIcons(e.houses) : ''}</span>${e ? '' : ' <span class="msg">not in battle data</span>'}
      <div class="chips">${(s.moves || []).filter(Boolean).map(m => `<span class="chip" data-tip="${esc(moveInfo(m))}">${esc(m)}</span>`).join('')}</div>
      <div class="chips">${(s.passives || []).filter(Boolean).map(p => `<span class="chip" data-tip="${esc(passiveInfo(p))}">${esc(p)}</span>`).join('')}</div>
      <div class="chips">${s.item ? `<span class="chip" data-tip="${esc(itemInfo(s.item))}">🎒 ${esc(s.item)}</span>` : ''}${s.vibe && !s.vibe.startsWith('BST') ? `<span class="chip">${esc(s.vibe)}</span>` : ''}</div>
      <div class="row">Position ${slotSel}</div></div></div>`;
  }).join('');
  v.querySelectorAll('.slotSel').forEach(sel => sel.onchange = () => {
    const i = +sel.dataset.i, x = +sel.value;
    const live = team.filter(s => s.mon);
    const cur = live.map((s, k) => s.slot || DEFAULT_SLOTS[k]);
    const other = cur.indexOf(x);
    if (other >= 0 && other !== i) live[other].slot = cur[i];
    live[i].slot = x;
    saveTeam(); renderTeam();
  });
}
function saveTeam() { localStorage.setItem('mppvp_team', JSON.stringify(team)); }
function pick(a) { return a[Math.floor(Math.random() * a.length)]; }
function randomMon(e) {
  const g = e.growth;
  const passives = [pick(g.startPassives)];
  const growth = { HP: 0, ATK: 0, MAG: 0, DEF: 0, RES: 0, SPD: 0 };
  const pool = [g.startingMove];
  for (const r of g.rows) {
    const opts = r.secret ? [...r.options, r.secret] : r.options;
    if (r.kind === 'passive') passives.push(pick(opts));
    else if (r.kind === 'stat') growth[pick(r.options)]++;
    else pool.push(...opts);
  }
  const uniq = [...new Set(pool)];
  const dmg = uniq.filter(m => DEX.moves[m] && DEX.moves[m].type === 'Damage').sort(() => Math.random() - .5);
  const rest = uniq.filter(m => !dmg.includes(m)).sort(() => Math.random() - .5);
  const moves = [...dmg.slice(0, 3), ...rest.slice(0, 1)];
  for (const m of [...dmg.slice(3), ...rest.slice(1)]) if (moves.length < 4) moves.push(m);
  const items = Object.entries(DEX.items).filter(([k, v]) => v.category === 'combat').map(([k]) => k);
  const vibe = pick(DEX.vibes);
  const stats = {};
  STATS.forEach(s => stats[s] = { grade: 'S', growth: String(growth[s]) });
  return { nickname: '', level: 100, sparkle: e.sparkly, mon: e.builderName, item: pick(items), vibe: `${vibe.name} (${vibe.up}+/${vibe.down}-)`, moves, passives: [...new Set(passives)], stats };
}
function randomTeam() {
  const es = [...DEX.entries].sort(() => Math.random() - .5).slice(0, 4);
  return es.map(randomMon);
}

function lobbyMsg(t) { $('lobbyMsg').textContent = t || ''; }
$('btnImport').onclick = () => {
  const inp = document.createElement('input');
  inp.type = 'file'; inp.accept = 'application/json,.json';
  inp.onchange = () => { const f = inp.files[0]; if (!f) return; f.text().then(t => loadSquadText(t)); };
  inp.click();
};
$('btnPaste').onclick = () => {
  const b = $('pasteBox');
  if (b.classList.contains('hidden')) { b.classList.remove('hidden'); b.focus(); return; }
  if (b.value.trim()) loadSquadText(b.value);
  b.classList.add('hidden');
};
function loadSquadText(t) {
  try { const s = JSON.parse(t); if (!Array.isArray(s)) throw 0; team = s; saveTeam(); renderTeam(); lobbyMsg(''); }
  catch { lobbyMsg('That is not a team builder squad file.'); }
}
$('btnRandom').onclick = () => { team = randomTeam(); saveTeam(); renderTeam(); };
$('pname').value = localStorage.getItem('mppvp_name') || '';
$('pname').oninput = () => localStorage.setItem('mppvp_name', $('pname').value);
function teamOut() { return (team || []).filter(s => s.mon).map((s, i) => ({ ...s, slot: s.slot || DEFAULT_SLOTS[i] })); }

$('btnCreate').onclick = async () => {
  try {
    const r = await api('/api/create', { name: $('pname').value || 'Player 1', team: teamOut() });
    enterRoom(r);
    $('waitBox').classList.remove('hidden');
    $('waitCode').textContent = r.room;
    $('shareLink').value = `${location.origin}${location.pathname}?room=${r.room}`;
  } catch (e) { lobbyMsg(e.message); }
};
$('btnAI').onclick = async () => {
  try { enterRoom(await api('/api/create', { name: $('pname').value || 'Player 1', team: teamOut(), vsai: true, aiTeam: randomTeam() })); }
  catch (e) { lobbyMsg(e.message); }
};
$('btnJoin').onclick = async () => {
  try { enterRoom(await api('/api/join', { room: $('joinCode').value.trim().toUpperCase(), name: $('pname').value || 'Player 2', team: teamOut() })); }
  catch (e) { lobbyMsg(e.message); }
};
$('btnCopy').onclick = () => { navigator.clipboard.writeText($('shareLink').value); $('btnCopy').textContent = 'COPIED'; };
// leaving a finished battle: forget the saved session first, or boot would resume straight back into the room
$('btnLobby').onclick = () => { sessionStorage.removeItem('mppvp_sess'); location.href = location.pathname; };
$('btnForfeit').onclick = async () => { if (sess && confirm('Forfeit this battle?')) await api('/api/forfeit', { room: sess.room, token: sess.token }).catch(() => { }); };
$('btnCancel').onclick = () => { pickMove = null; renderActions(); };

function enterRoom(r) {
  sess = { room: r.room, token: r.token, side: r.side };
  sessionStorage.setItem('mppvp_sess', JSON.stringify(sess));
  $('roomTag').textContent = `ROOM ${r.room}`; $('roomTag').classList.remove('hidden');
  lobbyMsg('');
  poll();
}

// ------------------------------------------------------------------ polling
async function poll() {
  while (sess) {
    let r;
    try { r = await api(`/api/state?room=${sess.room}&token=${sess.token}&v=${ver}&since=${seen}`); }
    catch (e) { if (/no such room|not a player/.test(e.message)) { sessionStorage.removeItem('mppvp_sess'); lobbyMsg('That room is gone.'); sess = null; return; } await sleep(1500); continue; }
    ver = r.v; players = r.players; over = r.over;
    if (r.started && $('battle').classList.contains('hidden')) showBattle();
    if (r.events.length) { seen += r.events.length; queue.push(...r.events); }
    need = r.need;
    runQueue();
  }
}

// ------------------------------------------------------------------ battle board
const me = () => sess.side;
function showBattle() {
  $('lobby').classList.add('hidden');
  $('battle').classList.remove('hidden');
  $('nameMe').textContent = players[me()] || 'You';
  $('nameFoe').textContent = players[1 - me()] || 'Opponent';
}
// ring centres on the battle background (1320 x 1020 = the game's 440 x 340 at 3x).
// Your team stands on the left rings, the opponent's on the right; front = the rings nearer the middle.
// lane A (slots 1/2) is the upper row of rings, lane B (slots 3/4) the lower row.
const RING = {
  me:  { 2: [570, 518], 1: [420, 518], 4: [510, 568], 3: [360, 568] },
  foe: { 2: [750, 518], 1: [900, 518], 4: [810, 568], 3: [960, 568] },
};
let FX = {};
const CROP = 240; // empty sky cut from the top of the 1020 px background
// rows of the 1020 px background shown in the field: CROP from the top, BOTTOM_CUT from the bottom (fitArena)
let BOTTOM_CUT = 0;
function pos(m) {
  const [x, y] = RING[m.side === me() ? 'me' : 'foe'][m.slot];
  return { left: (x / 13.2) + '%', top: ((y - CROP + 6) / ((1020 - CROP - BOTTOM_CUT) / 100)) + '%', zIndex: String(y) };
}
/// fit the battle image to the cards: the cards sit on the green strip (at most its top 307 rows), and any green
/// left under them is cut off the bottom of the image instead of showing as an empty band
const HUD_MAX_ROWS = 307;
function fitArena() {
  const f = $('field'), hz = document.querySelector('.hudzone');
  if (!f || !hz || !f.clientWidth) return;
  const s = f.clientWidth / 1320, h = hz.offsetHeight;
  const rows = Math.max(0, (h - 4) / s);
  const cut = rows >= HUD_MAX_ROWS ? 0 : Math.round(HUD_MAX_ROWS - rows);
  hz.style.marginTop = (rows >= HUD_MAX_ROWS ? -(HUD_MAX_ROWS * s + 4) : -h) + 'px';
  if (cut === BOTTOM_CUT && f.dataset.fit) return;
  BOTTOM_CUT = cut; f.dataset.fit = '1';
  f.style.aspectRatio = `1320 / ${1020 - CROP - cut}`;
  f.style.backgroundPosition = `0 ${CROP / (CROP + cut) * 100}%`;
  if (state) state.mons.forEach(m => { const el = monEl(m.i); if (el) Object.assign(el.style, pos(m)); });
}
new ResizeObserver(fitArena).observe(document.querySelector('.center') || document.body);
setTimeout(() => { const hz = document.querySelector('.hudzone'); if (hz) new ResizeObserver(fitArena).observe(hz); }, 0);
// one native game pixel in screen px (the background is 440 native px wide)
function unit() { return $('field').clientWidth / 440; }
// the game's battle sprite sheets (mons/<id>_<n|s>.png): 4 x 3 frames; 0-3 idle, 4 hit flash, 5 hurt, 6-7 attack
let MONS = {};
function sheetOf(m) {
  const e = DEX.entries.find(x => x.key === m.key);
  return e && MONS[e.id] ? { url: `mons/${e.id}_${e.sparkly ? 's' : 'n'}.png`, ...MONS[e.id] } : null;
}
function sizeSprite(sp) {
  const sh = sp._sheet, u = unit();
  if (!sh) return;
  sp.style.width = (sh.fw * u) + 'px';
  sp.style.height = (sh.fh * u) + 'px';
}
function setFrame(sp, f) { sp.style.backgroundPosition = `${(f % 4) / 3 * 100}% ${Math.floor(f / 4) / 2 * 100}%`; }
/// play a pose (frame list) on mon i, then go back to idle
function pose(i, frames, ms) {
  const sp = monEl(i) && monEl(i).querySelector('.sprite'); if (!sp) return;
  sp._pose = frames; sp._poseEnd = performance.now() + ms;
}
let tick = 0, lastTick = 0;
(function loop(now) {
  requestAnimationFrame(loop);
  if (now - lastTick < 100) return;
  lastTick = now; tick++;
  document.querySelectorAll('.mon .sprite').forEach((sp, k) => {
    if (!sp._sheet) return;
    if (sp._pose && performance.now() < sp._poseEnd) { setFrame(sp, sp._pose[tick % sp._pose.length]); return; }
    sp._pose = null;
    setFrame(sp, sp.parentElement.classList.contains('fainted') ? 5 : (Math.floor(tick / 3) + k) % 4); // 0.3 s per idle frame (the game's DexIdleFrameTime)
  });
})(0);
const BUFF_ORDER = ['REGEN', 'ATK UP', 'MAG UP', 'DEF UP', 'RES UP', 'HASTE', 'EVADE', 'INVINCIBLE', 'HEXPROOF'];
const DEBUFF_ORDER = ['POISON', 'BURN', 'ATK BREAK', 'MAG BREAK', 'DEF BREAK', 'RES BREAK', 'SLOW', 'STUN', 'SILENCE', 'NOHEAL', 'BLIND'];
const TOKEN_ORDER = ['SUNLIGHT', 'LEAF', 'DARKNESS', 'SHELL'];
const ICON = 18 / 14;
function statusIcon(name, turns, buff) {
  let k = (buff ? BUFF_ORDER : DEBUFF_ORDER).indexOf(name), col, row;
  if (k < 0) return `<span class="si-txt">${esc(name)} ${turns}</span>`;
  if (buff) { col = k + 1; row = 0; } else if (k < 9) { col = k + 1; row = 2; } else { col = k - 9; row = 3; }
  return `<span class="si" data-tip="${esc(name)}: ${turns} turn${turns === 1 ? '' : 's'}"><i style="background-position:${-col * 14 * ICON}px ${-row * 14 * ICON}px"></i><b>${turns}</b></span>`;
}
function tokenIcon(name, n) {
  const k = TOKEN_ORDER.indexOf(name);
  return `<span class="tk" data-tip="${esc(name)}: ${n}"><i style="background-position:${-k * 24}px 0"></i><b>×${n}</b></span>`;
}
function hpColor(p) { return p > 50 ? 'var(--green)' : p > 20 ? '#e0b43c' : 'var(--red)'; }
function monEl(i) { return document.querySelector(`.mon[data-i="${i}"]`); }
function hudEl(i) { return document.querySelector(`.hud[data-i="${i}"]`); }
function renderMon(m) {
  let el = monEl(m.i), hud = hudEl(m.i);
  const mine = m.side === me();
  if (!el) {
    el = document.createElement('div');
    el.className = 'mon ' + (mine ? 'mine' : 'foe');
    el.dataset.i = m.i;
    el.innerHTML = `<div class="mini"><div class="hp"></div><div class="sh"></div></div><div class="sprite"></div>`;
    const sp = el.querySelector('.sprite');
    sp._sheet = sheetOf(m);
    if (sp._sheet) { sp.style.backgroundImage = `url("${sp._sheet.url}")`; sizeSprite(sp); setFrame(sp, 0); }
    el.addEventListener('click', () => onMonClick(m.i));
    $('field').appendChild(el);
    hud = document.createElement('div');
    hud.className = 'hud';
    hud.dataset.i = m.i;
    hud.innerHTML = `<div class="top"><span class="houses">${houseIcons(m.houses)}</span><span class="nm"></span><span class="hptext"></span></div>
      <div class="bar"><div class="hp"></div><div class="sh"></div><div class="meter"><div></div></div></div><div class="status"></div>`;
    hud.addEventListener('click', () => onMonClick(m.i));
    $(mine ? 'hudMe' : 'hudFoe').appendChild(hud);
  }
  Object.assign(el.style, pos(m));
  // HUD order follows the rings: front row first, then back row
  hud.style.order = String((mine ? { 1: 0, 2: 1, 3: 2, 4: 3 } : { 2: 0, 1: 1, 4: 2, 3: 3 })[m.slot]);
  for (const x of [el, hud]) x.classList.toggle('fainted', !m.alive);
  hud.querySelector('.nm').textContent = m.name;
  const p = Math.max(0, m.pct);
  for (const hp of [el.querySelector('.hp'), hud.querySelector('.hp')]) { hp.style.transform = `scaleX(${p / 100})`; hp.style.backgroundColor = hpColor(p); }
  for (const sh of [el.querySelector('.sh'), hud.querySelector('.sh')]) sh.style.transform = `scaleX(${Math.min(100, m.shieldPct) / 100})`;
  hud.querySelector('.hptext').textContent = (mine ? `${m.hp}/${m.maxhp}` : `${m.pct}%`) + (m.shieldPct > 0 ? (mine ? ` +${m.shield}` : ` +${m.shieldPct}%`) : '');
  hud.querySelector('.meter div').style.transform = `scaleX(${Math.min(100, m.meter) / 100})`;
  hud.querySelector('.status').innerHTML = m.buffs.map(([n, d]) => statusIcon(n, d, true)).join('') + m.debuffs.map(([n, d]) => statusIcon(n, d, false)).join('');
  const tip = [`<b>${esc(m.key)}</b> (${SLOT_NAME[m.slot]})`, m.houses.join(' / ')];
  if (m.stats) tip.push(STATS.map((s, k) => `${s} ${m.stats[k]}`).join(' · '));
  if (m.moves.length) tip.push('Moves: ' + m.moves.map(x => esc(x.name) + (x.cd > 0 ? ` (cd ${x.cd})` : '')).join(', '));
  if (m.passives.length) tip.push('Passives: ' + m.passives.map(esc).join(', '));
  if (m.item) tip.push('Item: ' + esc(m.item));
  if (!mine) tip.push('<i>Only what has been revealed is shown.</i>');
  hud.dataset.tip = el.dataset.tip = tip.join('<br>');
}
/// play a move's battle effect (the game's own frames, fx/<MOVE>.png) over mon i
const FX_MS = 55;
function playFx(move, i, delay = 0) {
  const f = FX[move], el = monEl(i);
  if (!f || !f.frames || !el) return;
  setTimeout(() => {
    const u = unit(), img = el.querySelector('.sprite');
    const d = document.createElement('div');
    d.className = 'fx';
    const w = f.w * u, h = f.h * u;
    Object.assign(d.style, {
      width: w + 'px', height: h + 'px', left: el.offsetLeft + 'px',
      top: (el.offsetTop - (img ? img.offsetHeight / 2 : 0)) + 'px',
      backgroundImage: `url("fx/${move.replace(/ /g, '_')}.png")`, backgroundSize: `${f.frames * 100}% 100%`,
    });
    if (el.classList.contains('foe')) d.style.transform = 'translate(-50%, -50%) scaleX(-1)';
    $('field').appendChild(d);
    const t0 = performance.now();
    const step = now => {
      const k = Math.floor((now - t0) / FX_MS);
      if (k >= f.frames) { d.remove(); return; }
      d.style.backgroundPosition = `${f.frames > 1 ? (k / (f.frames - 1)) * 100 : 0}% 0`;
      requestAnimationFrame(step);
    };
    d.style.backgroundPosition = '0 0';
    requestAnimationFrame(step);
  }, delay);
}
function renderState(s) {
  state = s;
  s.mons.forEach(renderMon);
  const tok = side => s.tokens[side].filter(([, n]) => n > 0).map(([n, c]) => tokenIcon(n, c)).join('') || '<span class="note">no tokens</span>';
  $('tokMe').innerHTML = tok(me());
  $('tokFoe').innerHTML = tok(1 - me());
}
function setActive(i) { document.querySelectorAll('.mon, .hud').forEach(e => e.classList.toggle('active', +e.dataset.i === i)); }
function floatText(i, text, cls, delay = 0) {
  const el = monEl(i); if (!el) return;
  setTimeout(() => { const f = document.createElement('div'); f.className = 'float ' + cls; f.textContent = text; el.appendChild(f); setTimeout(() => f.remove(), 1400); }, delay);
}
async function banner(text, ms = 900) { if (queue.length > 6) return; const b = $('banner'); b.textContent = text; b.classList.add('show'); await sleep(ms); b.classList.remove('show'); }
function anim(i, cls) { const el = cls === 'hit' ? (monEl(i) && monEl(i).querySelector('.sprite')) : monEl(i); if (!el) return; el.classList.remove(cls); void el.offsetWidth; el.classList.add(cls); setTimeout(() => el.classList.remove(cls), 600); }
function logLine(html, cls = '') { const l = $('log'); const d = document.createElement('div'); if (cls) d.className = cls; d.innerHTML = html; l.appendChild(d); l.scrollTop = l.scrollHeight; }
const owner = m => m.side === me() ? 'Your' : "Foe's";

/// animate the differences between two states; returns true if anything changed
function showDiffs(prev, next) {
  let any = false;
  next.mons.forEach((m, i) => {
    const o = prev && prev.mons[i]; if (!o) return;
    const mine = m.side === me();
    // exact numbers for both sides (hpRaw / shieldRaw); the foe's HP still shows as % on its card
    const dv = (m.hpRaw ?? m.hp) - (o.hpRaw ?? o.hp);
    const ds = (m.shieldRaw ?? m.shield) - (o.shieldRaw ?? o.shield);
    const pctOf = x => mine ? '' : ` (${Math.round(Math.abs(x) * 1000 / (m.maxhpRaw || 1)) / 10}%)`;
    let k = 0;
    if (dv < 0 || (ds < 0 && dv === 0)) { anim(i, 'hit'); pose(i, [4, 5], 300); }
    if (ds < 0) { floatText(i, `${ds}`, 'shield', 0); logLine(`${owner(m)} ${esc(m.name)}'s shield took <b>${-ds}</b> damage.`); any = true; k++; }
    if (dv < 0) { floatText(i, `${dv}`, 'dmg', 220 * k++); logLine(`${owner(m)} ${esc(m.name)} took <b>${-dv}</b> damage${pctOf(dv)}.`); any = true; }
    if (dv > 0) { floatText(i, `+${dv}`, 'heal', 220 * k++); logLine(`${owner(m)} ${esc(m.name)} healed <b>${dv}</b> HP${pctOf(dv)}.`); any = true; }
    if (ds > 0) { floatText(i, `+${ds} shield`, 'shield', 220 * k++); logLine(`${owner(m)} ${esc(m.name)} gained <b>${ds}</b> shield.`); any = true; }
    const oldB = new Set(o.buffs.map(x => x[0])), oldD = new Set(o.debuffs.map(x => x[0]));
    for (const [n] of m.buffs) if (!oldB.has(n)) { floatText(i, '▲ ' + n, 'st', 250 * k++); logLine(`${owner(m)} ${esc(m.name)} gained ${n}.`); any = true; }
    for (const [n] of m.debuffs) if (!oldD.has(n)) { floatText(i, '▼ ' + n, 'st', 250 * k++); logLine(`${owner(m)} ${esc(m.name)} got ${n}.`); any = true; }
    if (o.alive && !m.alive) { logLine(`<b>${owner(m)} ${esc(m.name)} fainted!</b>`); any = true; }
    if (o.slot !== m.slot) { logLine(`${owner(m)} ${esc(m.name)} moved to ${SLOT_NAME[m.slot].toLowerCase()}.`); any = true; }
  });
  for (const side of [0, 1]) next.tokens[side].forEach(([n, c], k) => {
    const d = c - prev.tokens[side][k][1];
    if (d) { logLine(`${side === me() ? 'Your' : "Foe's"} side ${d > 0 ? 'gained' : 'lost'} ${Math.abs(d)} ${n}.`); any = true; }
  });
  return any;
}

async function runQueue() {
  if (busy) return;
  busy = true;
  renderActions();
  while (queue.length) {
    const ev = queue.shift();
    const info = ev.info, next = ev.state;
    const prev = state;
    if (info.t === 'start') {
      renderState(next);
      logLine('Battle start!', 't');
      if (prev) showDiffs(prev, next);
      await banner('BATTLE START!', 650);
      continue;
    }
    const actor = next.mons[info.actor];
    if (info.t === 'turn') {
      setActive(info.actor);
      logLine(`Turn ${next.turn}: ${owner(actor)} ${esc(actor.name)}`, 't');
      const ch = showDiffs(prev, next);
      renderState(next);
      await wait(ch ? 380 : 60);
    } else if (info.t === 'skip') {
      setActive(info.actor);
      const why = { stunned: 'is stunned!', 'no move': 'has no move ready.', fainted: 'fainted!' }[info.why] || info.why;
      logLine(`Turn ${next.turn}: ${owner(actor)} ${esc(actor.name)} ${why}`, 't');
      showDiffs(prev, next);
      renderState(next);
      await banner(`${actor.name} ${why}`, 500);
    } else if (info.t === 'move') {
      setActive(info.actor);
      const tg = info.target != null ? next.mons[info.target] : null;
      logLine(`${owner(actor)} ${esc(actor.name)} used <b data-tip="${esc(moveInfo(info.move))}">${esc(info.move)}</b>${tg ? ` on ${tg.side === actor.side ? (tg.i === actor.i ? 'itself' : esc(tg.name)) : esc(tg.name)}` : ''}.`);
      banner(`${actor.name} used ${info.move}!`, 650);
      const mv = DEX.moves[info.move];
      anim(info.actor, mv && mv.type === 'Damage' && mv.pm === 'P' ? (actor.side === me() ? 'lunge-right' : 'lunge-left') : 'cast');
      pose(info.actor, [6, 7], 420);
      await wait(200);
      // the game's effect frames over each mon the move touched (the picked target if nothing changed)
      const touched = next.mons.filter((m, k) => { const o = prev && prev.mons[k]; return o && (o.pct !== m.pct || o.shieldPct !== m.shieldPct || o.slot !== m.slot
        || m.buffs.some(b => !o.buffs.some(x => x[0] === b[0])) || m.debuffs.some(b => !o.debuffs.some(x => x[0] === b[0]))); }).map(m => m.i);
      const fxOn = touched.length ? touched : (tg ? [tg.i] : (mv && mv.target === 'Self' ? [info.actor] : []));
      fxOn.forEach((i, k) => playFx(info.move, i, k * 60));
      if (fxOn.length && queue.length <= 6) await wait(FX_MS * 3);
      showDiffs(prev, next);
      // a damage move that changed nothing on its picked target: it missed or was blocked (EVADE, INVINCIBLE, ...)
      if (tg && mv && mv.type === 'Damage' && prev) {
        const o = prev.mons[info.target];
        if (o.alive && o.pct === tg.pct && o.shieldPct === tg.shieldPct) { floatText(info.target, 'MISS', 'st'); logLine(`${owner(tg)} ${esc(tg.name)} avoided the attack!`); }
      }
      renderState(next);
      await wait(queue.length > 6 ? 120 : 480);
    } else if (info.t === 'end') {
      showDiffs(prev, next);
      renderState(next);
      setActive(-1);
      const txt = info.winner === -1 ? 'Draw!' : info.winner === me() ? 'You win!' : 'You lose!';
      logLine((info.forfeit != null ? (info.forfeit === me() ? 'You forfeited. ' : 'Your opponent forfeited. ') : '') + txt, 'end');
      await banner(txt, 2500);
      $('banner').textContent = txt; $('banner').classList.add('show');
    }
  }
  busy = false;
  renderActions();
}

function renderOrder() {
  const o = $('order');
  if (!need || !need.order || !state) { o.innerHTML = need ? '' : '<span class="note">—</span>'; return; }
  const list = [need.actor, ...need.order].slice(0, 8);
  o.innerHTML = list.map((i, k) => { const m = state.mons[i]; return `<div class="${m.side === me() ? 'me' : 'foe'}">${k === 0 ? '▶' : k + '.'} <img src="${m.sprite}"> ${esc(m.name)}</div>`; }).join('');
}

function renderActions() {
  const mv = $('moves'), title = $('actTitle');
  document.querySelectorAll('.mon, .hud').forEach(e => e.classList.remove('targetable'));
  clearMults();
  $('btnCancel').classList.toggle('hidden', !pickMove);
  if (over != null && !busy) { title.textContent = 'Battle over.'; mv.innerHTML = ''; $('btnForfeit').classList.add('hidden'); $('btnLobby').classList.remove('hidden'); return; }
  if (busy || !need || !state) { title.textContent = busy ? '…' : 'Waiting…'; mv.innerHTML = ''; renderOrder(); return; }
  renderOrder();
  setActive(need.actor);
  const actor = state.mons[need.actor];
  if (!need.mine) { title.textContent = `Waiting for your opponent (${actor.name})…`; mv.innerHTML = ''; return; }
  if (pickMove) {
    title.textContent = `${actor.name}: pick a target for ${pickMove.name}`;
    pickMove.targets.forEach(i => { monEl(i) && monEl(i).classList.add('targetable'); hudEl(i) && hudEl(i).classList.add('targetable'); });
  } else title.textContent = `Your ${actor.name} is up. Choose a move:`;
  mv.innerHTML = need.moves.map(m => {
    const d = DEX.moves[m.name] || {};
    const pw = d.type === 'Damage' ? `${d.power}${d.trigger > 1 ? '×' + d.trigger : ''} ${d.scale}` : `${d.type} ${d.power}`;
    // the game's move button (ui/moveButton*.png, 120x20) with its house tab (ui/moveShade.png slice)
    const k = m.ok ? (SHADE[d.house] ?? 10) : 9, col = k % 3, row = Math.floor(k / 3);
    const sel = pickMove && pickMove.idx === m.idx;
    return `<div class="mvwrap"><button class="mv ${sel ? 'sel' : ''}" data-idx="${m.idx}" ${m.ok ? '' : 'disabled'} data-tip="${esc(moveInfo(m.name))}">
      <span class="shade" style="background-position:${col * 50}% ${row * 100 / 3}%"></span>
      <span class="nm">${esc(m.name)}</span>
      ${m.ok ? '' : `<span class="cdn"><i></i>${m.cd}</span>`}
      ${HOUSE_ICON[d.house] ? `<img class="hi" src="assets/House_${HOUSE_ICON[d.house]}.png" alt="">` : ''}
    </button><small>${pw} · ${m.target}${d.cd ? ' · CD ' + d.cd : ''}</small></div>`;
  }).join('');
  mv.querySelectorAll('.mv').forEach(b => {
    const m = need.moves.find(x => x.idx === +b.dataset.idx);
    b.onclick = () => chooseMove(+b.dataset.idx);
    b.onmouseenter = () => showMults(m);
    b.onmouseleave = () => pickMove ? showMults(pickMove) : clearMults();
  });
  if (pickMove) showMults(pickMove); else clearMults();
}
// house effectiveness, same rule as the engine (Game::house_mult): x2 counts as x1 if the target shares the move's house,
// x4 shows as x3 and x0.25 as x0.33 (the game's DoubleWeak / DoubleResist multipliers)
function houseMult(att, defs) {
  if (!defs || !defs.length) return 1;
  let m = 1;
  for (const d of defs) { let b = (DEX.chart[att] || {})[d] ?? 1; if (b === 2 && defs.includes(att)) b = 1; m *= b; }
  return m === 4 ? 3 : m === 0.25 ? 0.33 : m;
}
// the game's badges (ui/houseEffectivePercents.png, 40x16 cells): [cell x, cell y, centre of the art in its cell]
const MULT_CELL = { 2: [0, 0, 31], 3: [40, 0, 31], 0.5: [0, 16, 26.5], 0.33: [40, 16, 22.5] };
function clearMults() { document.querySelectorAll('.mult').forEach(e => e.remove()); }
/// show the multiplier badge over every mon this move would hit (single target: its legal targets; spread: all living foes)
function showMults(m) {
  clearMults();
  const d = DEX.moves[m.name];
  if (!d || d.type !== 'Damage' || !state) return;
  const hits = m.targets && m.targets.length ? m.targets : state.mons.filter(x => x.side !== me() && x.alive).map(x => x.i);
  const u = unit();
  for (const i of hits) {
    const t = state.mons[i], c = MULT_CELL[houseMult(d.house, t.houses)], el = monEl(i);
    if (!c || !el) continue;
    const b = document.createElement('div');
    b.className = 'mult';
    Object.assign(b.style, { width: 40 * u + 'px', height: 16 * u + 'px', backgroundSize: `${80 * u}px ${32 * u}px`,
      backgroundPosition: `${-c[0] * u}px ${-c[1] * u}px`, translate: `${-c[2] / 40 * 100}% 0` });
    el.appendChild(b);
  }
}
async function chooseMove(idx) {
  const m = need.moves.find(x => x.idx === idx);
  if (!m || !m.ok) return;
  if (m.targets.length) {
    if (m.targets.length === 1) return send(idx, m.targets[0]);
    pickMove = m; renderActions(); return;
  }
  send(idx, null);
}
function onMonClick(i) { if (pickMove && pickMove.targets.includes(i)) send(pickMove.idx, i); }
async function send(idx, target) {
  pickMove = null;
  const n = need; need = null; renderActions();
  try { await api('/api/act', { room: sess.room, token: sess.token, move: idx, target }); }
  catch (e) { need = n; renderActions(); $('actTitle').textContent = e.message; }
}

// ------------------------------------------------------------------ boot
(async function boot() {
  DEX = await api('/api/dex');
  FX = await fetch('fx/fx.json').then(r => r.json()).catch(() => ({}));
  MONS = await fetch('mons/mons.json').then(r => r.json()).catch(() => ({}));
  const q = new URLSearchParams(location.search);
  if (q.get('room')) $('joinCode').value = q.get('room').toUpperCase();
  renderTeam();
  const s = JSON.parse(sessionStorage.getItem('mppvp_sess') || 'null');
  if (s && !q.get('room')) { sess = s; $('roomTag').textContent = `ROOM ${s.room}`; $('roomTag').classList.remove('hidden'); poll(); }
})();
