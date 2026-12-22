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
    nickname: m.nick || '', level: 100, sparkle: e.sparkly, mon: e.builderName, item: m.item || '', vibe: vibeLabel(m.vibe), slot: m.slot,
    moves: m.moves.filter(Boolean).slice(0, 4), passives: [m.start, ...rowPassives(e, m)].filter(Boolean),
    stats: Object.fromEntries(STATS.map(s => [s, { grade: m.grades[s] || 'S', growth: String(g[s]) }])),
  };
}

/// fit a list of wanted values onto rows (one per row); returns {row level: value} or null
/// loose: values that fit nowhere are left out instead of failing the whole list
function fitRows(rows, wanted, loose) {
  const owner = {};
  const tryItem = (i, seen) => {
    for (const r of rows) {
      if (!rowOpts(r).includes(wanted[i]) || seen.has(r.level)) continue;
      seen.add(r.level);
      if (owner[r.level] == null || tryItem(owner[r.level], seen)) { owner[r.level] = i; return true; }
    }
    return false;
  };
  for (let i = 0; i < wanted.length; i++) if (!tryItem(i, new Set()) && !loose) return null;
  return Object.fromEntries(Object.entries(owner).map(([lv, i]) => [lv, wanted[i]]));
}

/// a squad entry (imported file) -> model; anything the file doesn't decide stays blank
function squadToModel(s, i) {
  const name = String(s.mon || '').replace(/^\S*\d\S*\s+/, '').trim();
  const e = entryByKey(s.sparkle ? `${name} (Sparkly)` : name);
  if (!e) return { key: null, raw: s.mon || '', slot: s.slot || DEFAULT_SLOTS[i] };
  const rows = e.growth.rows;
  const up = x => String(x || '').trim().toUpperCase();
  const moves = [...new Set((s.moves || []).map(up).filter(Boolean))];
  // a passive may be on the list twice (taken on two rows): keep every copy
  const passives = (s.passives || []).map(up).filter(Boolean);
  const without = (list, x) => { const i = list.indexOf(x); return i < 0 ? list.slice() : [...list.slice(0, i), ...list.slice(i + 1)]; };
  const picks = {};
  Object.assign(picks, fitRows(rows.filter(r => r.kind === 'move'), moves.filter(m => m !== e.growth.startingMove), true));
  // the starting passive: an own one if listed, else the one that isn't on a passive row
  let start = passives.find(p => e.growth.startPassives.includes(p));
  let rest = without(passives, start);
  let fit = fitRows(rows.filter(r => r.kind === 'passive'), rest);
  if (!fit) {   // (no starting passive and everything fits the rows: it was left blank)
    for (const p of new Set(passives)) {
      const f = fitRows(rows.filter(r => r.kind === 'passive'), without(passives, p));
      if (f) { start = p; fit = f; break; }
    }
  }
  if (!fit) {   // something isn't available any more: keep every passive that still is
    if (!start) start = rest.find(p => (DEX.bredPool || []).includes(p) && !rows.some(r => r.kind === 'passive' && rowOpts(r).includes(p)));
    fit = fitRows(rows.filter(r => r.kind === 'passive'), without(passives, start), true);
  }
  Object.assign(picks, fit);
  const pts = [];
  for (const st of STATS) for (let k = 0; k < Math.min(10, +((s.stats || {})[st] || {}).growth || 0); k++) pts.push(st);
  Object.assign(picks, fitRows(rows.filter(r => r.kind === 'stat'), pts) || {});
  const vibe = String(s.vibe || '').split(/\s/)[0];
  return {
    key: e.key, nick: String(s.nickname || '').slice(0, 20), slot: +s.slot || DEFAULT_SLOTS[i], item: up(s.item) === 'NONE' ? '' : up(s.item),
    vibe: DEX.vibes.some(v => v.name === vibe) ? vibe : '', start: start || '', picks,
    moves: moves.filter(m => learnedMoves(e, { picks }).includes(m)).slice(0, 4),
    grades: Object.fromEntries(STATS.map(st => [st, GRADES[((s.stats || {})[st] || {}).grade] ? s.stats[st].grade : 'S'])),
  };
}

/// a newly picked MoN: no moves, passives, item, vibe or growth points yet
function newModel(e, slot) {
  return { key: e.key, slot, item: '', vibe: '', start: '', picks: {}, moves: [], grades: Object.fromEntries(STATS.map(s => [s, 'S'])) };
}

const pickR = a => a[Math.floor(Math.random() * a.length)];
/// a random legal build (one pick per row, 4 of the learned moves, mostly damage moves)
function randomModel(e, slot) {
  const m = newModel(e, slot);
  for (const r of e.growth.rows) {
    const used = Object.values(m.picks), fresh = rowOpts(r).filter(x => !used.includes(x));   // no move or passive twice
    m.picks[r.level] = r.kind === 'stat' ? pickR(r.options) : pickR(fresh.length ? fresh : rowOpts(r));
  }
  const own = e.growth.startPassives, fresh = own.filter(p => !rowPassives(e, m).includes(p));
  m.start = pickR(fresh.length ? fresh : own);   // not the same passive twice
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
  const pool = MODE === 0 ? DEX.entries.filter(e => !LEGENDS.includes(e.mon)) : [...DEX.entries];   // RESTRICTED: no legendaries
  return pool.sort(() => Math.random() - .5).slice(0, 4).map((e, i) => modelToSquad(randomModel(e, DEFAULT_SLOTS[i])));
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

let bModels = [];      // the team being edited, as models (one per filled slot)
// Edits stay in the builder (bModels) until SAVE TEAM is pressed; bDirty = there are unsaved ones.
let bDirty = false;
function setDirty(on) {
  const flipped = bDirty !== on;
  bDirty = on;
  $('bSaveBtn').disabled = !on;
  $('saveBar').classList.toggle('hidden', !on);
  $('teamSync').classList.toggle('hidden', on);
  if (flipped) renderTeams();
}
/// the team as it stands in the builder, unsaved edits included
function builderSquad() { return bModels.filter(m => m.key).sort((a, b) => a.slot - b.slot).map(modelToSquad); }
function bLoad() {
  const t = activeTeam();
  const saved = (t ? t.squad : []).filter(s => s && s.mon);
  bModels = saved.map(squadToModel);
  bNote = gameUpdateNote(saved);
  setDirty(!!bNote);   // the changes still have to be saved
}
let bNote = '';
/// saved moves/passives the MoN can no longer have (a game update changed its level-up rows)
function gameUpdateNote(saved) {
  const up = x => String(x || '').trim().toUpperCase(), out = [];
  saved.forEach((s, i) => {
    const m = bModels[i];
    if (!m.key) return;
    const now = modelToSquad(m);
    const gone = [...(s.moves || []).filter(x => x && !(now.moves || []).map(up).includes(up(x))), ...(s.passives || []).filter(x => x && !(now.passives || []).map(up).includes(up(x)))];
    if (gone.length) out.push(`${m.key} lost ${gone.map(up).join(', ')}`);
  });
  return out.length ? `This team no longer fits the level-up rows: ${out.join('; ')}. Pick something new, then press SAVE TEAM.` : '';
}
function bSave() {
  const t = activeTeam();
  if (!t) return;
  t.squad = builderSquad();
  bNote = '';
  saveTeams();
  setDirty(false);
  renderTeams();
}
/// ask before an action that would drop unsaved edits
function dropEditsOk() { return !bDirty || confirm(`${activeTeam().name} has unsaved changes. Discard them?`); }
window.addEventListener('beforeunload', ev => { if (bDirty) { ev.preventDefault(); ev.returnValue = ''; } });

// ------------------------------------------------------------------ UI (the Monsterpatch Squad Builder's layout)
// Four SLOT cards (slot number = battle position), each with the MoN, SPARKLE, held item, MOVESET,
// PASSIVES and STATS, then the offensive / defensive matchup tables. Everything stays a legal build:
// moves and passives come from the level-up rows (one pick per row), passive 1 is the starting
// passive (own, or bred from another MoN), and growth points are always laid out on the stat rows.
const TYPE_COLORS = { Fireborn: '#d15c62', Atlantian: '#4b689f', Overgrowth: '#A2BA9C', Whimsical: '#d8bc6a', Nightwatch: '#874185',
  Mystic: '#DE9996', Dragoon: '#342420', Ironclad: '#808a91', Brawler: '#89514E', Normal: '#eadfc1' };
const DARK_TYPES = ['Fireborn', 'Nightwatch', 'Atlantian', 'Dragoon', 'Brawler', 'Ironclad'];
const HOUSES = ['Fireborn', 'Atlantian', 'Overgrowth', 'Whimsical', 'Nightwatch', 'Mystic', 'Dragoon', 'Ironclad', 'Brawler', 'Normal'];
const ITEM_GROUPS = { house: 'House-Only Items', houseMoves: 'House Move Items', position: 'Position Items', attack: 'Attack Items',
  battleStart: 'Battle Start Items', turnStart: 'Turn Start Items', onDamaged: 'On Damaged Items' };
const ITEM_GROUP_OF = {
  FLAMBERGE: 'house', ICICLE: 'house', 'WHITE LOTUS': 'house', PENDULUM: 'house', ANIMA: 'house', 'HEROIC SASH': 'house', BOMB: 'house', RIBBON: 'house', CLAYMORE: 'house',
  'METAL PIECE': 'houseMoves', ECTOPLASM: 'houseMoves', 'LIGHTNING SHROOM': 'houseMoves', 'VENOM FANG': 'houseMoves', 'TIDE PEARL': 'houseMoves',
  FEATHER: 'position', 'TUFT OF FUR': 'position', 'DRAGON SCALE': 'position',
  'CRYSTAL HORN': 'attack', 'MAGE HAT': 'attack', 'WAR PAINT': 'attack', 'BALL OF FIRE': 'attack',
  PLUMBERRY: 'turnStart', 'SMOOTH SHELL': 'turnStart', 'WILD MOSS': 'turnStart', 'TIME SHARD': 'turnStart',
  PEBBLES: 'onDamaged', 'SPIKY URCHIN': 'onDamaged',
};
const moveHouse = x => (DEX.moves[x] && DEX.moves[x].house) || 'Normal';
const typeIcon = h => HOUSE_ICON[h] ? `assets/House_${HOUSE_ICON[h]}.png` : '';
let tbOpen = null;          // id of the open dropdown list

const modelAt = slot => bModels.find(m => m.slot === slot && m.key);
const ensureMoves = m => { m.moves = [...(m.moves || [])]; while (m.moves.length < 4) m.moves.push(''); m.moves.length = 4; return m.moves; };

/// can these moves all be equipped together? (the starting move is free, the rest one per move row)
function movesFit(e, list) {
  const rest = list.filter(x => x && x !== e.growth.startingMove);
  return new Set(rest).size === rest.length && !!fitRows(e.growth.rows.filter(r => r.kind === 'move'), rest);
}
function setMoves(e, m, list) {
  ensureMoves(m);
  const fit = fitRows(e.growth.rows.filter(r => r.kind === 'move'), list.filter(x => x && x !== e.growth.startingMove)) || {};
  Object.assign(m.picks, fit);
  m.moves = list;
}
/// growth points the other stats hold, as a list (one entry per point), leaving out `s`
function otherPoints(g, s) { const out = []; for (const st of STATS) if (st !== s) for (let k = 0; k < g[st]; k++) out.push(st); return out; }
/// can `s` hold `v` points without moving any other stat's points? (the growth dropdowns grey out the values that can't)
function growthFits(e, g, s, v) { return !!fitRows(e.growth.rows.filter(r => r.kind === 'stat'), [...Array(v).fill(s), ...otherPoints(g, s)]); }
/// growth points: give `s` exactly `v` points; every other point stays put, and rows nobody needs stay unspent
function setGrowth(e, m, s, v) {
  const rows = e.growth.rows.filter(r => r.kind === 'stat');
  const fit = fitRows(rows, [...Array(v).fill(s), ...otherPoints(growthOf(e, m), s)]);
  if (!fit) return;
  for (const r of rows) m.picks[r.level] = fit[r.level] || '';
}
const growthMax = (e, s) => e.growth.rows.filter(r => r.kind === 'stat' && r.options.includes(s)).length;

function ddItem(attrs, inner, color, text, disabled) {
  return `<div class="tb-opt${disabled ? ' off' : ''}" ${attrs} style="background:${color || 'var(--white)'};color:${text || 'var(--black)'}">${inner}</div>`;
}
const barLabel = t => `<div class="tb-bar">${esc(t)}</div>`;
function moveOpt(slot, k, x, disabled) {
  const h = moveHouse(x), dark = DARK_TYPES.includes(h);
  return ddItem(`data-tb="move" data-slot="${slot}" data-k="${k}" data-v="${esc(x)}"`,
    `${h !== 'Normal' && typeIcon(h) ? `<img src="${typeIcon(h)}" alt="">` : ''}<span>${esc(x)}</span>`, TYPE_COLORS[h], dark ? '#eadfc1' : '#342420', disabled);
}
function moveDesc(x) {
  const d = DEX.moves[x];
  if (!d) return '';
  const h = d.house === 'Normal' || !d.house ? 'Dragoon' : d.house;
  return `<div class="tb-desc" style="border-left-color:${TYPE_COLORS[h]}">${d.power} power | ${d.trigger} trigger(s) | ${esc(d.target)} | ${esc(d.scale)} scaling | ${esc(d.house || 'Normal')} ${esc(d.pm)}${d.tag ? ` | ${esc(String(d.tag).replace(/[\[\]]/g, ''))}` : ''}<br>${d.cd} CD | ${esc(d.effect || 'none')}</div>`;
}
function passiveDesc(x) {
  const d = DEX.passives[x];
  const t = typeof d === 'string' ? d : (d && d.description) || '';
  return t ? `<div class="tb-desc" style="border-left-color:#874185">${esc(t)}</div>` : '';
}

function tbSlot(slot) {
  const m = modelAt(slot), e = m && entryByKey(m.key);
  const id = x => `${x}-${slot}`;
  const open = x => tbOpen === id(x) ? ' open' : '';
  // ---- MoN picker (searchable, sprites) + sparkle
  const bases = DEX.entries.filter(x => !x.sparkly);
  const monList = `<div class="tb-list${open('mon')}" id="${id('mon')}"><div class="tb-search"><input type="text" placeholder="Search mon..." data-tb="search" data-slot="${slot}"></div>
    ${ddItem(`data-tb="mon" data-slot="${slot}" data-v=""`, 'Clear')}
    ${bases.map(x => ddItem(`data-tb="mon" data-slot="${slot}" data-v="${esc(x.key)}" data-name="${esc(x.builderName.toLowerCase())}"`, `<img src="${x.sprite}" alt=""><span>${esc(x.builderName)}</span>`)).join('')}</div>`;
  const head = `<div class="tb-top"><input type="text" placeholder="NICKNAME" maxlength="20" value="${esc(m ? m.nick || '' : '')}" data-tb="nick" data-slot="${slot}" ${m ? '' : 'disabled'}>
      <span>Lv 100</span><label class="tb-spark"><input type="checkbox" class="sparkle-checkbox" data-tb="sparkle" data-slot="${slot}" ${e && e.sparkly ? 'checked' : ''} ${m ? '' : 'disabled'}> SPARKLE</label></div>`;
  const sprite = `<div class="tb-sprite" style="${e ? `background-image:url('${e.sprite}')` : ''}"></div>`;
  const monBox = `<div class="tb-dd"><div class="tb-pick" data-tb="toggle" data-id="${id('mon')}">${e ? `<img src="${e.sprite}" alt="">` : ''}<span>${e ? esc(e.builderName) : 'Select Mon'}</span></div>${monList}</div>`;
  const items = combatItems();
  const itemSel = `<select data-tb="item" data-slot="${slot}" ${m ? '' : 'disabled'}><option value="">Held Item</option>${Object.entries(ITEM_GROUPS).map(([g, label]) => {
    const list = items.filter(x => (ITEM_GROUP_OF[x] || 'battleStart') === g);
    return list.length ? `<optgroup label="${label}">${list.map(x => `<option value="${esc(x)}" ${m && m.item === x ? 'selected' : ''}>${esc(x)}</option>`).join('')}</optgroup>` : '';
  }).join('')}</select>`;
  const itemDesc = m && m.item && DEX.items[m.item] ? `<div class="tb-desc">${esc(DEX.items[m.item].description)}</div>` : '';
  const houses = e ? `<div class="tb-houses">${e.houses.map(h => `<div class="tb-house" style="background:${TYPE_COLORS[h]};color:${DARK_TYPES.includes(h) ? '#eadfc1' : '#342420'}"><img src="${typeIcon(h)}" alt="">${esc(h)}</div>`).join('')}</div>` : '';
  if (!e) {
    return `<div class="tb-slot"><div class="tb-title tab-slot">SLOT ${slot} <small>${SLOT_NAME[slot]}</small></div>${head}
      <div class="tb-spritesec">${sprite}<div class="tb-info">${monBox}${itemSel}</div></div></div>`;
  }
  // ---- moveset: starting move + one per move row, with a labeled bar per level
  const moves = ensureMoves(m);
  const moveRows = e.growth.rows.filter(r => r.kind === 'move');
  const moveBoxes = [0, 1, 2, 3].map(k => {
    const cur = moves[k], h = cur ? moveHouse(cur) : 'Normal', dark = DARK_TYPES.includes(h);
    const others = moves.filter((x, j) => j !== k && x);
    const can = x => !others.includes(x) && movesFit(e, [...others, x]);
    let list = ddItem(`data-tb="move" data-slot="${slot}" data-k="${k}" data-v=""`, 'Clear');
    list += barLabel('STARTING MOVE') + moveOpt(slot, k, e.growth.startingMove, !can(e.growth.startingMove));
    for (const r of moveRows) list += barLabel(`LV ${r.level}`) + rowOpts(r).map(x => moveOpt(slot, k, x, !can(x))).join('');
    return `<div><div class="tb-dd"><div class="tb-pick tb-move" data-tb="toggle" data-id="${id('mv' + k)}" style="background:${cur && h !== 'Normal' ? TYPE_COLORS[h] : 'var(--white)'};color:${cur && dark ? '#eadfc1' : '#342420'}">
      <span>${esc(cur || `Move ${k + 1}`)}</span>${cur && h !== 'Normal' && typeIcon(h) ? `<img src="${typeIcon(h)}" alt="">` : ''}</div>
      <div class="tb-list${open('mv' + k)}" id="${id('mv' + k)}">${list}</div></div>${cur ? moveDesc(cur) : ''}</div>`;
  }).join('');
  // ---- passives: 1 = starting passive, 2-4 = the passive rows
  const so = startOptions(e, slot);
  let startList = ddItem(`data-tb="start" data-slot="${slot}" data-v=""`, 'Clear') + barLabel('STARTING PASSIVES') + so.own.map(x => ddItem(`data-tb="start" data-slot="${slot}" data-v="${esc(x)}"`, esc(x))).join('');
  if (so.bred.length) startList += `<div class="tb-egg">BRED PASSIVES</div>` + so.bred.map(x => ddItem(`data-tb="start" data-slot="${slot}" data-v="${esc(x)}"`, esc(x))).join('');
  const passRows = e.growth.rows.filter(r => r.kind === 'passive');
  const pbox = (k, label, cur, list) => `<div><div class="tb-dd"><div class="tb-pick" data-tb="toggle" data-id="${id('ps' + k)}"><span>${esc(cur || label)}</span><small>${esc(label)}</small></div>
      <div class="tb-list${open('ps' + k)}" id="${id('ps' + k)}">${list}</div></div>${cur ? passiveDesc(cur) : ''}</div>`;
  const passBoxes = pbox(0, 'Starting passive', m.start, startList) + passRows.map((r, k) =>
    pbox(k + 1, `Lv ${r.level}`, m.picks[r.level], ddItem(`data-tb="pass" data-slot="${slot}" data-lv="${r.level}" data-v=""`, 'Clear') + barLabel(`LV ${r.level}`) + rowOpts(r).map(x => ddItem(`data-tb="pass" data-slot="${slot}" data-lv="${r.level}" data-v="${esc(x)}"`, esc(x))).join(''))).join('');
  // ---- stats: grade, growth (always a legal layout on the stat rows), bar, value
  const st = statsOf(e, m), g = growthOf(e, m), total = STATS.reduce((a, s) => a + g[s], 0);
  const statRows = e.growth.rows.filter(r => r.kind === 'stat').length;
  const stats = STATS.map(s => `<div class="tb-stat"><span class="k">${s}</span>
      <select data-tb="grade" data-slot="${slot}" data-st="${s}">${Object.keys(GRADES).map(x => `<option ${m.grades[s] === x ? 'selected' : ''}>${x}</option>`).join('')}</select>
      <select data-tb="growth" data-slot="${slot}" data-st="${s}" class="${g[s] >= growthMax(e, s) || !growthFits(e, g, s, g[s] + 1) ? 'full' : 'open'}" title="${g[s] >= growthMax(e, s) || !growthFits(e, g, s, g[s] + 1) ? 'No more points can go here: lower another stat on its rows first' : ''}">${Array.from({ length: growthMax(e, s) + 1 }, (_, v) => `<option ${g[s] === v ? 'selected' : ''} ${g[s] !== v && !growthFits(e, g, s, v) ? 'disabled' : ''}>${v}</option>`).join('')}</select>
      <div class="tb-sbar"><div style="width:${Math.max(0, Math.min(100, st[s] / 375 * 100))}%"></div></div><span class="v">${st[s]}</span></div>`).join('');
  const vibe = `<select data-tb="vibe" data-slot="${slot}"><option value="">No vibe</option>${DEX.vibes.map(v => `<option value="${esc(v.name)}" ${v.name === m.vibe ? 'selected' : ''}>${esc(v.name)} (${v.up}+/${v.down}-)</option>`).join('')}</select>`;
  return `<div class="tb-slot"><div class="tb-title tab-slot">SLOT ${slot} <small>${SLOT_NAME[slot]}</small></div>${head}
    <div class="tb-spritesec">${sprite}<div class="tb-info">${monBox}${itemSel}${itemDesc}</div></div>
    <div class="tb-box tb-moves"><div class="tb-title tab-moveset">MOVESET</div><div class="tb-grid">${moveBoxes}</div></div>
    <div class="tb-box tb-passes"><div class="tb-title tab-passives">PASSIVES</div><div class="tb-grid">${passBoxes}</div></div>
    ${houses}
    <div class="tb-box tb-stats"><div class="tb-title tab-stats">STATS</div>
      <div class="tb-gp">Growth Points: <b>${total}</b>/${statRows}</div>${stats}
      <div class="tb-vibe"><b>VIBE:</b> ${vibe}</div></div></div>`;
}

function houseMult(atk, defs) {
  let x = 1;
  for (const d of defs || []) {
    let b = (DEX.chart[atk] && DEX.chart[atk][d] != null) ? DEX.chart[atk][d] : 1;
    if (b === 2 && defs.includes(atk)) b = 1;
    x *= b;
  }
  return x;
}
function tbMatchups() {
  const cell = (v, good) => `<td style="${v > 1 ? `background:${good ? '#A2BA9C' : '#d15c62'}` : v < 1 ? `background:${good ? '#d15c62' : '#A2BA9C'}` : ''}">${v}</td>`;
  let off = '<table class="tb-mx"><thead><tr><th rowspan="2">TYPE</th>' + [1, 2, 3, 4].map(n => `<th colspan="4">Slot ${n}</th>`).join('') + '<th rowspan="2">NET</th></tr><tr>'
    + [1, 2, 3, 4].map(() => [1, 2, 3, 4].map(k => `<th>Move ${k}</th>`).join('')).join('') + '</tr></thead><tbody>';
  for (const t of HOUSES) {
    let net = 1, row = '';
    for (const n of [1, 2, 3, 4]) {
      const m = modelAt(n), mv = m ? ensureMoves(m) : ['', '', '', ''];
      for (const x of mv) {
        const d = x && DEX.moves[x];
        const v = d && d.type === 'Damage' ? houseMult(d.house || 'Normal', [t]) : 1;
        net *= v; row += cell(v, true);
      }
    }
    off += `<tr><td class="rh">${t}</td>${row}${cell(net, true)}</tr>`;
  }
  off += '</tbody></table>';
  let def = '<table class="tb-mx"><thead><tr><th>TYPE</th>' + [1, 2, 3, 4].map(n => `<th>Slot ${n}</th>`).join('') + '<th>NET</th></tr></thead><tbody>';
  for (const t of HOUSES) {
    let net = 1, row = '';
    for (const n of [1, 2, 3, 4]) {
      const m = modelAt(n), e = m && entryByKey(m.key);
      const v = e ? houseMult(t, e.houses) : 1;
      net *= v; row += cell(v, false);
    }
    def += `<tr><td class="rh">${t}</td>${row}${cell(net, false)}</tr>`;
  }
  def += '</tbody></table>';
  return `<div class="tb-side tb-off"><h3>OFFENSIVE MATCHUPS</h3>${off}</div><div class="tb-side tb-def"><h3>DEFENSIVE MATCHUPS</h3>${def}</div>`;
}

function bProblems() {
  const out = [];
  if (!bModels.some(m => m.key)) out.push('Add at least one MoN.');
  bModels.forEach(m => { if (!m.key) out.push(`${m.raw || 'A MoN'} isn't in the battle data (only fully evolved MoNs).`); else if (!m.moves.some(Boolean)) out.push(`${m.key} needs at least one move.`); });
  return out;
}
function renderBuilder() {
  const box = $('builder');
  if (!box || !DEX) return;
  $('bCheck').textContent = [bNote, ...bProblems()].filter(Boolean).join(' ');
  const keep = box.scrollTop;
  box.innerHTML = `<div class="tb-grid2">${[1, 2, 3, 4].map(tbSlot).join('')}</div><div class="tb-mz">MATCHUP ZONE</div>${tbMatchups()}`;
  box.scrollTop = keep;
}
function tbChanged() { setDirty(true); renderBuilder(); }

document.addEventListener('click', ev => {
  const builder = $('builder');
  if (!builder || !builder.contains(ev.target)) { if (tbOpen) { tbOpen = null; renderBuilder(); } return; }
  const el = ev.target.closest('[data-tb]');
  if (!el) { if (tbOpen && !ev.target.closest('.tb-list')) { tbOpen = null; renderBuilder(); } return; }
  const act = el.dataset.tb, slot = +el.dataset.slot;
  // dropdowns, checkboxes and text boxes are handled by the change/input listeners; redrawing here would close them
  if (act === 'search' || el.classList.contains('off') || /^(SELECT|INPUT|OPTION|TEXTAREA)$/.test(el.tagName)) return;
  if (act === 'toggle') {
    tbOpen = tbOpen === el.dataset.id ? null : el.dataset.id;
    renderBuilder();
    const s = tbOpen && document.querySelector(`#${tbOpen} input[data-tb="search"]`);
    if (s) s.focus();
    return;
  }
  tbOpen = null;
  let m = modelAt(slot);
  const v = el.dataset.v;
  if (act === 'mon') {
    const nick = m ? m.nick || '' : '';   // the slot's nickname stays when its MoN is changed
    bModels = bModels.filter(x => x.slot !== slot);
    const e = v && entryByKey(v);
    if (e) { const n = newModel(e, slot); n.moves = [...n.moves]; n.nick = nick; bModels.push(n); }
    return tbChanged();
  }
  if (!m) return renderBuilder();
  const e = entryByKey(m.key);
  if (act === 'move') {
    const list = ensureMoves(m).slice();
    list[+el.dataset.k] = v;
    setMoves(e, m, list);
  } else if (act === 'start') m.start = v;
  else if (act === 'pass') m.picks[el.dataset.lv] = v;
  tbChanged();
});
document.addEventListener('input', ev => {
  const el = ev.target;
  if (!el.closest || !el.closest('#builder')) return;
  if (el.dataset.tb === 'search') {
    const q = el.value.trim().toLowerCase();
    el.closest('.tb-list').querySelectorAll('[data-name]').forEach(o => { o.style.display = !q || o.dataset.name.includes(q) ? '' : 'none'; });
  } else if (el.dataset.tb === 'nick') {
    const m = modelAt(+el.dataset.slot);
    if (m) { m.nick = el.value.slice(0, 20); setDirty(true); }
  }
});
document.addEventListener('change', ev => {
  const el = ev.target, act = el.dataset && el.dataset.tb;
  if (!act || !el.closest('#builder') || act === 'nick' || act === 'search') return;
  const slot = +el.dataset.slot, m = modelAt(slot);
  if (!m) return;
  const e = entryByKey(m.key);
  if (act === 'sparkle') {
    const other = entryByKey(el.checked ? `${e.mon} (Sparkly)` : e.mon);
    if (other) {
      // keep the build (whatever the other version can also have)
      const n = squadToModel({ ...modelToSquad(m), sparkle: other.sparkly, mon: other.builderName }, 0);
      bModels[bModels.indexOf(m)] = n;
    }
  } else if (act === 'item') m.item = el.value;
  else if (act === 'vibe') m.vibe = el.value;
  else if (act === 'grade') m.grades[el.dataset.st] = el.value;
  else if (act === 'growth') setGrowth(e, m, el.dataset.st, +el.value);
  tbChanged();
});
