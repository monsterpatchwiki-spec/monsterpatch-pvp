// Lobby: tabs, saved teams, accounts, ranked queue, friendly rooms, practice, live leaderboard, admin.
'use strict';
let ME = null;            // logged-in account (null = guest)
let MAIL = false;         // password reset emails available
let TEAMS = [];           // [{name, squad}]
let ACTIVE = 0;
let queueOn = false;
let curTab = 'ranked';

function lobbyMsg(t, good) {
  const m = $('lobbyMsg');
  // team rule errors: point to the builder, which lays the team out on the game's rows
  if (t && !good && /level-up row|can't learn|can't have|bred|growth points|can only have|passives can't/.test(t)) t += ' Open TEAM BUILDER to fix this team.';
  m.textContent = t || ''; m.classList.toggle('good', !!good);
}

// ------------------------------------------------------------------ saved teams
function loadTeams() {
  try { TEAMS = JSON.parse(localStorage.getItem('mppvp_teams') || '[]'); } catch { TEAMS = []; }
  if (!Array.isArray(TEAMS)) TEAMS = [];
  // the old single saved team becomes the first saved team
  const old = localStorage.getItem('mppvp_team');
  if (!TEAMS.length && old) { try { const s = JSON.parse(old); if (Array.isArray(s)) TEAMS.push({ name: 'Team 1', squad: s }); } catch { } }
  if (!TEAMS.length) TEAMS.push({ name: 'Team 1', squad: [] });
  ACTIVE = Math.min(+localStorage.getItem('mppvp_active') || 0, TEAMS.length - 1);
}
// Two kinds of ready-made team: randomTeam() (truly random, legal) and simTeam() (one of the sim's top 100
// 4v4 teams of that mode, see tools/export_ai_teams.py). Both follow the chosen mode: RESTRICTED has no
// legendaries. vs AI: RANDOM TEAM = random, SIM TEAM = sim; the builder's RANDOM TEAM = 50/50.
let AI_TEAMS = null;
async function simTeam() {
  if (!AI_TEAMS) AI_TEAMS = await (await fetch('ai_teams.json')).json();
  const pool = AI_TEAMS[MODES[MODE].id], t = pool[Math.floor(Math.random() * pool.length)];
  return t.map(m => modelToSquad({ ...m, grades: {} })).filter(Boolean);
}
function saveTeams() {
  localStorage.setItem('mppvp_teams', JSON.stringify(TEAMS));
  localStorage.setItem('mppvp_active', String(ACTIVE));
  localStorage.removeItem('mppvp_synced');   // set again once the account has this version
  if (ME) { localStorage.setItem('mppvp_owner', ME.name); pushTeams(); } else syncNote('Saved on this device. Log in to keep your teams on your account.');
}
// logged in: the account keeps the teams (sent a moment after each save), this device keeps a copy
let pushTimer = null;
function syncNote(t) { const n = $('teamSync'); if (n) n.textContent = t; }
function pushTeams() {
  clearTimeout(pushTimer);
  syncNote('Saving to your account…');
  const mine = pushTimer = setTimeout(async () => {
    try { await api('/api/teams', { teams: TEAMS, active: ACTIVE }); if (mine === pushTimer && ME) localStorage.setItem('mppvp_synced', ME.name); syncNote(`Saved to ${ME ? ME.name : 'your account'}.`); }
    catch (e) { syncNote('Not saved to your account: ' + e.message); }
  }, 700);
}
/// a squad as text with its fields in a fixed order (the server sends them back in another order)
function squadKey(t) {
  const sort = x => Array.isArray(x) ? x.map(sort) : x && typeof x === 'object' ? Object.fromEntries(Object.keys(x).sort().map(k => [k, sort(x[k])])) : x;
  return JSON.stringify(sort(t.squad || []));
}
/// after logging in: load the account's teams, adding any teams from this device it doesn't have yet
/// (none when this device's copy is already the account's: then the account's list is the newer one)
async function pullTeams() {
  if (!ME) { syncNote('Log in to keep your teams on your account.'); return; }
  let r;
  try { r = await api('/api/teams'); } catch (e) { syncNote('Could not load your account teams: ' + e.message); return; }
  const key = squadKey, editing = bDirty ? activeTeam() : null;
  const server = Array.isArray(r.teams) ? r.teams : [];
  const have = new Set(server.map(key));
  // device teams are only added when they were made as a guest, never when they belong to another account
  const owner = localStorage.getItem('mppvp_owner');
  const extra = localStorage.getItem('mppvp_synced') === ME.name || (owner && owner !== ME.name) ? [] : TEAMS.filter(t => (t.squad || []).length && !have.has(key(t)));
  // drop exact copies (same name and same squad), which an earlier bug added on every page load
  const seen = new Set(), all = [...server, ...extra], same = t => t.name + key(t);
  const merged = all.filter(t => !(t.squad || []).length || (!seen.has(same(t)) && seen.add(same(t)))).slice(0, 50);
  const was = server[+r.active || 0];
  TEAMS = merged.length ? merged : [{ name: 'Team 1', squad: [] }];
  ACTIVE = was ? Math.max(0, TEAMS.findIndex(t => same(t) === same(was))) : 0;
  if (editing) { // unsaved edits in the builder: stay on the team they belong to
    let i = TEAMS.findIndex(t => key(t) === key(editing));
    if (i < 0) { TEAMS.push({ name: editing.name, squad: [] }); i = TEAMS.length - 1; }
    ACTIVE = i;
  }
  localStorage.setItem('mppvp_teams', JSON.stringify(TEAMS));
  localStorage.setItem('mppvp_active', String(ACTIVE));
  localStorage.setItem('mppvp_owner', ME.name);
  if (extra.length || !server.length || merged.length !== server.length) pushTeams();
  else { localStorage.setItem('mppvp_synced', ME.name); syncNote(`Saved to ${ME.name}.`); }
  renderTeams();
  if (curTab === 'builder' && !bDirty) { bLoad(); renderBuilder(); }
}
/// logging out (or deleting the account): this device forgets that account's teams
function clearDeviceTeams() {
  clearTimeout(pushTimer);
  ['mppvp_teams', 'mppvp_active', 'mppvp_synced', 'mppvp_owner', 'mppvp_team'].forEach(k => localStorage.removeItem(k));
  TEAMS = [{ name: 'Team 1', squad: [] }]; ACTIVE = 0;
  bLoad();   // drops unsaved builder edits too
  renderTeams();
  if (curTab === 'builder') renderBuilder();
  syncNote('Log in to keep your teams on your account.');
}
function activeTeam() { return TEAMS[ACTIVE] || null; }
function teamOut() { return ((activeTeam() || {}).squad || []).filter(s => s && s.mon).map((s, i) => ({ ...s, slot: s.slot || DEFAULT_SLOTS[i] })); }

function entryOf(slot) {
  if (!DEX || !slot.mon) return null;
  const name = slot.mon.replace(/^\S*\d\S*\s+/, '').trim();
  return DEX.entries.find(e => e.key === (slot.sparkle ? `${name} (Sparkly)` : name)) || null;
}
/// the team picker and read-only team cards shown on the play tabs
function renderTeams() {
  const opts = TEAMS.map((t, i) => `<option value="${i}" ${i === ACTIVE ? 'selected' : ''}>${esc(t.name)} (${(t.squad || []).filter(s => s && s.mon).length})</option>`).join('');
  document.querySelectorAll('.teampick').forEach(p => {
    p.innerHTML = `<div class="row"><select class="teamSel">${opts}</select><button class="btn small" data-goto="builder">EDIT TEAMS</button></div>${bDirty ? '<p class="note">This team has unsaved changes in the TEAM BUILDER. Battles use the saved version below.</p>' : ''}`;
  });
  $('bTeams').innerHTML = opts;
  const squad = teamOut();
  const html = !squad.length ? '<p class="note">This team is empty. Build one in the TEAM BUILDER tab.</p>' : squad.map((s, i) => {
    const e = entryOf(s);
    if (!e) return `<div class="tcard" style="order:${+s.slot || 0}"><div></div><div><b>${esc(s.mon)}</b> <span class="msg">not in battle data</span></div></div>`;
    const m = squadToModel(s, i), st = statsOf(e, m), g = growthOf(e, m);
    const mv = x => { const d = DEX.moves[x] || {}, h = d.house || 'Normal';
      return `<span class="chip mvc" style="background:${TYPE_COLORS[h]};color:${DARK_TYPES.includes(h) ? '#eadfc1' : '#342420'}" data-tip="${esc(moveInfo(x))}">${esc(x)}<small>${d.power ? ' ' + d.power : ''}${d.cd ? ' · CD' + d.cd : ''}</small></span>`; };
    const pas = (s.passives || []).filter(Boolean);
    return `<div class="tcard" style="order:${+s.slot || 0}"><div><img src="${e.sprite}" alt=""><div class="note tslot">${SLOT_NAME[s.slot] || ''}</div></div><div>
      <b>${esc(s.nickname || e.key)}</b>${s.nickname ? ` <span class="note">${esc(e.key)}</span>` : ''}
      <div class="tline">${e.houses.map(h => `<span class="hchip" style="background:${TYPE_COLORS[h]};color:${DARK_TYPES.includes(h) ? '#eadfc1' : '#342420'}">${houseIcons([h])}${esc(h)}</span>`).join('')}</div>
      <div class="tlabel">Moves</div><div class="chips">${(s.moves || []).filter(Boolean).map(mv).join('')}</div>
      <div class="tlabel">Passives</div><div class="chips">${pas.map((p, k) => `<span class="chip${k === 0 ? ' start' : ''}" data-tip="${esc(passiveInfo(p))}">${k === 0 ? '★ ' : ''}${esc(p)}</span>`).join('')}</div>
      <div class="tlabel">Item · Vibe</div><div class="chips">${s.item ? `<span class="chip" data-tip="${esc(itemInfo(s.item))}">${esc(s.item)}</span>` : '<span class="note">no item</span>'}${s.vibe ? `<span class="chip">${esc(s.vibe)}</span>` : ''}</div>
      ${s.item && DEX.items[s.item] ? `<div class="tdesc">${esc(DEX.items[s.item].description)}</div>` : ''}
      <div class="tstats">${STATS.map(k => `<div><span>${k}</span><b>${st[k]}</b>${g[k] ? `<small>+${g[k]}</small>` : ''}${m.grades[k] && m.grades[k] !== 'S' ? `<i>${m.grades[k]}</i>` : ''}</div>`).join('')}</div>
    </div></div>`;
  }).join('');
  document.querySelectorAll('.teamview').forEach(v => v.innerHTML = html);
  modeWarning();
}
document.addEventListener('change', ev => {
  if (ev.target.classList.contains('teamSel') || ev.target.id === 'bTeams') {
    if (!dropEditsOk()) { renderTeams(); return; }
    ACTIVE = +ev.target.value; saveTeams(); renderTeams(); bLoad(); renderBuilder();
  }
});
$('bNew').onclick = () => { if (!dropEditsOk()) return; TEAMS.push({ name: `Team ${TEAMS.length + 1}`, squad: [] }); ACTIVE = TEAMS.length - 1; saveTeams(); renderTeams(); bLoad(); renderBuilder(); };
$('bRename').onclick = () => { const n = prompt('Team name', activeTeam().name); if (n && n.trim()) { activeTeam().name = n.trim().slice(0, 30); saveTeams(); renderTeams(); } };
$('bCopy').onclick = () => { if (!dropEditsOk()) return; TEAMS.push({ name: activeTeam().name + ' copy', squad: JSON.parse(JSON.stringify(activeTeam().squad)) }); ACTIVE = TEAMS.length - 1; saveTeams(); renderTeams(); bLoad(); renderBuilder(); };
document.querySelectorAll('.saveTeam').forEach(b => { b.onclick = () => bSave(); });
$('bDiscard').onclick = () => { if (dropEditsOk()) { bLoad(); renderBuilder(); } };
$('bDelete').onclick = () => {
  if (!confirm(`Delete ${activeTeam().name}?`)) return;
  TEAMS.splice(ACTIVE, 1);
  if (!TEAMS.length) TEAMS.push({ name: 'Team 1', squad: [] });
  ACTIVE = 0; saveTeams(); renderTeams(); bLoad(); renderBuilder();
};
function loadSquadText(t) {
  try {
    const s = JSON.parse(t);
    if (!Array.isArray(s)) throw 0;
    bModels = s.filter(x => x && x.mon).slice(0, 4).map(squadToModel);
    tbChanged();
    lobbyMsg('Team imported. Press SAVE TEAM to keep it.', true);
  } catch { lobbyMsg('That is not a team builder squad file.'); }
}
$('btnImport').onclick = () => {
  const inp = document.createElement('input');
  inp.type = 'file'; inp.accept = 'application/json,.json';
  inp.onchange = () => { const f = inp.files[0]; if (f && f.size < 200000) f.text().then(loadSquadText); };
  inp.click();
};
$('btnPaste').onclick = () => {
  const b = $('pasteBox');
  if (b.classList.contains('hidden')) { b.classList.remove('hidden'); b.focus(); return; }
  if (b.value.trim()) loadSquadText(b.value);
  b.value = ''; b.classList.add('hidden');
};
$('bExport').onclick = () => {
  const a = document.createElement('a');
  a.href = URL.createObjectURL(new Blob([JSON.stringify(builderSquad(), null, 2)], { type: 'application/json' }));
  a.download = (activeTeam().name || 'team').replace(/[^\w -]/g, '') + '.json';
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 1000);
};
$('btnRandom').onclick = async () => {
  if (bModels.length && !confirm(`Replace ${activeTeam().name} with a random team? It is only kept if you press SAVE TEAM.`)) return;
  let squad;
  try { squad = Math.random() < 0.5 ? randomTeam() : await simTeam(); } catch { squad = randomTeam(); }   // sim teams didn't load
  bModels = squad.map(squadToModel);
  tbChanged();
};

// ------------------------------------------------------------------ ranked modes
// two ladders, each with its own queue, rating and leaderboard: 0 = restricted (no legendaries), 1 = unrestricted (every MoN)
const MODES = [{ id: 'restricted', name: 'RESTRICTED' }, { id: 'unrestricted', name: 'UNRESTRICTED' }];
const LEGENDS = ['Raivern', 'Wrathalisk', 'Lycana'];
let MODE = localStorage.getItem('mppvp_mode') === '1' ? 1 : 0, lastBoard = null;
const wld = r => `${r.wins}-${r.losses}-${r.draws}`;
function modeWarning() {
  const l = MODE === 0 && teamOut().map(s => (entryOf(s) || {}).mon).find(x => LEGENDS.includes(x));
  document.querySelectorAll('.modewarn').forEach(x => { x.textContent = l ? `${l} is a legendary, so this team can't play RESTRICTED.` : ''; });
}
function renderMode() {
  document.querySelectorAll('[data-mode]').forEach(b => b.classList.toggle('on', +b.dataset.mode === MODE));
  document.querySelectorAll('.modename').forEach(x => { x.textContent = MODES[MODE].name; });
  if (ME) { const r = ME.rank[MODE]; $('rankedMe').textContent = `Playing as ${ME.name} (rating ${r.rating}, ${wld(r)}).`; }
  modeWarning();
  renderBoard();
}
document.addEventListener('click', ev => {
  const b = ev.target.closest('[data-mode]');
  if (!b) return;
  MODE = +b.dataset.mode;
  localStorage.setItem('mppvp_mode', MODE);
  renderMode();
});

// ------------------------------------------------------------------ tabs
function showTab(t) {
  if (t === 'admin' && !(ME && ME.admin)) t = 'ranked';
  curTab = t;
  document.querySelectorAll('.tab').forEach(s => s.classList.toggle('hidden', s.id !== 'tab-' + t));
  document.querySelectorAll('#tabs button').forEach(b => b.classList.toggle('on', b.dataset.tab === t));
  lobbyMsg('');
  if (t === 'builder' && bDirty) renderBuilder();   // keep the unsaved edits
  else if (t === 'builder') {
    bLoad();
    // compared without what doesn't matter: how the MoN's name is written, letter case, spaces, order
    const U = v => String(v || '').trim().toUpperCase();
    const sig = list => JSON.stringify(list.map(x => [(entryOf(x) || {}).key || U(x.mon), +x.slot, [...(x.moves || [])].filter(Boolean).map(U).sort(), [...(x.passives || [])].filter(Boolean).map(U).sort(),
      STATS.map(k => +((x.stats || {})[k] || {}).growth || 0)]));
    const before = sig(teamOut());
    const after = sig(bModels.filter(m => m.key).map(modelToSquad));
    if (before !== after && !bNote) {
      // say exactly what the builder changed, MoN by MoN
      const saved = teamOut(), now = bModels.filter(m => m.key).map(modelToSquad), up = x => String(x || '').trim().toUpperCase();
      const nm = s => (entryOf(s) || {}).key || String(s.mon || '?');
      const diffs = saved.map(s => {
        const n = now.find(x => +x.slot === +s.slot && nm(x) === nm(s)) || now.find(x => nm(x) === nm(s));
        if (!n) return `${nm(s)}: not found in the game data`;
        const lost = k => (s[k] || []).filter(x => x && !(n[k] || []).map(up).includes(up(x)));
        const got = k => (n[k] || []).filter(x => x && !(s[k] || []).map(up).includes(up(x)));
        const g = STATS.filter(k => (+((s.stats || {})[k] || {}).growth || 0) !== (+((n.stats || {})[k] || {}).growth || 0));
        const parts = [...lost('moves').map(x => `-${x}`), ...got('moves').map(x => `+${x}`), ...lost('passives').map(x => `-${x}`), ...got('passives').map(x => `+${x}`),
          ...(g.length ? [`growth ${g.join('/')}`] : []), ...(+n.slot !== +s.slot ? [`slot ${s.slot}→${n.slot}`] : [])];
        return parts.length ? `${nm(s)}: ${parts.join(', ')}` : '';
      }).filter(Boolean);
      setDirty(true);
      lobbyMsg('This team had picks the game does not allow together (more than one from a level-up row). It has been laid out on the game\'s rows: check its moves and passives, then press SAVE TEAM.' + (diffs.length ? ' Changed: ' + diffs.join('; ') + '.' : ''), true);
    }
    renderBuilder();
  }
  if (t === 'admin') adminSearch();
}
document.addEventListener('click', ev => {
  const b = ev.target.closest('[data-tab],[data-goto]');
  if (!b || !b.closest('header, #lobby')) return;
  ev.preventDefault();
  if (sess) return;   // in a battle
  showTab(b.dataset.tab || b.dataset.goto);
});

// ------------------------------------------------------------------ account
function renderAccount() {
  $('acct').innerHTML = ME
    ? `<a href="#" data-goto="account">${esc(ME.name)}</a> <span class="note" title="Rating: restricted / unrestricted">${ME.rank[0].rating} / ${ME.rank[1].rating}</span>`
    : `<a href="#" data-goto="account">LOG IN / SIGN UP</a>`;
  $('acctOut').classList.toggle('hidden', !!ME);
  $('acctOut2').classList.toggle('hidden', !!ME);
  $('acctIn').classList.toggle('hidden', !ME);
  $('tabAdmin').classList.toggle('hidden', !(ME && ME.admin));
  $('rankedOut').classList.toggle('hidden', !!ME);
  $('rankedIn').classList.toggle('hidden', !ME);
  document.querySelectorAll('.guestonly').forEach(x => x.classList.toggle('hidden', !!ME));
  $('lnkForgot').classList.toggle('hidden', !MAIL);
  if (ME) {
    $('acctInfo').textContent = `${ME.name}${ME.admin ? ' (admin)' : ''} · ` + MODES.map((m, i) => `${m.name}: rating ${ME.rank[i].rating}, ${wld(ME.rank[i])}`).join(' · ');
  }
  renderMode();
}
async function refreshMe() {
  try { const r = await api('/api/me'); ME = r.me; MAIL = r.mail; } catch { ME = null; }
  renderAccount();
}
function setMe(r) { ME = r.me; renderAccount(); pullTeams(); WS.reset(); }
$('btnLogin').onclick = async () => {
  try { setMe(await api('/api/login', { name: $('liName').value.trim(), password: $('liPass').value })); $('liPass').value = ''; showTab('ranked'); lobbyMsg(`Logged in as ${ME.name}.`, true); }
  catch (e) { lobbyMsg(e.message); }
};
$('liPass').onkeydown = e => { if (e.key === 'Enter') $('btnLogin').click(); };
$('btnSignup').onclick = async () => {
  try { setMe(await api('/api/signup', { name: $('suName').value.trim(), email: $('suEmail').value.trim(), password: $('suPass').value })); $('suPass').value = ''; showTab('ranked'); lobbyMsg(`Welcome, ${ME.name}!`, true); }
  catch (e) { lobbyMsg(e.message); }
};
$('btnDelete').onclick = async () => {
  if (!$('delPass').value) return lobbyMsg('Type your password first.');
  if (!confirm(`Delete ${ME.name} for good? This can't be undone.`)) return;
  try { await api('/api/delete_account', { password: $('delPass').value }); $('delPass').value = ''; ME = null; queueOn = false; clearDeviceTeams(); renderAccount(); showTab('ranked'); lobbyMsg('Your account was deleted.', true); WS.reset(); }
  catch (e) { lobbyMsg(e.message); }
};
$('btnLogout').onclick = async () => { clearTimeout(pushTimer); await api('/api/logout', {}).catch(() => { }); ME = null; queueOn = false; clearDeviceTeams(); renderAccount(); showTab('ranked'); WS.reset(); };
$('lnkForgot').onclick = e => { e.preventDefault(); $('forgotBox').classList.toggle('hidden'); };
$('btnForgot').onclick = async () => {
  try { const r = await api('/api/forgot', { email: $('fgEmail').value.trim() }); lobbyMsg(r.msg, true); } catch (e) { lobbyMsg(e.message); }
};
$('btnChangePw').onclick = async () => {
  try { await api('/api/password', { old: $('cpOld').value, password: $('cpNew').value }); $('cpOld').value = $('cpNew').value = ''; lobbyMsg('Password changed. Other devices were logged out.', true); }
  catch (e) { lobbyMsg(e.message); }
};
let resetToken = null;
$('btnReset').onclick = async () => {
  try { setMe(await api('/api/reset', { token: resetToken, password: $('rsPass').value })); $('resetBox').classList.add('hidden'); lobbyMsg('New password saved. You are logged in.', true); showTab('ranked'); }
  catch (e) { lobbyMsg(e.message); }
};

// ------------------------------------------------------------------ ranked
async function queueLoop() {
  let v = 0;
  while (queueOn && !sess) {
    let r;
    try { r = (await WS.next('queue', { queue: true })) || await api(`/api/queue?v=${v}`); } catch (e) { lobbyMsg(e.message); queueOn = false; break; }
    v = r.v;
    if (r.game) { queueOn = false; renderQueue(); enterRoom(r.game); return; }
    if (!r.queued) { queueOn = false; break; }
    $('queueInfo').textContent = `Searching ${(MODES[r.mode] || {}).name || ''}… ${r.waited || 0}s · ${r.inQueue} in the queue`;
  }
  WS.stop('queue', { queue: false });
  renderQueue();
}
function renderQueue() {
  $('btnQueue').classList.toggle('hidden', queueOn);
  $('btnUnqueue').classList.toggle('hidden', !queueOn);
  if (!queueOn) $('queueInfo').textContent = '';
}
$('btnQueue').onclick = async () => {
  try {
    const r = await api('/api/queue/join', { team: teamOut(), mode: MODES[MODE].id });
    if (r.room) { enterRoom(r); return; }   // already in a ranked battle: go back to it
    queueOn = true; renderQueue(); $('queueInfo').textContent = 'Searching…'; queueLoop();
  } catch (e) { lobbyMsg(e.message); }
};
$('btnUnqueue').onclick = async () => { queueOn = false; renderQueue(); await api('/api/queue/leave', {}).catch(() => { }); };

// ------------------------------------------------------------------ friendly + practice
$('pname').value = localStorage.getItem('mppvp_name') || '';
$('pname').oninput = () => localStorage.setItem('mppvp_name', $('pname').value);
$('btnCreate').onclick = async () => {
  try {
    const r = await api('/api/create', { name: $('pname').value, team: teamOut() });
    enterRoom(r);
    $('waitBox').classList.remove('hidden');
    $('waitCode').textContent = r.room;
    $('shareLink').value = `${location.origin}${location.pathname}?room=${r.room}`;
  } catch (e) { lobbyMsg(e.message); }
};
$('btnJoin').onclick = async () => {
  try { enterRoom(await api('/api/join', { room: $('joinCode').value.trim().toUpperCase(), name: $('pname').value, team: teamOut() })); }
  catch (e) { lobbyMsg(e.message); }
};
$('btnCopy').onclick = () => { navigator.clipboard.writeText($('shareLink').value); $('btnCopy').textContent = 'COPIED'; };
// who plays the other side: the Princess AI (the sim's) or the game's own boss AI
let aiKind = localStorage.getItem('mppvp_ai') === 'game' ? 'game' : 'princess';
function showAiPick() {
  for (const b of $('aiPick').children) {
    b.classList.toggle('on', b.dataset.ai === aiKind);
    b.setAttribute('aria-pressed', b.dataset.ai === aiKind);
  }
}
for (const b of $('aiPick').children) b.onclick = () => { aiKind = b.dataset.ai; localStorage.setItem('mppvp_ai', aiKind); showAiPick(); };
showAiPick();
async function playAI(hard) {
  try { enterRoom(await api('/api/create', { name: $('pname').value, team: teamOut(), vsai: true, ai: aiKind, mode: MODES[MODE].id, aiTeam: hard ? await simTeam() : randomTeam() })); }
  catch (e) { lobbyMsg(e.message); }
}
$('btnEasy').onclick = () => playAI(false);
$('btnHard').onclick = () => playAI(true);

// battle buttons
// leaving a finished battle: forget the saved session first, or boot would resume straight back into the room
$('btnLobby').onclick = () => { sessionStorage.removeItem('mppvp_sess'); history.replaceState(null, '', location.pathname + '#' + (ranked ? 'ranked' : curTab)); location.reload(); };
$('btnForfeit').onclick = async () => { if (sess && confirm('Forfeit this battle?')) await api('/api/forfeit', { room: sess.room }, sess.token).catch(() => { }); };
$('btnCancel').onclick = () => { pickMove = null; renderActions(); };

// ------------------------------------------------------------------ leaderboard (live)
async function boardLoop() {
  let v = 0;
  for (;;) {
    let r;
    try { r = (await WS.next('board', { board: true })) || await api(`/api/leaderboard?v=${v}`); } catch { await sleep(5000); continue; }
    v = r.v;
    lastBoard = r;
    renderBoard();
    if (ME && r.modes.some((m, i) => { const mine = m.top.find(u => u.me); return mine && mine.rating !== ME.rank[i].rating; })) refreshMe();
  }
}
/// draw both leaderboard tables for the chosen mode
function renderBoard() {
  if (!lastBoard) return;
  const r = { ...lastBoard.modes[MODE], players: lastBoard.players };
  $('boardInfo').textContent = `${r.players} ranked players · ${r.live} battles live · ${r.inQueue} searching${r.myRank ? ` · you are #${r.myRank}` : ''}`;
  $('boardBody').innerHTML = r.top.length ? r.top.map(u => `<tr class="${u.me ? 'me' : ''}"><td>${u.rank}</td><td>${esc(u.name)}</td><td>${u.rating}</td><td>${u.wins}</td><td>${u.losses}</td><td>${u.draws}</td></tr>`).join('')
    : '<tr><td colspan="6" class="note">No players yet. Sign up to be the first!</td></tr>';
  // the small board on the RANKED tab: top 10, plus your own row if you're further down
  const row = u => `<tr class="${u.me ? 'me' : ''}"><td>${u.rank}</td><td>${esc(u.name)}</td><td>${u.rating}</td><td>${u.wins}-${u.losses}-${u.draws}</td></tr>`;
  const mineRow = r.top.find(u => u.me);
  $('miniInfo').textContent = `${r.players} ranked players · ${r.live} live · ${r.inQueue} searching`;
  $('miniBody').innerHTML = r.top.length ? r.top.slice(0, 10).map(row).join('') + (mineRow && mineRow.rank > 10 ? `<tr><td colspan="4" class="note">…</td></tr>${row(mineRow)}` : '')
    : '<tr><td colspan="4" class="note">No players yet. Sign up to be the first!</td></tr>';
}

// ------------------------------------------------------------------ admin
const when = t => new Date(t * 1000).toLocaleString();
function adminLocked(on) { $('staffLock').classList.toggle('hidden', !on); $('staffMain').classList.toggle('hidden', on); if (on) for (const x of ['staffUsers', 'staffMatches', 'staffTeams', 'staffLog']) $(x).innerHTML = ''; }
$('staffUnlock').onclick = async () => {
  const password = $('staffPass').value;
  $('staffPass').value = '';
  $('staffLockMsg').textContent = '';
  try { await api('/api/admin/unlock', { password }); adminSearch(); } catch (e) { $('staffLockMsg').textContent = e.message; }
};
$('staffPass').onkeydown = e => { if (e.key === 'Enter') $('staffUnlock').click(); };
async function adminSearch() {
  try {
    const r = await api(`/api/admin/users?q=${encodeURIComponent($('staffQ').value.trim())}`);
    adminLocked(false);
    $('staffUsers').innerHTML = r.users.map(u => `<tr class="${u.banned ? 'banned' : ''}"><td>${esc(u.name)}</td><td>${esc(u.email)}</td>${u.rank.map(r => `<td style="white-space:nowrap">${r.rating} (${wld(r)})</td>`).join('')}
      <td>${u.banned ? 'BANNED' + (u.reason ? ': ' + esc(u.reason) : '') : 'ok'}</td>
      <td class="acts"><button class="btn small" data-staff="matches" data-u="${esc(u.name)}">MATCHES</button>
      ${u.banned ? `<button class="btn small" data-staff="unban" data-u="${esc(u.name)}">UNBAN</button>` : `<button class="btn small danger" data-staff="ban" data-u="${esc(u.name)}">BAN</button>`}
      <button class="btn small" data-staff="reset_rating" data-u="${esc(u.name)}">RESET RATING</button>
      <button class="btn small" data-staff="set_rating" data-u="${esc(u.name)}">SET RATING</button>
      <button class="btn small" data-staff="void_all" data-u="${esc(u.name)}">VOID ALL GAMES</button>
      <button class="btn small danger" data-staff="delete" data-u="${esc(u.name)}">DELETE</button></td></tr>`).join('') || '<tr><td colspan="6" class="note">No players found.</td></tr>';
    adminMatches('');
    adminTeams().catch(e => { $('staffTeams').innerHTML = `<tr><td colspan="5" class="note">${esc(e.message)}</td></tr>`; });
    const l = await api('/api/admin/log');
    $('staffLog').innerHTML = l.log.map(x => `<div>${when(x.at)} · ${esc(x.admin)} · ${esc(x.action)} · ${esc(x.detail)}</div>`).join('') || 'Nothing yet.';
  } catch (e) { if (e.message === 'admin locked') adminLocked(true); else lobbyMsg(e.message); }
}
async function adminMatches(user) {
  const r = await api(`/api/admin/matches?user=${encodeURIComponent(user)}`);
  $('staffMatchTitle').textContent = user ? `Ranked matches of ${user}` : 'Recent ranked matches';
  $('staffMatches').innerHTML = r.matches.map(m => `<tr class="${m.voided ? 'banned' : ''}"><td>${m.id}</td><td>${when(m.at)}</td><td>${MODES[m.mode].name.toLowerCase()}</td><td>${esc(m.p0)}</td><td>${esc(m.p1)}</td>
    <td>${m.winner === -1 ? 'draw' : esc(m.winner === 0 ? m.p0 : m.p1) + ' won'} (${esc(m.how)})</td><td>${m.d0 > 0 ? '+' : ''}${m.d0} / ${m.d1 > 0 ? '+' : ''}${m.d1}</td>
    <td>${m.voided ? 'voided' : `<button class="btn small" data-staff="void_match" data-m="${m.id}">VOID</button>`}</td></tr>`).join('') || '<tr><td colspan="8" class="note">No matches.</td></tr>';
}
const ST6 = ['HP', 'ATK', 'MAG', 'DEF', 'RES', 'SPD'];
const battleResult = b => b.winner === -2 ? 'unfinished' : b.winner === -1 ? 'draw' : `side ${b.winner + 1} won (${b.how})`;
async function adminTeams() {
  const r = await api('/api/admin/battles?limit=25');
  const team = (who, t) => `<b>${esc(who)}</b>` + (t || []).map(m => `<details><summary>${esc(m.mon)}</summary>Slot ${m.slot} · ${esc(m.item || 'no item')} · ${esc(m.vibe || 'no vibe')}<br>
    Moves: ${esc(m.moves.join(', '))}<br>Passives: ${esc(m.passives.join(', ') || 'none')}<br>${ST6.map(s => `${s} ${m.stats[s].final} (${m.stats[s].grade}, +${m.stats[s].growth})`).join(' · ')}</details>`).join('');
  $('staffTeams').innerHTML = r.battles.map(b => `<tr><td>${when(b.at)}</td><td>${esc(b.kind)}</td><td>${team(b.p0, b.teams[0])}</td><td>${team(b.p1, b.teams[1])}</td><td>${esc(battleResult(b))}</td></tr>`).join('')
    || '<tr><td colspan="5" class="note">No battles recorded yet.</td></tr>';
}
async function allBattles() {
  const all = [];
  for (let before = '', page; ; before = page[page.length - 1].seq) {
    page = (await api(`/api/admin/battles?before=${before}`)).battles;
    all.push(...page);
    $('staffTeamInfo').textContent = `${all.length} battles...`;
    if (page.length < 200) return all;
  }
}
/// one row per MoN, for Excel / Google Sheets
function battlesCsv(all) {
  const q = x => { const s = String(x ?? ''); return /[",\n]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s; };
  const rows = [['battle', 'date', 'type', 'side', 'player', 'result', 'how', 'mon', 'slot', 'item', 'vibe', 'move 1', 'move 2', 'move 3', 'move 4', 'passives',
    ...ST6.map(s => `${s} growth`), ...ST6.map(s => `${s} grade`), ...ST6.map(s => `${s} final`)]];
  for (const b of all) b.teams.forEach((t, s) => (t || []).forEach(m => rows.push([b.seq, new Date(b.at * 1000).toISOString(), b.kind, s + 1, s ? b.p1 : b.p0,
    b.winner === -2 ? 'unfinished' : b.winner === -1 ? 'draw' : b.winner === s ? 'win' : 'loss', b.how, m.mon, m.slot, m.item, m.vibe, ...[0, 1, 2, 3].map(i => m.moves[i]), m.passives.join(' / '),
    ...ST6.map(x => m.stats[x].growth), ...ST6.map(x => m.stats[x].grade), ...ST6.map(x => m.stats[x].final)])));
  return rows.map(r => r.map(q).join(',')).join('\r\n');
}
async function downloadTeams(ext, make, type) {
  try {
    const all = await allBattles();
    const a = document.createElement('a');
    a.href = URL.createObjectURL(new Blob([make(all)], { type }));
    a.download = `pvp_teams_${new Date().toISOString().slice(0, 10)}.${ext}`;
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 1000);
    $('staffTeamInfo').textContent = `${all.length} battles`;
  } catch (e) { $('staffTeamInfo').textContent = e.message; }
}
$('staffCsv').onclick = () => downloadTeams('csv', battlesCsv, 'text/csv');
$('staffJson').onclick = () => downloadTeams('json', a => JSON.stringify(a, null, 1), 'application/json');
$('staffSearch').onclick = adminSearch;
$('staffQ').onkeydown = e => { if (e.key === 'Enter') adminSearch(); };
document.addEventListener('click', async ev => {
  const b = ev.target.closest('[data-staff]');
  if (!b) return;
  const action = b.dataset.staff, user = b.dataset.u || '';
  if (action === 'matches') return adminMatches(user).catch(e => lobbyMsg(e.message));
  const body = { action, user };
  if (action === 'reset_rating' || action === 'set_rating') {
    const l = prompt(`${action === 'set_rating' ? 'Set' : 'Reset'} ${user}'s rating on which ladder?\n1 = restricted, 2 = unrestricted`, String(MODE + 1));
    if (l === null) return;
    if (!['1', '2'].includes(l.trim())) return lobbyMsg('Type 1 or 2.');
    body.mode = l.trim() - 1;
  }
  if (action === 'ban') {
    const reason = prompt(`Ban ${user}? Reason (shown to them when they try to log in):`, 'cheating');
    if (reason === null) return;
    body.reason = reason;
  } else if (action === 'reset_rating') {
    if (!confirm(`Reset ${user}'s ${MODES[body.mode].name.toLowerCase()} rating and record?`)) return;
  } else if (action === 'set_rating') {
    const r = prompt(`New rating for ${user}:`, '1000');
    if (r === null) return;
    body.rating = +r;
  } else if (action === 'delete') {
    const t = prompt(`Delete ${user} for good? The account and its saved teams are removed, and this can't be undone. Type the name to confirm:`);
    if (t === null) return;
    body.confirm = t.trim();
  } else if (action === 'void_match') {
    if (!confirm(`Void match ${b.dataset.m}? Both players' rating change and win/loss are undone.`)) return;
    body.match = +b.dataset.m;
  } else if (!confirm(`${action.replace(/_/g, ' ')}: ${user}?`)) return;
  try { const r = await api('/api/admin', body); lobbyMsg(r.done, true); adminSearch(); } catch (e) { if (e.message === 'admin locked') adminLocked(true); else lobbyMsg(e.message); }
});

// ------------------------------------------------------------------ boot
(async function boot() {
  DEX = await api('/api/dex');
  FX = await fetch('fx/fx.json').then(r => r.json()).catch(() => ({}));
  MONS = await fetch('mons/mons.json').then(r => r.json()).catch(() => ({}));
  loadTeams();
  renderTeams();
  await refreshMe();
  pullTeams();
  boardLoop();
  const q = new URLSearchParams(location.search);
  const hash = location.hash.slice(1);
  if (hash.startsWith('reset=')) {
    resetToken = hash.slice(6);
    history.replaceState(null, '', location.pathname);
    showTab('account');
    $('resetBox').classList.remove('hidden');
    return;
  }
  if (q.get('room')) { showTab('friendly'); $('joinCode').value = q.get('room').toUpperCase().replace(/[^A-Z0-9]/g, '').slice(0, 5); }
  else showTab(['ranked', 'friendly', 'practice', 'builder', 'board', 'account', 'admin'].includes(hash) ? hash : 'ranked');
  const s = JSON.parse(sessionStorage.getItem('mppvp_sess') || 'null');
  if (s && !q.get('room')) { sess = s; $('roomTag').textContent = `ROOM ${s.room}`; $('roomTag').classList.remove('hidden'); poll(); }
})();
