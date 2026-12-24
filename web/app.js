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
let turnOrder = [];       // the turn being shown, then the predicted next ones
let queue = [];           // events still to animate
let busy = false;
let need = null;          // move request from the server (latest)
let seen = 0, ver = 0, over = null, players = [null, null];
let pickMove = null;
let ranked = false, clock = null, result = null, endHow = '';

// ------------------------------------------------------------------ helpers
const sleep = ms => new Promise(r => setTimeout(r, ms));
// catching up after a page reload: events that happened before this page loaded play without waits.
// New events (your move plus the AI's turns that follow it) always play at normal speed.
let played = 0, catchUpTo = 0, firstPoll = true;
const fast = () => played <= catchUpTo;
const wait = ms => sleep(fast() ? 0 : ms);
const esc = s => String(s ?? '').replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
// every POST carries X-MP (the server refuses POSTs without it: CSRF guard); room calls carry the room token in a header
async function api(path, body, roomToken) {
  const headers = { 'X-MP': '1' };
  if (body) headers['Content-Type'] = 'application/json';
  if (roomToken) headers['X-Room-Token'] = roomToken;
  const r = await fetch(path, body ? { method: 'POST', headers, body: JSON.stringify(body), credentials: 'same-origin' } : { headers, credentials: 'same-origin' });
  let j;
  try { j = await r.json(); } catch { throw new Error(`server error (${r.status})`); }
  if (j.error) throw new Error(j.error);
  return j;
}
// ------------------------------------------------------------------ WebSocket push
// One socket per page: the server pushes the battle room, ranked queue and leaderboard as they change.
// WS.next(kind, sub) gives the next update of that kind (the same JSON as the matching HTTP endpoint), or null
// when the socket isn't open, and the caller then uses its HTTP long poll for that round.
const WS = {
  sock: null, open: false, tries: 0, subs: {}, pending: { state: [], queue: [], board: [] }, waiters: { state: [], queue: [], board: [] },
  connect() {
    if (this.sock) return;
    let s;
    try { s = new WebSocket((location.protocol === 'https:' ? 'wss://' : 'ws://') + location.host + '/ws'); } catch { return; }
    this.sock = s;
    s.onopen = () => { this.open = true; this.tries = 0; };
    s.onmessage = e => {
      let m; try { m = JSON.parse(e.data); } catch { return; }
      const w = this.waiters[m.t]; if (!w) return;
      if (w.length) w.shift()(m); else this.pending[m.t].push(m);
    };
    s.onclose = () => {
      const was = this.open;
      this.sock = null; this.open = false; this.subs = {};
      for (const k in this.pending) this.pending[k] = [];   // anything not handled yet is asked for again
      for (const k in this.waiters) { this.waiters[k].forEach(f => f(null)); this.waiters[k] = []; }
      // reconnect: soon after a drop, slower while the server can't be reached
      const wait = was ? 1000 : Math.min(30000, 2000 * 2 ** this.tries++);
      setTimeout(() => this.connect(), wait);
    };
  },
  /// reconnect (after logging in or out: the socket knows who you are from when it opened)
  reset() { if (this.sock) this.sock.close(); else this.connect(); },
  send(kind, sub) {
    const key = JSON.stringify(kind === 'state' ? { room: sub.room, token: sub.token } : sub);
    if (this.subs[kind] === key) return;
    this.subs[kind] = key;
    this.sock.send(JSON.stringify(sub));
  },
  async next(kind, sub) {
    if (!this.open) return null;
    this.send(kind, sub);
    const m = this.pending[kind].length ? this.pending[kind].shift() : await new Promise(f => this.waiters[kind].push(f));
    if (m && m.error) throw new Error(m.error);
    return m;
  },
  /// stop listening to one kind (left the battle, left the queue)
  stop(kind, sub) { delete this.subs[kind]; this.pending[kind] = []; if (this.open) this.sock.send(JSON.stringify(sub)); },
};
WS.connect();

function houseIcons(hs) { return (hs || []).map(h => HOUSE_ICON[h] ? `<img src="assets/House_${HOUSE_ICON[h]}.png" title="${h}">` : '').join(''); }
function moveInfo(name) {
  const m = DEX && DEX.moves[name];
  if (!m) return esc(name);
  const pw = m.type === 'Damage' ? `${m.power}${m.trigger > 1 ? ' x' + m.trigger : ''} ${m.scale}` : `${m.type} ${m.power}`;
  return `<b>${esc(name)}</b> · ${m.house} · ${m.pm === 'P' ? 'Physical' : 'Magic'}<br>${pw} · ${m.target}${m.cd ? ' · CD ' + m.cd : ''}${m.tag ? ' · ' + esc(m.tag) : ''}${m.effect ? '<br>' + esc(m.effect) : ''}`;
}
function passiveInfo(n) { const d = DEX && DEX.passives[n]; return `<b>${esc(n)}</b><br>${esc(typeof d === 'string' ? d : (d && d.description) || '')}`; }
function itemInfo(n) { const d = DEX && DEX.items[n]; return `<b>${esc(n)}</b><br>${esc(d ? d.description : '')}`; }
function showTip(e, html) { const t = $('tip'); t.innerHTML = html; t.classList.remove('hidden'); t.style.left = Math.min(e.clientX + 14, innerWidth - 340) + 'px'; t.style.top = (e.clientY + 14) + 'px'; }
function hideTip() { $('tip').classList.add('hidden'); }
// touch screens have no hover: tap something to read it (tap again or elsewhere to close). Things a tap already does
// something with (moves, targets, buttons) are read by holding them instead.
let touchAt = -1e9, holdTimer = null, held = false, downAt = null, tipFor = null, tipWas = null;
function tipBeside(el) {
  const t = $('tip'), r = el.getBoundingClientRect();
  t.innerHTML = el.dataset.tip; t.classList.remove('hidden'); t.style.left = t.style.top = '0px';
  const x = r.left + r.width / 2 - t.offsetWidth / 2, above = r.top - t.offsetHeight - 8;
  t.style.left = Math.max(8, Math.min(x, document.documentElement.clientWidth - t.offsetWidth - 8)) + 'px';
  t.style.top = Math.max(8, above >= 8 ? above : Math.min(r.bottom + 8, innerHeight - t.offsetHeight - 8)) + 'px';
  tipFor = el;
}
document.addEventListener('pointerdown', e => {
  if (e.pointerType === 'mouse') return;
  touchAt = performance.now(); held = false; downAt = [e.clientX, e.clientY];
  clearTimeout(holdTimer);
  tipWas = $('tip').classList.contains('hidden') ? null : tipFor;
  hideTip();
  const el = e.target.closest('[data-tip]');
  if (el) holdTimer = setTimeout(() => {
    held = true; touchAt = performance.now(); tipBeside(el);
    const b = el.querySelector('.mv'); if (b && b.onmouseenter) b.onmouseenter();   // the house badges of a held move
  }, 380);
}, true);
document.addEventListener('pointermove', e => { if (holdTimer && downAt && e.pointerType !== 'mouse' && Math.hypot(e.clientX - downAt[0], e.clientY - downAt[1]) > 10) clearTimeout(holdTimer); }, true);
for (const n of ['pointerup', 'pointercancel']) document.addEventListener(n, e => { if (e.pointerType !== 'mouse') { touchAt = performance.now(); clearTimeout(holdTimer); } }, true);
document.addEventListener('contextmenu', e => { if (performance.now() - touchAt < 3000 && e.target.closest('[data-tip]')) e.preventDefault(); });
document.addEventListener('click', e => {
  if (performance.now() - touchAt > 1200) return;
  if (held) { held = false; e.preventDefault(); e.stopPropagation(); return; }   // the finger lifting after a hold
  const el = e.target.closest('[data-tip]');
  if (el && el !== tipWas && !e.target.closest('.mv, .targetable, button, a, select, input')) tipBeside(el);
}, true);
document.addEventListener('mousemove', e => { if (performance.now() - touchAt < 1200) return; const el = e.target.closest('[data-tip]'); if (el) showTip(e, el.dataset.tip); else hideTip(); });

function enterRoom(r) {
  sess = { room: r.room, token: r.token, side: r.side };
  sessionStorage.setItem('mppvp_sess', JSON.stringify(sess));
  firstPoll = false;   // a new battle: play everything, even the AI's opening turns (only a page reload catches up)
  $('roomTag').textContent = `ROOM ${r.room}`; $('roomTag').classList.remove('hidden');
  lobbyMsg('');
  poll();
}

// ------------------------------------------------------------------ polling
async function poll() {
  while (sess) {
    let r;
    try { r = (await WS.next('state', { room: sess.room, token: sess.token, since: seen })) || await api(`/api/state?room=${encodeURIComponent(sess.room)}&v=${ver}&since=${seen}`, null, sess.token); }
    catch (e) { if (/no such room|not a player/.test(e.message)) { sessionStorage.removeItem('mppvp_sess'); $('roomTag').classList.add('hidden'); lobbyMsg('That battle has ended or the server restarted.'); sess = null; return; } await sleep(1500); continue; }
    ver = r.v; players = r.players; over = r.over; ranked = r.ranked; clock = r.clock ? { side: r.clock.side, until: Date.now() + r.clock.ms, ready: r.clock.ready !== false, full: r.clock.full || 45000 } : null; result = r.result; endHow = r.how;
    if (r.started && $('battle').classList.contains('hidden')) showBattle();
    if (firstPoll) { firstPoll = false; catchUpTo = r.events.length - 1; }   // replay all but the newest at once
    if (r.events.length) { seen += r.events.length; queue.push(...r.events); }
    need = r.need;
    runQueue();
  }
  WS.stop('state', { room: null });
}

// ------------------------------------------------------------------ battle board
const me = () => sess.side;
function showBattle() {
  $('lobby').classList.add('hidden');
  $('battle').classList.remove('hidden');
  scrollTo(0, 0);
  $('nameMe').textContent = players[me()] || 'You';
  $('nameFoe').textContent = players[1 - me()] || 'Opponent';
}
// ring centres on the battle background (1320 x 1020 = the game's 440 x 340 at 3x).
// Your team stands on the left rings, the opponent's on the right; front = the rings nearer the middle.
// lane A (slots 1/2) is the upper row of rings, lane B (slots 3/4) the lower row.
const RING = {
  me:  { 2: [570, 506], 1: [420, 506], 4: [510, 587], 3: [360, 587] },
  foe: { 2: [750, 506], 1: [900, 506], 4: [810, 587], 3: [960, 587] },
};
let FX = {};
const CROP = 240; // empty sky cut from the top of the 1020 px background
// phones show only the middle of the image (the rings), so the MoNs are bigger: [first column, columns shown]
const PHONE = matchMedia('(max-width: 700px), (max-height: 500px) and (orientation: landscape)');
const view = () => PHONE.matches ? [270, 780] : [0, 1320];
// rows of the 1020 px background shown in the field: CROP from the top, BOTTOM_CUT from the bottom (fitArena)
let BOTTOM_CUT = 0;
function pos(m) {
  const [x, y] = RING[m.side === me() ? 'me' : 'foe'][m.slot], [x0, w] = view();
  return { left: ((x - x0) / w * 100) + '%', top: ((y - CROP + 6) / ((1020 - CROP - BOTTOM_CUT) / 100)) + '%', zIndex: String(y) };
}
/// fit the battle image to the cards: the cards sit on the green strip (at most its top 307 rows), and any green
/// left under them is cut off the bottom of the image instead of showing as an empty band
const HUD_MAX_ROWS = 307;
let fitKey = '';
function fitArena() {
  const f = $('field'), hz = document.querySelector('.hudzone');
  if (!f || !hz || !f.clientWidth) return;
  const [x0, w] = view(), s = f.clientWidth / w, h = hz.offsetHeight;
  const rows = Math.max(0, (h - 4) / s);
  const cut = rows >= HUD_MAX_ROWS ? 0 : Math.round(HUD_MAX_ROWS - rows);
  hz.style.marginTop = (rows >= HUD_MAX_ROWS ? -(HUD_MAX_ROWS * s + 4) : -h) + 'px';
  const key = [f.clientWidth, w, cut].join();
  if (key === fitKey) return;
  fitKey = key; BOTTOM_CUT = cut;
  f.style.aspectRatio = `${w} / ${1020 - CROP - cut}`;
  f.style.backgroundSize = `${1320 * s}px auto`;
  f.style.backgroundPosition = `${-x0 * s}px ${-CROP * s}px`;
  f.style.setProperty('--u', unit() + 'px');
  f.querySelectorAll('.sprite').forEach(sizeSprite);
  if (state) state.mons.forEach(m => { const el = monEl(m.i); if (el) Object.assign(el.style, pos(m)); });
}
new ResizeObserver(fitArena).observe(document.querySelector('.center') || document.body);
setTimeout(() => { const hz = document.querySelector('.hudzone'); if (hz) new ResizeObserver(fitArena).observe(hz); }, 0);
// one native game pixel in screen px (the whole background is 440 native px wide)
function unit() { return $('field').clientWidth * 3 / view()[1]; }
// the game's battle sprite sheets (mons/<id>_<n|s>.png): 4 x 3 frames; 0-1 idle, 2-3 standing in water (not used in battle), 4 hit flash, 5-7 attack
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
    setFrame(sp, sp.parentElement.classList.contains('fainted') ? 0 : (Math.floor(tick / 3) + k) % 2); // 0.3 s per idle frame; only frames 0-1, like the game's monActive clip
  });
})(0);
const BUFF_ORDER = ['REGEN', 'ATK UP', 'MAG UP', 'DEF UP', 'RES UP', 'HASTE', 'EVADE', 'INVINCIBLE', 'HEXPROOF', 'BURROW'];
const DEBUFF_ORDER = ['POISON', 'BURN', 'ATK BREAK', 'MAG BREAK', 'DEF BREAK', 'RES BREAK', 'SLOW', 'STUN', 'SILENCE', 'NOHEAL', 'BLIND'];
const TOKEN_ORDER = ['SUNLIGHT', 'LEAF', 'DARKNESS', 'SHELL'];
const ICON = 18 / 14;
function statusIcon(name, turns, buff) {
  let k = (buff ? BUFF_ORDER : DEBUFF_ORDER).indexOf(name), col, row;
  if (k < 0) return `<span class="si-txt">${esc(name)} ${turns}</span>`;
  if (buff) { col = (k + 1) % 10; row = k < 9 ? 0 : 1; } else if (k < 9) { col = k + 1; row = 2; } else { col = k - 9; row = 3; }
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
  el.classList.toggle('burrowed', m.alive && m.buffs.some(([n]) => n === 'BURROW'));
  hud.querySelector('.nm').textContent = m.name;
  const p = Math.max(0, m.pct);
  for (const hp of [el.querySelector('.hp'), hud.querySelector('.hp')]) { hp.style.transform = `scaleX(${p / 100})`; hp.style.backgroundColor = hpColor(p); }
  for (const sh of [el.querySelector('.sh'), hud.querySelector('.sh')]) sh.style.transform = `scaleX(${Math.min(100, m.shieldPct) / 100})`;
  // phone cards are narrow: with a shield up, short numbers (your max HP and the decimals are in the tap info)
  if (PHONE.matches && m.shieldPct > 0) hud.querySelector('.hptext').textContent = mine ? `${m.hp} +${m.shield}` : `${Math.round(m.pct)}% +${Math.round(m.shieldPct)}%`;
  else hud.querySelector('.hptext').textContent = (mine ? `${m.hp}/${m.maxhp}` : `${m.pct}%`) + (m.shieldPct > 0 ? (mine ? ` +${m.shield}` : ` +${m.shieldPct}%`) : '');
  hud.querySelector('.meter div').style.transform = `scaleX(${Math.min(100, m.meter) / 100})`;
  hud.querySelector('.status').innerHTML = m.buffs.map(([n, d]) => statusIcon(n, d, true)).join('') + m.debuffs.map(([n, d]) => statusIcon(n, d, false)).join('');
  const tip = [(m.name !== m.species ? `<b>${esc(m.name)}</b> (${esc(m.key)})` : `<b>${esc(m.key)}</b>`) + ` (${SLOT_NAME[m.slot]})`, m.houses.join(' / ')];
  tip.push(`HP: ${mine ? `${m.hp}/${m.maxhp}` : `${m.pct}%`}${m.shieldPct > 0 ? ` · Shield: ${mine ? m.shield : `${m.shieldPct}%`}` : ''}`);
  if (m.stats) tip.push(STATS.map((s, k) => `${s} ${m.stats[k]}`).join(' · '));
  if (m.moves.length) tip.push('Moves: ' + m.moves.map(x => esc(x.name) + (x.cd > 0 ? ` (cd ${x.cd})` : '')).join(', '));
  const st = [...m.buffs, ...m.debuffs].map(([n, d]) => `${esc(n)} ${d}`);
  if (st.length) tip.push('Statuses: ' + st.join(', '));
  if (m.passives.length) tip.push('Passives: ' + m.passives.map(esc).join(', '));
  if (m.item) tip.push('Item: ' + esc(m.item));
  if (!mine) tip.push('<i>Only what has been revealed is shown.</i>');
  hud.dataset.tip = el.dataset.tip = tip.join('<br>');
}
/// play a move's battle effect (the game's own frames, fx/<MOVE>.png) over mon i
const FX_MS = 70;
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
  // one at a time per mon: each new line waits its turn, then pushes the earlier ones up so they never overlap
  const now = performance.now(), at = Math.max(now + delay, el._floatFree || 0);
  el._floatFree = at + 450;
  setTimeout(() => {
    const old = [...el.querySelectorAll('.float')];
    old.slice(0, Math.max(0, old.length - 2)).forEach(o => o.remove());   // at most 3 lines per mon
    old.slice(-2).forEach(o => { o._y = (o._y || 0) - 26; o.style.translate = `0 ${o._y}px`; });
    const f = document.createElement('div'); f.className = 'float ' + cls; f.textContent = text; el.appendChild(f);
    setTimeout(() => f.remove(), 1600);
  }, at - now);
}
async function banner(text, ms = 900) { if (fast()) return; const b = $('banner'); b.textContent = text; b.classList.add('show'); await sleep(ms); b.classList.remove('show'); }
function anim(i, cls) { const el = cls === 'hit' ? (monEl(i) && monEl(i).querySelector('.sprite')) : monEl(i); if (!el) return; el.classList.remove(cls); void el.offsetWidth; el.classList.add(cls); setTimeout(() => el.classList.remove(cls), 600); }
function logLine(html, cls = '') { const l = $('log'); const d = document.createElement('div'); if (cls) d.className = cls; d.innerHTML = html; l.appendChild(d); l.scrollTop = l.scrollHeight; }
const owner = m => m.side === me() ? 'Your' : "Foe's";

/// animate the differences between two states; returns true if anything changed
function showDiffs(prev, next, noHit = -1) {
  let any = false;
  next.mons.forEach((m, i) => {
    const o = prev && prev.mons[i]; if (!o) return;
    const mine = m.side === me();
    // your team: exact HP numbers; the foe: % of max HP only (the server never sends the foe's exact HP)
    const r1 = x => mine ? x : Math.round(x * 10) / 10;
    const dv = r1(m.hp - o.hp), ds = r1(m.shield - o.shield);
    const u = mine ? '' : '%';
    let k = 0;
    // the attacker never plays the hurt animation on its own move (HP costs / recoil still show as numbers)
    if ((dv < 0 || (ds < 0 && dv === 0)) && i !== noHit) { anim(i, 'hit'); pose(i, [4], 250); }
    if (ds < 0) { floatText(i, `${ds}${u}`, 'shield', 0); logLine(`${owner(m)} ${esc(m.name)}'s shield took <b>${r1(-ds)}${u}</b> damage.`); any = true; k++; }
    if (dv < 0) { floatText(i, `${dv}${u}`, 'dmg', 220 * k++); logLine(`${owner(m)} ${esc(m.name)} took <b>${r1(-dv)}${u}</b> damage.`); any = true; }
    if (dv > 0) { floatText(i, `+${dv}${u}`, 'heal', 220 * k++); logLine(`${owner(m)} ${esc(m.name)} healed <b>${dv}${u}</b> HP.`); any = true; }
    if (ds > 0) { floatText(i, `+${ds}${u}`, 'shield', 220 * k++); logLine(`${owner(m)} ${esc(m.name)} gained <b>${ds}${u}</b> shield.`); any = true; }
    const oldB = new Set(o.buffs.map(x => x[0])), oldD = new Set(o.debuffs.map(x => x[0]));
    for (const [n] of m.buffs) if (!oldB.has(n)) { floatText(i, '▲ ' + n, 'st', 250 * k++); logLine(`${owner(m)} ${esc(m.name)} gained ${n}.`); any = true; }
    for (const [n] of m.debuffs) if (!oldD.has(n)) { floatText(i, '▼ ' + n, 'st', 250 * k++); logLine(`${owner(m)} ${esc(m.name)} got ${n}.`); any = true; }
    // a buff that is gone (ran out, used up like EVADE, or removed, e.g. by BOMB or SCOUNDREL)
    if (m.alive) {
      const newB = new Set(m.buffs.map(x => x[0]));
      for (const n of oldB) if (!newB.has(n)) { floatText(i, '✕ ' + n, 'st', 250 * k++); logLine(`${owner(m)} ${esc(m.name)} lost ${n}.`); any = true; }
      // a debuff that is gone (ran out or was cleansed)
      const newD = new Set(m.debuffs.map(x => x[0]));
      for (const n of oldD) if (!newD.has(n)) { floatText(i, '✕ ' + n, 'st', 250 * k++); logLine(`${owner(m)} ${esc(m.name)} is no longer affected by ${n}.`); any = true; }
    }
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
    played++;
    const info = ev.info, next = ev.state;
    const prev = state;
    // "start" has no acting mon, "end" keeps the last order; after a move the order is redrawn with its result
    const setOrder = () => { if (info.t !== 'end') turnOrder = [...(info.actor != null ? [info.actor] : []), ...ev.order].slice(0, 8); renderOrder(); };
    if (info.t === 'start') {
      renderState(next);
      setOrder();
      logLine('Battle start!', 't');
      if (prev) showDiffs(prev, next);
      await banner('BATTLE START!', 900);
      continue;
    }
    const actor = next.mons[info.actor];
    if (info.t === 'turn') {
      setActive(info.actor);
      logLine(`Turn ${next.turn}: ${owner(actor)} ${esc(actor.name)}`, 't');
      const ch = showDiffs(prev, next);
      renderState(next);
      setOrder();
      await wait(ch ? 550 : 150);
    } else if (info.t === 'skip') {
      setActive(info.actor);
      const why = { stunned: 'is stunned!', 'no move': 'has no move ready.', fainted: 'fainted!' }[info.why] || info.why;
      logLine(`Turn ${next.turn}: ${owner(actor)} ${esc(actor.name)} ${why}`, 't');
      showDiffs(prev, next);
      renderState(next);
      setOrder();
      await banner(`${actor.name} ${why}`, 750);
    } else if (info.t === 'move') {
      setActive(info.actor);
      const tg = info.target != null ? next.mons[info.target] : null;
      logLine(`${owner(actor)} ${esc(actor.name)} used <b data-tip="${esc(moveInfo(info.move))}">${esc(info.move)}</b>${tg ? ` on ${tg.side === actor.side ? (tg.i === actor.i ? 'itself' : esc(tg.name)) : esc(tg.name)}` : ''}.`);
      banner(`${actor.name} used ${info.move}!`, 900);
      const mv = DEX.moves[info.move];
      const dmgMove = mv && mv.type === 'Damage';
      anim(info.actor, dmgMove && mv.pm === 'P' ? (actor.side === me() ? 'lunge-right' : 'lunge-left') : 'cast');
      await wait(320);
      // which mons a step changed (HP, shield, slot or a new status)
      const changed = (a, b) => b.mons.filter((m, k) => { const o = a && a.mons[k]; return o && (o.pct !== m.pct || o.shieldPct !== m.shieldPct || o.slot !== m.slot
        || m.buffs.length !== o.buffs.length || m.debuffs.length !== o.debuffs.length || m.buffs.some(x => !o.buffs.some(y => y[0] === x[0])) || m.debuffs.some(x => !o.debuffs.some(y => y[0] === x[0]))); }).map(m => m.i);
      // a damage move's effect plays on what it hit, never on the attacker itself
      // a heal / shield move plays on every ally it targets, even ones it had nothing to do for (full HP)
      const aimed = () => {
        if (!mv || dmgMove) return [];
        const allies = next.mons.filter(m => m.side === actor.side && m.alive);
        if (mv.target === 'All Allies') return allies.map(m => m.i);
        if (mv.target === 'Front Allies') return allies.filter(m => m.slot === 2 || m.slot === 4).map(m => m.i);
        if (mv.target === 'Self') return [info.actor];
        if (mv.target === 'Single Ally' && tg) return [tg.i];
        return [];
      };
      const fxTargets = list => { const l = dmgMove ? list.filter(i => i !== info.actor) : [...new Set([...aimed(), ...list])];
        return l.length ? l : (tg && tg.i !== info.actor ? [tg.i] : (mv && mv.target === 'Self' ? [info.actor] : [])); };
      let from = prev;
      if (ev.hits && prev && !fast()) {
        // multi-hit move: play each hit on its own (HP, shield and statuses after each hit; the rest comes with the final state)
        const board = snap => ({ ...prev, mons: prev.mons.map((m, k) => {
          const [hp, sh, bu, de] = snap[k], mx = m.maxhp || 100;
          const st = bu ? { buffs: bu, debuffs: de } : {};
          return { ...m, ...st, hp, shield: sh, pct: Math.round(hp * 1000 / mx) / 10, shieldPct: Math.round(sh * 1000 / mx) / 10 };
        }) });
        for (const [h, snap] of ev.hits.entries()) {
          const mid = board(snap);
          // the board right after this hit's damage, before PEBBLES / STALWART etc. reacted (if anything did)
          const dmgAt = ev.hitMids && ev.hitMids[h] ? board(ev.hitMids[h]) : null;
          // (a hit whose shield damage was exactly refilled still counts as a hit, not a MISS)
          const hitNow = [...new Set([...(dmgAt ? changed(from, dmgAt) : []), ...changed(from, mid)])].filter(i => !dmgMove || i !== info.actor);
          // the mon this hit was aimed at, if the hit did nothing to it: it missed, or was blocked
          const at = ev.hitTargets ? ev.hitTargets[h] : null, am = at != null ? from.mons[at] : null;
          if (am && am.alive && !hitNow.includes(at)) {
            const blk = am.buffs.some(b => b[0] === 'INVINCIBLE' || b[0] === 'BURROW');
            floatText(at, blk ? 'BLOCKED' : 'MISS', 'st');
            logLine(`${owner(am)} ${esc(am.name)} ${blk ? 'blocked' : 'avoided'} a hit.`);
            if (!hitNow.length) await wait(600);
          }
          if (hitNow.length) {
            hitNow.forEach((i, k) => playFx(info.move, i, k * 60));
            await wait(FX_MS * 3);
            if (dmgAt) {
              showDiffs(from, dmgAt, info.actor);
              renderState(dmgAt);
              from = dmgAt;
              await wait(420);
            }
            showDiffs(from, mid, info.actor);
            renderState(mid);
            from = mid;
            await wait(520);
          }
        }
      } else {
        const fxOn = fxTargets(changed(prev, next));
        fxOn.forEach((i, k) => playFx(info.move, i, k * 60));
        if (fxOn.length && !fast()) await wait(FX_MS * 3);
      }
      showDiffs(from, next, info.actor);
      // a damage move that changed nothing on its picked target: it missed or was blocked (EVADE, INVINCIBLE, ...)
      if (tg && dmgMove && prev && !(ev.hits && ev.hitTargets && !fast())) {
        const o = prev.mons[info.target];
        if (o.alive && o.pct === tg.pct && o.shieldPct === tg.shieldPct) {
          const blk = o.buffs.some(b => b[0] === 'INVINCIBLE' || b[0] === 'BURROW');
          floatText(info.target, blk ? 'BLOCKED' : 'MISS', 'st'); logLine(`${owner(tg)} ${esc(tg.name)} ${blk ? 'blocked' : 'avoided'} the attack!`);
        }
      }
      renderState(next);
      setOrder();
      await wait(750);
    } else if (info.t === 'end') {
      showDiffs(prev, next);
      if (info.limit) logLine('Turn limit reached (250 turns): the winner is the side with more MoNs left, then more total HP % left.', 'end');
      renderState(next);
      setActive(-1);
      const txt = info.winner === -1 ? 'Draw!' : info.winner === me() ? 'You win!' : 'You lose!';
      const why = { forfeit: ['You forfeited. ', 'Your opponent forfeited. '], timeout: ['You ran out of time. ', 'Your opponent ran out of time. '],
                    banned: ['', 'Your opponent was removed. '] }[info.how || 'forfeit'];
      logLine((info.forfeit != null && why ? why[info.forfeit === me() ? 0 : 1] : '') + txt, 'end');
      await banner(txt, 2500);
      $('banner').textContent = txt; $('banner').classList.add('show');
    }
  }
  busy = false;
  renderActions();
}

function renderOrder() {
  const o = $('order');
  if (!state || !turnOrder.length) { o.innerHTML = '<span class="note">—</span>'; return; }
  o.innerHTML = turnOrder.map((i, k) => { const m = state.mons[i]; return `<div class="${m.side === me() ? 'me' : 'foe'}"><span class="ok">${k === 0 ? '▶' : k + '.'}</span> <img src="${m.sprite}" alt=""> <span class="onm">${esc(m.name)}</span></div>`; }).join('');
}

/// ranked: tell the server the moves are on screen, so the turn clock starts now (once per turn)
let readySent = -1;
function tellReady() {
  if (!sess || !ranked || !clock || clock.ready || clock.side !== me() || readySent === seen) return;
  readySent = seen;
  api('/api/ready', { room: sess.room, seen }, sess.token).catch(() => { readySent = -1; });
}
function renderActions() {
  const mv = $('moves'), title = $('actTitle');
  document.querySelectorAll('.mon, .hud').forEach(e => e.classList.remove('targetable'));
  clearMults();
  $('btnCancel').classList.toggle('hidden', !pickMove);
  if (over != null && !busy) {
    const d = result && result.delta ? Math.round(result.delta[me()]) : null;
    title.textContent = 'Battle over.' + (d != null ? ` Rating ${d >= 0 ? '+' : ''}${d}.` : (ranked ? ' Saving the result…' : '')); mv.innerHTML = ''; $('btnForfeit').classList.add('hidden'); $('btnLobby').classList.remove('hidden'); return; }
  if (busy || !need || !state) { title.textContent = busy ? '…' : 'Waiting…'; mv.innerHTML = ''; renderOrder(); return; }
  renderOrder();
  setActive(need.actor);
  const actor = state.mons[need.actor];
  if (!need.mine) { title.textContent = `Waiting for your opponent (${actor.name})…`; mv.innerHTML = ''; return; }
  if (pickMove) {
    title.textContent = `${actor.name}: pick a target for ${pickMove.name}`;
    pickMove.targets.forEach(i => { monEl(i) && monEl(i).classList.add('targetable'); hudEl(i) && hudEl(i).classList.add('targetable'); });
  } else title.textContent = `Your ${actor.name} is up. Choose a move:`;
  tellReady();
  mv.innerHTML = need.moves.map(m => {
    const d = DEX.moves[m.name] || {};
    const pw = d.type === 'Damage' ? `${d.power}${d.trigger > 1 ? '×' + d.trigger : ''} ${d.scale}` : `${d.type} ${d.power}`;
    // the game's move button (ui/moveButton*.png, 120x20) with its house tab (ui/moveShade.png slice)
    const k = m.ok ? (SHADE[d.house] ?? 10) : 9, col = k % 3, row = Math.floor(k / 3);
    const sel = pickMove && pickMove.idx === m.idx;
    return `<div class="mvwrap" data-tip="${esc(moveInfo(m.name))}"><button class="mv ${sel ? 'sel' : ''}" data-idx="${m.idx}" ${m.ok ? '' : 'disabled'}>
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
  try { await api('/api/act', { room: sess.room, move: idx, target }, sess.token); }
  catch (e) { need = n; renderActions(); $('actTitle').textContent = e.message; }
}


// ranked turn clock (the server's deadline; running out loses the battle)
setInterval(() => {
  const c = $('clock'), big = $('countdown');
  if (!c) return;
  if (!clock || over != null || !sess) { c.textContent = ''; big.classList.add('hidden'); return; }
  // the clock only runs once the mover's screen shows the moves (until then it shows the full time)
  const s = clock.ready ? Math.max(0, Math.ceil((clock.until - Date.now()) / 1000)) : Math.round(clock.full / 1000);
  c.textContent = `${clock.side === me() ? 'Your' : "Opponent's"} time: ${s}s`;
  const mine = clock.side === me();
  c.classList.toggle('low', s <= 15 && mine);
  // the last 10 seconds of your own turn count down in big numbers at the top of the screen
  const show = mine && s <= 10, n = big.firstElementChild;
  big.classList.toggle('hidden', !show);
  big.classList.toggle('last', s <= 5);
  if (show && n.textContent !== String(s)) { n.textContent = s; n.style.animation = 'none'; void n.offsetWidth; n.style.animation = ''; }
}, 250);
