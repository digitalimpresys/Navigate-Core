// Vista "Rotte": carta vera con waypoint, rotte e traccia. I dati stanno nel core
// (/api/userdata, /api/track), che fa anche la navigazione: destinazione, DTW/BTW/XTE e
// passaggio al waypoint successivo. Questa vista modifica solo l'elenco e la scelta.

import { isDemo } from './demo.js';
import * as store from './store.js';
import { createMap, TILE_SOURCES, LAYERS, layerOn, layerAvailable, setLayer } from './map.js';
import * as userdata from './userdata.js';

const $ = (s, el = document) => el.querySelector(s);
const esc = (t) => String(t).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);
const D2R = Math.PI / 180;

function distBrg(a, b) {
  const p1 = a.lat * D2R, p2 = b.lat * D2R, dl = (b.lon - a.lon) * D2R;
  const h = Math.sin((p2 - p1) / 2) ** 2 + Math.cos(p1) * Math.cos(p2) * Math.sin(dl / 2) ** 2;
  const nm = 2 * 6371000 * Math.asin(Math.sqrt(h)) / 1852;
  const brg = (Math.atan2(Math.sin(dl) * Math.cos(p2), Math.cos(p1) * Math.sin(p2) - Math.sin(p1) * Math.cos(p2) * Math.cos(dl)) / D2R + 360) % 360;
  return { nm, brg };
}
const fmtNm = (n) => (n < 10 ? n.toFixed(2) : n.toFixed(1)).replace('.', lang === 'en' ? '.' : ',');
const pad3 = (b) => String(Math.round(b) % 360).padStart(3, '0');
const fmtLat = (v) => `${Math.abs(v).toFixed(5)}° ${v >= 0 ? 'N' : 'S'}`;
const fmtLon = (v) => `${Math.abs(v).toFixed(5)}° ${v >= 0 ? 'E' : 'W'}`;

import { ask, confirmBox } from './dialogs.js';
import { keep, lang } from './i18n.js';
import { createMeteo } from './meteo.js';
export { ask, confirmBox };

export function createRoutesView(root, { mapEl }) {
  // Copia di sola lettura per disegnare; le modifiche passano da userdata.edit().
  const EMPTY = { wps: [], routes: [], dest: null, route: null, leg: null, nextId: 1, nextRouteId: 1 };
  let ud = userdata.get() || EMPTY;
  userdata.onChange((d) => { ud = d; if (root.classList.contains('active') && !panel.contains(document.activeElement)) render(); });
  let tab = 'wp', editRoute = null, adding = false, splitHint = null;
  const trk = { id: null, first: 0, pts: [], busy: false, show: true };
  try { trk.show = localStorage.getItem('nc.trackShow') !== '0'; } catch { /* ignorato */ }

  const map = createMap(mapEl, {
    onFollowChange: (on) => $('#rt-follow', root).classList.toggle('on', on),
    onTapWaypoint: (id) => { tab = 'wp'; render(); const el = $(`[data-wp="${id}"]`, root); el?.scrollIntoView({ block: 'nearest' }); el?.classList.add('flash'); setTimeout(() => el?.classList.remove('flash'), 1200); },
    onLongPress: (ll) => addWaypoint(ll),
    onMoveWaypoint: (id, to, from) => moveWaypoint(id, to, from),
    onTap: (ll) => meteo?.tap(ll),
    onTapRoute: (i, ll) => splitAt(shownRoute(), i, ll),
  });
  let meteo = null;
  $('#rt-follow', root).classList.add('on');
  $('#rt-zoom-in', root).onclick = () => map.zoom(1);
  $('#rt-zoom-out', root).onclick = () => map.zoom(-1);
  $('#rt-follow', root).onclick = () => map.recenter();

  // ---------- Dati del core ----------
  const edit = (fn) => { if (!userdata.ready()) { notReady(); return Promise.resolve(false); } return userdata.edit(fn); };
  const notReady = () => showError('Waypoint e rotte non ancora caricati dal core: riprova tra poco.');
  let errTimer = null;
  function showError(msg) {
    const el = $('.rt-error', root);
    el.textContent = msg; el.hidden = false;
    clearTimeout(errTimer); errTimer = setTimeout(() => { el.hidden = true; }, 8000);
  }
  userdata.onError(showError);

  // La traccia la registra il core: qui si scaricano solo i punti nuovi (id cambia = traccia nuova).
  const toPts = (j) => j.points.map((p) => ({ lat: p[0] / 1e6, lon: p[1] / 1e6, t: p[2] }));
  async function syncTrack() {
    if (trk.busy) return;
    trk.busy = true;
    try {
      const have = trk.id === null ? 0 : trk.first + trk.pts.length;
      let j = await (await fetch(`/api/track?from=${have}`, { cache: 'no-store' })).json();
      if (j.id === trk.id && j.from === have) {
        trk.pts.push(...toPts(j));
      } else {
        if (have !== 0) j = await (await fetch('/api/track?from=0', { cache: 'no-store' })).json();
        trk.id = j.id; trk.first = j.from; trk.pts = toPts(j);
      }
    } catch { /* core non raggiungibile */ }
    trk.busy = false;
  }
  setInterval(() => syncTrack().then(updateMap), 10000);

  // ---------- Waypoint ----------
  const own = () => {
    const p = store.get('nav.position');
    return p && Number.isFinite(p.lat) ? p : null;
  };
  async function addWaypoint(ll) {
    if (!userdata.ready()) { notReady(); return; }
    const name = await ask('Nome del waypoint', `WP${ud.nextId}`);
    if (name === null) return;
    tab = 'wp';
    edit((u) => {
      const id = Math.max(u.nextId, ...u.wps.map((p) => p.id + 1));
      u.wps.push({ id, name: (name || `WP${id}`).slice(0, 20), lat: +ll.lat.toFixed(6), lon: +ll.lon.toFixed(6) });
      u.nextId = id + 1;
    });
  }
  // Spostamento trascinando sulla carta. Si salva solo la posizione di quel waypoint, e solo se
  // nel frattempo nessun altro schermo l'ha già spostato. I punti MOB non si spostano.
  const undoEl = $('.rt-undo', root);
  let undoTimer = null;
  const same = (a, b) => Math.abs(a.lat - b.lat) < 1e-6 && Math.abs(a.lon - b.lon) < 1e-6;
  const setPos = (id, to, from) => edit((u) => {
    const q = byId(u.wps, id);
    if (!q || q.mob) return false;
    if (!same(q, from)) { showError(`${q.name} è stato cambiato su un altro schermo: spostamento non salvato.`); return false; }
    q.lat = to.lat; q.lon = to.lon;
  });
  async function moveWaypoint(id, to, from) {
    const p = byId(ud.wps, id);
    if (!p || p.mob) { map.clearPlaced(); return; }
    const r = activeRoute();
    const inUse = ud.dest === id ? 'è la destinazione' : r && r.wps.includes(id) ? `fa parte della rotta seguita (${r.name})` : '';
    if (inUse && !(await confirmBox(`Spostare ${p.name}? ${inUse[0].toUpperCase()}${inUse.slice(1)}: distanza e rotta da seguire cambiano.`, 'Sposta'))) { map.clearPlaced(); return; }
    const ok = await setPos(id, to, from);
    if (!ok) { map.clearPlaced(); return; }
    for (const x of ud.routes) if (x.wps.includes(id)) meteo?.routeChanged(x.id);
    const d = distBrg(from, to);
    $('span', undoEl).textContent = `${p.name} spostato di ${d.nm < 0.1 ? `${Math.round(d.nm * 1852)} m` : `${fmtNm(d.nm)} NM`}`;
    undoEl.hidden = false;
    clearTimeout(undoTimer); undoTimer = setTimeout(() => { undoEl.hidden = true; }, 15000);
    $('button', undoEl).onclick = async () => {
      undoEl.hidden = true;
      if (await setPos(id, from, to)) map.clearPlaced();
    };
  }
  const activeRoute = () => ud.routes.find((r) => r.id === ud.route) || null;
  const routeWps = (r) => r.wps.map((id) => ud.wps.find((p) => p.id === id)).filter(Boolean);
  // Rotta disegnata sulla carta: quella che si sta modificando, altrimenti quella seguita.
  const shownRoute = () => (editRoute !== null && ud.routes.find((r) => r.id === editRoute)) || activeRoute();
  // Spezza il tratto tra il punto i e i+1 della rotta (contando i waypoint che esistono) con un
  // waypoint nuovo nel punto `pt`: a metà dal tasto nella lista, dove si tocca il tratteggiato
  // sulla carta. Se è il tratto che si sta facendo, il nuovo waypoint diventa la prossima
  // destinazione.
  async function splitAt(r, i, pt) {
    const pts = r ? routeWps(r) : [];
    const a = pts[i], b = pts[i + 1];
    if (!a || !b) return;
    const k = r.wps.findIndex((id, n) => id === a.id && r.wps[n + 1] === b.id);
    if (k < 0) return;
    const name = await ask(`Nuovo waypoint tra ${a.name} e ${b.name}`, `WP${ud.nextId}`);
    if (name === null) return;
    const at = { lat: +pt.lat.toFixed(6), lon: +pt.lon.toFixed(6) };
    let made = null, changed = false;
    const ok = await edit((u) => {
      const q = byId(u.routes, r.id);
      if (!q || q.wps[k] !== a.id || q.wps[k + 1] !== b.id) { changed = true; return false; }
      const leg = u.route === q.id ? currentLeg(u, q) : null;
      made = Math.max(u.nextId, ...u.wps.map((p) => p.id + 1));
      u.wps.push({ id: made, name: (name || `WP${made}`).slice(0, 20), lat: at.lat, lon: at.lon });
      u.nextId = made + 1;
      q.wps.splice(k + 1, 0, made);
      if (leg === null) return;
      if (leg === k + 1) { u.leg = k + 1; u.dest = made; } else if (leg > k + 1) u.leg = leg + 1; else u.leg = leg;
    });
    if (!ok) { if (changed) showError('La rotta è stata cambiata su un altro schermo: riprova.'); return; }
    meteo?.routeChanged(r.id);
    map.center(at.lat, at.lon);
    splitHint = made; render();
  }
  const pathNm = (pts) => pts.slice(1).reduce((n, p, i) => n + distBrg(pts[i], p).nm, 0);

  const byId = (arr, id) => arr.find((x) => x.id === id);
  // Tappa seguita: quella salvata se combacia con la destinazione, altrimenti la prima occorrenza.
  const currentLeg = (u, r) => (Number.isInteger(u.leg) && r.wps[u.leg] === u.dest ? u.leg : (r.wps.indexOf(u.dest) >= 0 ? r.wps.indexOf(u.dest) : null));
  const actions = {
    'wp-go': (id) => edit((u) => {
      u.dest = u.dest === id ? null : id;
      u.route = null; u.leg = null;   // "Vai" a un waypoint: navigazione diretta, fuori rotta
    }),
    'wp-show': (id) => { const p = byId(ud.wps, id); if (p) map.center(p.lat, p.lon); },
    'wp-rename': async (id) => {
      const p = byId(ud.wps, id);
      const n = p && await ask('Nuovo nome', p.name);
      if (n) edit((u) => { const q = byId(u.wps, id); if (!q) return false; q.name = n.slice(0, 20); });
    },
    'wp-del': async (id) => {
      const p = byId(ud.wps, id);
      if (!p || !(await confirmBox(`Eliminare ${p.name}?`))) return;
      edit((u) => {
        u.wps = u.wps.filter((x) => x.id !== id);
        if (u.dest === id) { u.dest = null; u.leg = null; }
        u.routes.forEach((r) => { r.wps = r.wps.filter((w) => w !== id); });
        if (u.route !== null && !byId(u.routes, u.route)?.wps.includes(u.dest)) { u.route = null; u.leg = null; }
      });
    },
    'wp-here': () => { const p = own(); if (p) addWaypoint(p); },
    'wp-center': () => {
      if (!adding) { adding = true; map.setCrosshair(true); render(); return; }
      adding = false; map.setCrosshair(false); addWaypoint(map.centerPoint());
    },
    'wp-cancel': () => { adding = false; map.setCrosshair(false); render(); },
    'rt-new': async () => {
      if (!userdata.ready()) { notReady(); return; }
      const n = await ask('Nome della rotta', `Rotta ${ud.nextRouteId}`);
      if (n === null) return;
      let made = null;
      await edit((u) => {
        made = Math.max(u.nextRouteId, ...u.routes.map((r) => r.id + 1));
        u.routes.push({ id: made, name: (n || `Rotta ${made}`).slice(0, 20), wps: [] });
        u.nextRouteId = made + 1;
      });
      editRoute = made; render();
    },
    'rt-follow': (id) => edit((u) => {
      if (u.route === id) { u.route = null; u.dest = null; u.leg = null; return; }
      const r = byId(u.routes, id);
      const i = r ? r.wps.findIndex((w) => byId(u.wps, w)) : -1;
      if (i < 0) return false;
      u.route = id; u.dest = r.wps[i]; u.leg = i;
    }),
    'rt-edit': (id) => { editRoute = id; splitHint = null; render(); },
    'rt-done': () => { editRoute = null; splitHint = null; render(); },
    // Cambiando una rotta seguita si riparte dalla tappa che si stava facendo, se c'è ancora.
    'rt-add': (id) => edit((u) => { const r = byId(u.routes, editRoute); if (!r) return false; r.wps.push(id); }),
    // Si tiene la tappa che si sta facendo (conta la posizione, non solo il waypoint: A→B→A).
    'rt-remove': (i) => edit((u) => {
      const r = byId(u.routes, editRoute); if (!r) return false;
      const following = u.route === r.id;
      const leg = following ? currentLeg(u, r) : null;
      r.wps.splice(i, 1);
      if (!following || leg === null) return;
      if (leg > i) u.leg = leg - 1;
      else if (leg === i) {
        // Tolta la tappa in corso: si va alla successiva, se c'è.
        if (i < r.wps.length) { u.leg = i; u.dest = r.wps[i]; } else { u.route = null; u.dest = null; u.leg = null; }
      } else u.leg = leg;
    }),
    // Spezza il tratto tra il waypoint i e il successivo con un waypoint nuovo a metà strada,
    // da spostare poi sulla carta tenendolo premuto. Se è il tratto che si sta facendo, il nuovo
    // waypoint diventa la prossima destinazione.
    'rt-split': (i) => {
      const r = byId(ud.routes, editRoute);
      const pts = r ? routeWps(r) : [];
      if (pts[i] && pts[i + 1]) splitAt(r, i, { lat: (pts[i].lat + pts[i + 1].lat) / 2, lon: (pts[i].lon + pts[i + 1].lon) / 2 });
    },
    'rt-up': (i) => edit((u) => {
      const r = byId(u.routes, editRoute); if (!r || i <= 0) return false;
      const leg = u.route === r.id ? currentLeg(u, r) : null;
      [r.wps[i - 1], r.wps[i]] = [r.wps[i], r.wps[i - 1]];
      if (leg === i) u.leg = i - 1; else if (leg === i - 1) u.leg = i; else if (leg !== null) u.leg = leg;
    }),
    'rt-rename': async (id) => {
      const r = byId(ud.routes, id);
      const n = r && await ask('Nuovo nome', r.name);
      if (n) edit((u) => { const q = byId(u.routes, id); if (!q) return false; q.name = n.slice(0, 20); });
    },
    'rt-del': async (id) => {
      const r = byId(ud.routes, id);
      if (!r || !(await confirmBox(`Eliminare la rotta ${r.name}?`))) return;
      edit((u) => {
        u.routes = u.routes.filter((x) => x.id !== id);
        if (u.route === id) { u.route = null; u.dest = null; u.leg = null; }
      });
    },
    'trk-show': () => { trk.show = !trk.show; try { localStorage.setItem('nc.trackShow', trk.show ? '1' : '0'); } catch { /* ignorato */ } render(); },
    'trk-new': async () => {
      if (!(await confirmBox('Iniziare una nuova traccia? Quella attuale resta scaricabile solo finché non la sostituisci.', 'Nuova traccia'))) return;
      await fetch('/api/track/new', { method: 'POST' }).catch(() => {});
      trk.id = null; trk.pts = []; await syncTrack(); render();
    },
    tab: (t) => { tab = t; editRoute = null; render(); },
    'sim-start': async () => {
      if (!(await confirmBox('Avviare la prova di rotta? Per le prove al tavolo, a barca ferma: la posizione della barca diventa inventata su tutti gli schermi finché non la fermi, e il controllo collisioni non vale. Non parte se la barca si muove, con l\'ancora calata o con un MOB aperto.', 'Avvia prova'))) return;
      simCmd({ action: 'start', from: simPrefs.from, speedKn: simPrefs.speed, timeScale: simPrefs.scale });
    },
    'sim-pause': () => simCmd({ action: 'pause' }),
    'sim-resume': () => simCmd({ action: 'resume' }),
    'sim-stop': () => simCmd({ action: 'stop' }),
  };

  // ---------- Simulazione di rotta (prove al tavolo) ----------
  const simPrefs = { speed: 5, scale: 1, from: 'route' };
  try { Object.assign(simPrefs, JSON.parse(localStorage.getItem('nc.simRoute') || '{}')); } catch { /* ignorato */ }
  async function simCmd(body) {
    try {
      const r = await fetch('/api/v1/sim/route', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body), signal: AbortSignal.timeout(5000) });
      const j = await r.json().catch(() => ({}));
      if (!r.ok || !j.ok) showError(j.error || `Simulazione: errore ${r.status}`);
    } catch { showError('Simulazione: il core non risponde.'); }
    setTimeout(render, 400);
  }
  root.addEventListener('change', (e) => {
    const k = e.target.dataset?.sim;
    if (!k) return;
    simPrefs[k] = k === 'from' ? e.target.value : +e.target.value;
    try { localStorage.setItem('nc.simRoute', JSON.stringify(simPrefs)); } catch { /* ignorato */ }
    if (store.get('sim.route')?.active && k !== 'from') simCmd({ action: 'set', speedKn: simPrefs.speed, timeScale: simPrefs.scale });
  });
  function renderSim() {
    const st = store.get('sim.route');
    const on = !!st?.active;
    // Solo in modalità dimostrazione (o se una prova è ancora accesa).
    if (!on && !isDemo()) return '';
    const opt = (k, list, fmt) => `<select class="rt-select" data-sim="${k}">${list.map((v) => `<option value="${v}" ${String(simPrefs[k]) === String(v) ? 'selected' : ''}>${fmt(v)}</option>`).join('')}</select>`;
    const state = !on ? 'spenta' : st.note ? `ferma: ${esc(st.note)}` : st.arrived ? 'arrivata all\'ultimo waypoint' : st.paused ? 'in pausa' : `in navigazione a ${st.speedKn} nodi${st.timeScale > 1 ? `, ${st.timeScale}×` : ''}`;
    return `<div class="rt-card${on ? ' dest' : ''}"><div class="rt-title">Prova rotta (simulazione)${on ? ' <span class="rt-tag">accesa</span>' : ''}</div>
      <div class="rt-sub">Per le prove al tavolo: una barca inventata segue la rotta attiva (o il waypoint scelto con Vai). Il GPS vero resta collegato ma non conta finché la prova è accesa. Prua, sbandamento e beccheggio restano quelli del giroscopio. La posizione inventata non va in aria via LoRa e non entra nella traccia. Si spegne da sola se il core riparte o se premi MOB.</div>
      <div class="rt-sub">Stato: <b>${state}</b></div>
      <div class="rt-sim-row">
        <label>Velocità ${opt('speed', [2, 4, 5, 6, 8, 12], (v) => `${v} nodi`)}</label>
        <label>Tempo ${opt('scale', [1, 2, 5, 10], (v) => (v === 1 ? 'reale' : `${v}× più veloce`))}</label>
        ${on ? '' : `<label>Partenza ${opt('from', ['route', 'boat'], (v) => (v === 'route' ? 'inizio della tappa' : 'posizione della barca'))}</label>`}
      </div>
      <div class="rt-btns">
        ${on ? `${st.paused ? '<button class="set-btn primary" data-act="sim-resume">Riprendi</button>' : '<button class="set-btn" data-act="sim-pause">Pausa</button>'}
          <button class="set-btn danger" data-act="sim-stop">Ferma</button>`
          : `<button class="set-btn primary" data-act="sim-start" ${ud.dest === null ? 'disabled' : ''}>Avvia prova</button>`}
      </div>
      ${!on && ud.dest === null ? '<div class="rt-sub">Prima scegli una rotta con "Segui" (o un waypoint con "Vai").</div>' : ''}</div>`;
  }
  root.addEventListener('click', (e) => {
    const b = e.target.closest('[data-act]');
    if (!b) return;
    const v = b.dataset.id;
    actions[b.dataset.act]?.(v === undefined ? undefined : isNaN(+v) ? v : +v);
  });

  // ---------- Pannello ----------
  function wpCard(p) {
    const o = own();
    const d = o ? distBrg(o, p) : null;
    const isDest = ud.dest === p.id;
    return `<div class="rt-card${isDest ? ' dest' : ''}" data-wp="${p.id}">
      <div class="rt-title">${keep(p.name)}${isDest ? ' <span class="rt-tag">destinazione</span>' : ''}</div>
      <div class="rt-sub">${d ? `${fmtNm(d.nm)} NM · ${pad3(d.brg)}° · ` : ''}${fmtLat(p.lat)} ${fmtLon(p.lon)}</div>
      <div class="rt-btns">
        <button class="set-btn ${isDest ? '' : 'primary'}" data-act="wp-go" data-id="${p.id}">${isDest ? 'Ferma' : 'Vai'}</button>
        <button class="set-btn" data-act="wp-show" data-id="${p.id}">Mostra</button>
        <button class="set-btn" data-act="wp-rename" data-id="${p.id}">Rinomina</button>
        <button class="set-btn danger" data-act="wp-del" data-id="${p.id}">Elimina</button>
      </div></div>`;
  }
  function renderWp() {
    const o = own();
    return `<div class="rt-actions">
      ${adding
        ? '<button class="set-btn primary" data-act="wp-center">Aggiungi al mirino</button><button class="set-btn" data-act="wp-cancel">Annulla</button>'
        : `<button class="set-btn primary" data-act="wp-center">+ Sulla carta</button><button class="set-btn" data-act="wp-here" ${o ? '' : 'disabled'}>+ Posizione barca</button>`}
      </div>
      ${adding ? '<div class="rt-hint">Sposta la carta finché il mirino arancione è sul punto, poi tocca "Aggiungi al mirino".</div>' : '<div class="rt-hint">Tieni premuto sulla carta per aggiungere un waypoint in quel punto; sul tratteggiato della rotta il waypoint entra in quel tratto. Tieni premuto un waypoint per spostarlo: segue il dito e si posa dove lo lasci (un secondo dito annulla).</div>'}
      ${ud.wps.length ? ud.wps.map(wpCard).join('') : '<div class="rt-empty">Nessun waypoint</div>'}`;
  }
  function renderRoutes() {
    const r = ud.routes.find((x) => x.id === editRoute);
    if (r) {
      const pts = routeWps(r);
      return `<div class="rt-card"><div class="rt-title">${keep(r.name)}</div><div class="rt-sub">Totale ${fmtNm(pathNm(pts))} NM</div>
        ${pts.length ? pts.map((p, i) => `<div class="rt-leg${p.id === splitHint ? ' new' : ''}"><span>${i + 1}. ${keep(p.name)}</span>
          <button class="set-btn" data-act="rt-up" data-id="${i}" ${i ? '' : 'disabled'}>↑</button>
          <button class="set-btn danger" data-act="rt-remove" data-id="${i}">×</button></div>${i < pts.length - 1 && pts.length === r.wps.length ? `
          <button class="rt-split" data-act="rt-split" data-id="${i}" title="Spezza il tratto con un waypoint a metà">
            <span class="rt-split-line"></span><span class="rt-split-txt">+ waypoint qui · ${fmtNm(distBrg(p, pts[i + 1]).nm)} NM</span><span class="rt-split-line"></span></button>` : ''}`).join('') : '<div class="rt-sub">Aggiungi i waypoint in ordine.</div>'}
        ${splitHint && pts.some((p) => p.id === splitHint) ? `<div class="rt-hint">${keep(byId(ud.wps, splitHint)?.name ?? '')} è nel tratto: tienilo premuto sulla carta per spostarlo dove vuoi.</div>` : ''}
        <div class="rt-sub" style="margin-top:10px">Aggiungi:</div>
        <div class="rt-chips">${ud.wps.length ? ud.wps.map((p) => `<button class="set-btn" data-act="rt-add" data-id="${p.id}">+ ${keep(p.name)}</button>`).join('') : '<span class="rt-sub">prima crea dei waypoint</span>'}</div>
        <div class="rt-btns"><button class="set-btn primary" data-act="rt-done">Fatto</button></div></div>`;
    }
    const rem = store.get('route.remaining');
    return `<div class="rt-actions"><button class="set-btn primary" data-act="rt-new">+ Nuova rotta</button></div>
      ${ud.routes.length ? ud.routes.map((x) => {
        const pts = routeWps(x), on = ud.route === x.id;
        return `<div class="rt-card${on ? ' dest' : ''}"><div class="rt-title">${keep(x.name)}${on ? ' <span class="rt-tag">attiva</span>' : ''}</div>
          <div class="rt-sub">${pts.length} waypoint · ${fmtNm(pathNm(pts))} NM${on && Number.isFinite(rem) ? ` · mancano ${fmtNm(rem / 1852)} NM` : ''}</div>
          <div class="rt-sub">${pts.map((p, i) => (on && (simOn() ? i === store.get('route.nextWp')?.index : p.id === ud.dest && (ud.leg === null || ud.leg === i)) ? `<b>${keep(p.name)}</b>` : keep(p.name))).join(' → ')}</div>
          <div class="rt-btns">
            <button class="set-btn ${on ? '' : 'primary'}" data-act="rt-follow" data-id="${x.id}" ${pts.length ? '' : 'disabled'}>${on ? 'Ferma' : 'Segui'}</button>
            <button class="set-btn" data-act="rt-edit" data-id="${x.id}">Modifica</button>
            <button class="set-btn" data-act="rt-rename" data-id="${x.id}">Rinomina</button>
            <button class="set-btn danger" data-act="rt-del" data-id="${x.id}">Elimina</button>
          </div></div>`;
      }).join('') : '<div class="rt-empty">Nessuna rotta</div>'}
      ${renderSim()}`;
  }
  function renderTrack() {
    let nm = 0;
    for (let i = 1; i < trk.pts.length; i++) nm += distBrg(trk.pts[i - 1], trk.pts[i]).nm;
    const t0 = trk.pts[0]?.t, t1 = trk.pts[trk.pts.length - 1]?.t;
    const dur = t0 && t1 ? Math.round((t1 - t0) / 60) : 0;
    return `<div class="rt-card"><div class="rt-title">Traccia registrata</div>
      <div class="rt-sub">${trk.pts.length} punti · ${fmtNm(nm)} NM${dur ? ` · ${Math.floor(dur / 60)} h ${dur % 60} min` : ''}</div>
      <div class="rt-sub">Il core registra un punto ogni 25 m, anche con lo schermo spento.</div>
      <div class="rt-btns">
        <button class="set-btn" data-act="trk-show">${trk.show ? 'Nascondi sulla carta' : 'Mostra sulla carta'}</button>
        <a class="set-btn" href="/api/track.gpx" download>Scarica GPX</a>
        <button class="set-btn danger" data-act="trk-new">Nuova traccia</button>
      </div></div>`;
  }
  function renderMaps() {
    return `<div class="rt-card"><div class="rt-title">Mappa di sfondo</div>
      ${TILE_SOURCES.map(([k, l]) => `<label class="rt-radio"><input type="radio" name="tiles" value="${k}" ${map.source() === k ? 'checked' : ''}> ${l}</label>`).join('')}
      <div class="rt-sub">La mappa vettoriale si scarica nel Raspberry con scarica-mappa.py, quella a immagini va in /var/lib/navigate/tiles (z/x/y.jpg). Le mappe di sfondo non sono carte nautiche.</div></div>
      <div class="rt-card"><div class="rt-title">Livelli sopra la mappa</div>
      ${LAYERS.filter((l) => layerAvailable(l.id)).map((l) => `<label class="rt-radio"><input type="checkbox" name="layer" value="${l.id}" ${layerOn(l.id) ? 'checked' : ''}> ${l.name}</label>`).join('') || '<div class="rt-sub">Nessun livello attivo: si scelgono nel Setup → Mappe.</div>'}
      <div class="rt-sub">Profondità e linee di profondità le prepara il Raspberry per la tua zona (scarica-livelli.py); i segnali con "Offline" arrivano dal Raspberry, altrimenti da internet. Non sono cartografia ufficiale: la griglia delle profondità è di circa 100 m, a bordo resta necessaria la carta nautica.</div></div>`;
  }

  const panel = $('#rt-panel', root);
  // Meteo e navigazione predittiva: schede proprie, disegno sopra la carta.
  meteo = createMeteo({
    map, panel, mapBox: mapEl,
    getUd: () => ud,
    routeWps,
    followRoute: (id) => { if (ud.route !== id) actions['rt-follow'](id); },
    isShown: (k) => tab === k && root.classList.contains('active'),
  });
  map.setOverlay((c, v) => meteo.overlay(c, v));
  function render() {
    root.classList.toggle('rt-loading', !userdata.ready());
    root.querySelectorAll('[data-act="tab"]').forEach((b) => b.classList.toggle('on', b.dataset.id === tab));
    if (tab === 'meteo' || tab === 'plan') { meteo.render(tab); updateMap(); return; }
    meteo.hide();
    panel.innerHTML = (userdata.ready() ? '' : '<div class="rt-hint">Caricamento di waypoint e rotte dal core…</div>') + (tab === 'wp' ? renderWp() : tab === 'rt' ? renderRoutes() : tab === 'trk' ? renderTrack() : renderMaps());
    panel.querySelectorAll('input[name="tiles"]').forEach((i) => i.addEventListener('change', () => map.setSource(i.value)));
    panel.querySelectorAll('input[name="layer"]').forEach((i) => i.addEventListener('change', () => setLayer(i.value, i.checked)));
    updateMap();
  }

  // Il waypoint verso cui si va secondo la navigazione del core (durante la prova di rotta
  // l'avanzamento resta in memoria e la destinazione salvata non cambia).
  const simOn = () => store.get('sim.route')?.active === true;
  function liveDest(r) {
    const nx = store.get('route.nextWp');
    if (!nx || !Number.isFinite(nx.lat)) return ud.dest;
    // L'indice del core conta solo i waypoint che esistono ancora.
    const legs = r ? r.wps.filter((id) => ud.wps.some((p) => p.id === id)) : [];
    if (Number.isInteger(nx.index) && legs[nx.index] != null) return legs[nx.index];
    const w = ud.wps.find((p) => Math.abs(p.lat - nx.lat) < 1e-9 && Math.abs(p.lon - nx.lon) < 1e-9);
    return w ? w.id : ud.dest;
  }

  function updateMap() {
    const p = own();
    const r = activeRoute();
    map.update({
      own: p ? { lat: p.lat, lon: p.lon, est: p.est === true, errM: p.errM, heading: store.get('nav.heading') ?? store.get('nav.headingMagnetic'), cog: store.get('nav.cog'), sog: store.get('nav.sog'), stale: false } : null,
      targets: store.get('ais.targets') || [],
      wps: ud.wps, dest: liveDest(r), arrivalM: store.get('route.nextWp')?.arrivalM,
      route: (() => { const s = shownRoute(); return s ? routeWps(s) : []; })(),
      track: trk.pts, showTrack: trk.show,
    });
  }

  // Dati dal bus (posizione, barche): si ridisegna la carta, il pannello ogni 2 s.
  let lastPanel = 0;
  store.onUpdate(() => {
    if (!root.classList.contains('active')) return;
    updateMap();
    if (Date.now() - lastPanel > 2000 && !panel.contains(document.activeElement)) { lastPanel = Date.now(); if (tab !== 'maps' && tab !== 'meteo' && tab !== 'plan') render(); }
  });

  userdata.start();
  syncTrack().then(render);
  return { show: () => { map.redraw(); userdata.load(); syncTrack().then(updateMap); render(); }, map };
}
