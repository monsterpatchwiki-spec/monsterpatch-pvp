// Team builder: builds follow the game's level-up rows, the same rules the server and the sim check.
// A build (model) per MoN: { key, slot, item, vibe, start, picks: {level: choice}, moves: [4], grades: {stat: 'S'..'D'} }
// and it is saved as a team-builder squad (EXPORT SQUAD format) so files move between both builders.
'use strict';
const GRADES = { S: 1, A: 0.9, B: 0.85, C: 0.8, D: 0.75 };
const rowOpts = r => r.secret ? [...r.options, r.secret] : [...r.options];
const entryByKey = k => DEX.entries.find(e => e.key === k) || null;
const isFront = slot => slot % 2 === 0;

function learnedMoves(e, m) {
  const out = [e.growth.startingMove];
  for (const r of e.growth.rows) if (r.kind === 'move' && m.picks[r.level] && !out.includes(m.picks[r.level])) out.push(m.picks[r.level]);
  return out;
}
function rowPassives(e, m) { return e.growth.rows.filter(r => r.kind === 'passive').map(r => m.picks[r.level]).filter(Boolean); }
function growthOf(e, m) {
  const g = Object.fromEntries(STATS.map(s => [s, 0]));
  for (const r of e.growth.rows) if (r.kind === 'stat' && m.picks[r.level]) g[m.picks[r.level]]++;
  return g;
}
/// starting passive choices: the MoN's own, then any MoN's starting passive by breeding (front-only ones need a front slot)
function startOptions(e, slot) {
  const own = e.growth.startPassives;
  const bred = (DEX.bredPool || []).filter(p => !own.includes(p) && (isFront(slot) || !(DEX.frontOnly || []).includes(p)));
  return { own, bred };
}
function vibeLabel(name) { const v = DEX.vibes.find(x => x.name === name); return v ? `${v.name} (${v.up}+/${v.down}-)` : ''; }
function combatItems() { return Object.keys(DEX.items).filter(k => DEX.items[k].category === 'combat' && k !== 'CHAMPION RING').sort(); }

function modelToSquad(m) {
  const e = entryByKey(m.key);
  if (!e) return null;
  const g = growthOf(e, m);
  return {
    nickname: '', level: 100, sparkle: e.sparkly, mon: e.builderName, item: m.item || '', vibe: vibeLabel(m.vibe), slot: m.slot,
    moves: m.moves.slice(0, 4), passives: [m.start, ...rowPassives(e, m)].filter(Boolean),
    stats: Object.fromEntries(STATS.map(s => [s, { grade: m.grades[s] || 'S', growth: String(g[s]) }])),
  };
}

/// fit a list of wanted values onto rows (one per row); returns {row level: value} or null
function fitRows(rows, wanted) {
  const owner = {};
  const tryItem = (i, seen) => {
    for (const r of rows) {
      if (!rowOpts(r).includes(wanted[i]) || seen.has(r.level)) continue;
      seen.add(r.level);
      if (owner[r.level] == null || tryItem(owner[r.level], seen)) { owner[r.level] = i; return true; }
    }
    return false;
  };
  for (let i = 0; i < wanted.length; i++) if (!tryItem(i, new Set())) return null;
  return Object.fromEntries(Object.entries(owner).map(([lv, i]) => [lv, wanted[i]]));
}

/// a squad entry (imported file) -> model, filling any row the file doesn't decide with its first option
function squadToModel(s, i) {
  const name = String(s.mon || '').replace(/^\S*\d\S*\s+/, '').trim();
  const e = entryByKey(s.sparkle ? `${name} (Sparkly)` : name);
  if (!e) return { key: null, raw: s.mon || '', slot: s.slot || DEFAULT_SLOTS[i] };
  const rows = e.growth.rows;
  const up = x => String(x || '').trim().toUpperCase();
  const moves = [...new Set((s.moves || []).map(up).filter(Boolean))];
  const passives = [...new Set((s.passives || []).map(up).filter(Boolean))];
  const picks = {};
  Object.assign(picks, fitRows(rows.filter(r => r.kind === 'move'), moves.filter(m => m !== e.growth.startingMove)) || {});
  // the starting passive: an own one if listed, else the one that isn't on a passive row
  let start = passives.find(p => e.growth.startPassives.includes(p));
  let rest = passives.filter(p => p !== start);
  let fit = fitRows(rows.filter(r => r.kind === 'passive'), rest);
  if (!start || !fit) {
    for (const p of passives) {
      const f = fitRows(rows.filter(r => r.kind === 'passive'), passives.filter(x => x !== p));
      if (f) { start = p; fit = f; break; }
    }
  }
  Object.assign(picks, fit || {});
  const pts = [];
  for (const st of STATS) for (let k = 0; k < (+((s.stats || {})[st] || {}).growth || 0); k++) pts.push(st);
  Object.assign(picks, fitRows(rows.filter(r => r.kind === 'stat'), pts) || {});
  for (const r of rows) if (!picks[r.level]) picks[r.level] = r.kind === 'move' ? rowOpts(r)[0] : r.kind === 'passive' ? rowOpts(r)[0] : r.options[0];
  const vibe = String(s.vibe || '').split(/\s/)[0];
  return {
    key: e.key, slot: +s.slot || DEFAULT_SLOTS[i], item: up(s.item) === 'NONE' ? '' : up(s.item),
    vibe: DEX.vibes.some(v => v.name === vibe) ? vibe : '', start: start || e.growth.startPassives[0], picks,
    moves: moves.filter(m => learnedMoves(e, { picks }).includes(m)).slice(0, 4),
    grades: Object.fromEntries(STATS.map(st => [st, GRADES[((s.stats || {})[st] || {}).grade] ? s.stats[st].grade : 'S'])),
  };
}

function newModel(e, slot) {
  const picks = {};
  for (const r of e.growth.rows) picks[r.level] = r.kind === 'stat' ? r.options[0] : rowOpts(r)[0];
  const m = { key: e.key, slot, item: '', vibe: '', start: e.growth.startPassives[0], picks, moves: [], grades: Object.fromEntries(STATS.map(s => [s, 'S'])) };
  m.moves = learnedMoves(e, m).slice(0, 4);
  return m;
}

const pickR = a => a[Math.floor(Math.random() * a.length)];
/// a random legal build (one pick per row, 4 of the learned moves, mostly damage moves)
function randomModel(e, slot) {
  const m = newModel(e, slot);
  for (const r of e.growth.rows) m.picks[r.level] = r.kind === 'stat' ? pickR(r.options) : pickR(rowOpts(r));
  m.start = pickR(e.growth.startPassives);
  const learned = learnedMoves(e, m).sort(() => Math.random() - .5);
  const dmg = learned.filter(x => DEX.moves[x] && DEX.moves[x].type === 'Damage');
  const rest = learned.filter(x => !dmg.includes(x));
  m.moves = [...dmg.slice(0, 3), ...rest.slice(0, 1)];
  for (const x of [...dmg.slice(3), ...rest.slice(1)]) if (m.moves.length < 4) m.moves.push(x);
  m.item = pickR(combatItems());
  m.vibe = pickR(DEX.vibes).name;
  return m;
}
function randomTeam() {
  return [...DEX.entries].sort(() => Math.random() - .5).slice(0, 4).map((e, i) => modelToSquad(randomModel(e, DEFAULT_SLOTS[i])));
}

/// final stats, same formula as the engine (level 100, grade, growth +5% each, vibe +/-10%)
function statsOf(e, m) {
  const lm = Math.pow(100 / 50, 0.7), g = growthOf(e, m), v = DEX.vibes.find(x => x.name === m.vibe);
  const out = {};
  for (const s of STATS) out[s] = Math.round(e.base[s] * lm * GRADES[m.grades[s] || 'S'] * (1 + 0.05 * g[s]) * (v ? (v.up === s ? 1.1 : v.down === s ? 0.9 : 1) : 1));
  const ps = [m.start, ...rowPassives(e, m)];
  out.HP = Math.round(out.HP * (ps.includes('BIG HEART') ? 1.2 : 1) * (ps.includes('MIGHTY FLUFF') ? 2 : 1));
  return out;
}

// ------------------------------------------------------------------ UI
let bModels = [];      // the team being edited, as models
function bLoad() {
  const t = activeTeam();
  bModels = (t ? t.squad : []).filter(s => s && s.mon).map(squadToModel);
}
function bSave() {
  const t = activeTeam();
  if (!t) return;
  t.squad = bModels.filter(m => m.key).map(modelToSquad);
  saveTeams();
  renderTeams();
}
function bProblems() {
  const out = [];
  const used = bModels.map(m => m.slot);
  if (!bModels.length) out.push('Add at least one MoN.');
  if (new Set(used).size !== used.length) out.push('Two MoNs are in the same position.');
  bModels.forEach(m => { if (!m.key) out.push(`${m.raw || 'A MoN'} isn't in the battle data (only fully evolved MoNs).`); else if (!m.moves.length) out.push(`${m.key} needs at least one move.`); });
  return out;
}

function optList(list, cur, blank) {
  return (blank != null ? `<option value="">${blank}</option>` : '') + list.map(x => `<option value="${esc(x)}" ${x === cur ? 'selected' : ''}>${esc(x)}</option>`).join('');
}
function renderBuilder() {
  const box = $('builder');
  if (!box || !DEX) return;
  const probs = bProblems();
  $('bCheck').textContent = probs.join(' ');
  const cards = bModels.map((m, i) => {
    if (!m.key) return `<div class="bcard"><b>${esc(m.raw)}</b> isn't in the battle data. <button class="btn danger" data-act="del" data-i="${i}">REMOVE</button></div>`;
    const e = entryByKey(m.key), so = startOptions(e, m.slot), st = statsOf(e, m), g = growthOf(e, m), learned = learnedMoves(e, m);
    const rows = e.growth.rows.map(r => {
      const opts = r.kind === 'stat' ? r.options : rowOpts(r);
      const tip = x => r.kind === 'move' ? moveInfo(x) : r.kind === 'passive' ? passiveInfo(x) : x;
      return `<div class="brow"><span class="lv">Lv ${r.level}</span>${opts.map(x => `<label class="opt ${m.picks[r.level] === x ? 'on' : ''} ${x === r.secret ? 'secret' : ''}" data-tip="${esc(tip(x))}">
        <input type="radio" name="r${i}_${r.level}" data-act="pick" data-i="${i}" data-lv="${r.level}" value="${esc(x)}" ${m.picks[r.level] === x ? 'checked' : ''}>${esc(x)}</label>`).join('')}</div>`;
    }).join('');
    return `<div class="bcard">
      <div class="bhead"><img src="${e.sprite}" alt=""><div>
        <select data-act="mon" data-i="${i}">${DEX.entries.map(x => `<option value="${esc(x.key)}" ${x.key === m.key ? 'selected' : ''}>${esc(x.key)}</option>`).join('')}</select>
        <span class="houses">${houseIcons(e.houses)}</span>
        <div class="row">Position <select data-act="slot" data-i="${i}">${[1, 2, 3, 4].map(x => `<option value="${x}" ${m.slot === x ? 'selected' : ''}>${SLOT_NAME[x]}</option>`).join('')}</select>
          <button class="btn danger small" data-act="del" data-i="${i}">REMOVE</button></div>
      </div></div>
      <div class="bgrid">
        <label>Item <select data-act="item" data-i="${i}">${optList(combatItems(), m.item, 'none')}</select></label>
        <label>Vibe <select data-act="vibe" data-i="${i}"><option value="">none</option>${DEX.vibes.map(v => `<option value="${esc(v.name)}" ${v.name === m.vibe ? 'selected' : ''}>${esc(v.name)} (${v.up}+/${v.down}-)</option>`).join('')}</select></label>
        <label>Starting passive <select data-act="start" data-i="${i}"><optgroup label="Its own">${optList(so.own, m.start)}</optgroup><optgroup label="Bred from another MoN">${optList(so.bred, m.start)}</optgroup></select></label>
      </div>
      <div class="stats">${STATS.map(s => `<div><b>${s}</b> ${st[s]}${g[s] ? ` <small>+${g[s]}</small>` : ''}<select data-act="grade" data-i="${i}" data-st="${s}">${Object.keys(GRADES).map(k => `<option ${m.grades[s] === k ? 'selected' : ''}>${k}</option>`).join('')}</select></div>`).join('')}</div>
      <div class="brows">${rows}</div>
      <div class="bmoves"><b>Moves (pick 4):</b> ${learned.map(x => `<label class="opt ${m.moves.includes(x) ? 'on' : ''}" data-tip="${esc(moveInfo(x))}"><input type="checkbox" data-act="move" data-i="${i}" value="${esc(x)}" ${m.moves.includes(x) ? 'checked' : ''}>${esc(x)}</label>`).join('')}</div>
    </div>`;
  });
  if (bModels.length < 4) cards.push(`<div class="bcard add"><select data-act="add"><option value="">+ Add a MoN…</option>${DEX.entries.map(x => `<option value="${esc(x.key)}">${esc(x.key)}</option>`).join('')}</select></div>`);
  box.innerHTML = cards.join('');
}

function bFreeSlot(skip) {
  const used = bModels.filter((_, k) => k !== skip).map(m => m.slot);
  return DEFAULT_SLOTS.find(x => !used.includes(x)) || 1;
}
document.addEventListener('change', ev => {
  const el = ev.target, act = el.dataset && el.dataset.act;
  if (!act || !el.closest('#builder')) return;
  const i = +el.dataset.i, m = bModels[i];
  if (act === 'add') { const e = entryByKey(el.value); if (e) bModels.push(newModel(e, bFreeSlot())); }
  else if (act === 'mon') { const e = entryByKey(el.value); if (e) bModels[i] = newModel(e, m.slot); }
  else if (act === 'slot') {
    const x = +el.value, other = bModels.findIndex((o, k) => k !== i && o.slot === x);
    if (other >= 0) bModels[other].slot = m.slot;
    m.slot = x;
    const e = entryByKey(m.key), so = startOptions(e, m.slot);
    if (![...so.own, ...so.bred].includes(m.start)) m.start = e.growth.startPassives[0];
  }
  else if (act === 'item') m.item = el.value;
  else if (act === 'vibe') m.vibe = el.value;
  else if (act === 'start') m.start = el.value;
  else if (act === 'grade') m.grades[el.dataset.st] = el.value;
  else if (act === 'pick') {
    const e = entryByKey(m.key), old = m.picks[el.dataset.lv];
    m.picks[el.dataset.lv] = el.value;
    // a move row change swaps that move in the equipped list
    const learned = learnedMoves(e, m);
    m.moves = m.moves.map(x => x === old && !learned.includes(x) ? el.value : x).filter(x => learned.includes(x));
    m.moves = [...new Set(m.moves)];
  }
  else if (act === 'move') {
    if (el.checked && m.moves.length >= 4) { el.checked = false; $('bCheck').textContent = 'Only 4 moves: untick one first.'; return; }
    m.moves = el.checked ? [...m.moves, el.value] : m.moves.filter(x => x !== el.value);
  }
  bSave();
  renderBuilder();
});
document.addEventListener('click', ev => {
  const el = ev.target.closest('[data-act="del"]');
  if (!el || !el.closest('#builder')) return;
  bModels.splice(+el.dataset.i, 1);
  bSave();
  renderBuilder();
});
