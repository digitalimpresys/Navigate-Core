// Vista "Rotte": carta vera con waypoint, rotte e traccia. I dati stanno nel core
// (/api/userdata, /api/track), che fa anche la navigazione: destinazione, DTW/BTW/XTE e
// passaggio al waypoint successivo. Questa vista modifica solo l'elenco e la scelta.

import * as store from './store.js';
import { createMap, TILE_SOURCES } from './map.js';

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
const fmtNm = (n) => (n < 10 ? n.toFixed(2) : n.toFixed(1)).replace('.', ',');
const pad3 = (b) => String(Math.round(b) % 360).padStart(3, '0');
const fmtLat = (v) => `${Math.abs(v).toFixed(5)}° ${v >= 0 ? 'N' : 'S'}`;
const fmtLon = (v) => `${Math.abs(v).toFixed(5)}° ${v >= 0 ? 'E' : 'W'}`;

// ---------- Finestre di dialogo (funzionano con la tastiera a schermo) ----------
function dialog(html, onReady) {
  return new Promise((resolve) => {
    const d = document.createElement('div');
    d.className = 'dlg-back';
    d.innerHTML = `<div class="dlg glass">${html}</div>`;
    document.body.appendChild(d);
    const close = (v) => { d.remove(); resolve(v); };
    onReady?.(d, close);
  });
}
export function ask(title, value = '') {
  return dialog(`<div class="dlg-title">${esc(title)}</div>
    <input class="dlg-input" type="text" maxlength="20" value="${esc(value)}">
    <div class="dlg-btns"><button class="set-btn" data-v="0">Annulla</button><button class="set-btn primary" data-v="1">OK</button></div>`,
  (d, close) => {
    const inp = $('input', d);
    setTimeout(() => { inp.focus(); inp.select(); }, 50);
    d.addEventListener('click', (e) => {
      const b = e.target.closest('[data-v]');
      if (b) close(b.dataset.v === '1' ? inp.value.trim() : null);
    });
    inp.addEventListener('keydown', (e) => { if (e.key === 'Enter') close(inp.value.trim()); });
  });
}
export function confirmBox(title, ok = 'Elimina') {
  return dialog(`<div class="dlg-title">${esc(title)}</div>
    <div class="dlg-btns"><button class="set-btn" data-v="0">Annulla</button><button class="set-btn danger" data-v="1">${esc(ok)}</button></div>`,
  (d, close) => d.addEventListener('click', (e) => { const b = e.target.closest('[data-v]'); if (b) close(b.dataset.v === '1'); }));
}

export function createRoutesView(root, { mapEl }) {
  let ud = { wps: [], routes: [], dest: null, route: null, nextId: 1, nextRouteId: 1 };
  let tab = 'wp', editRoute = null, adding = false;
  const trk = { id: null, first: 0, pts: [], busy: false, show: true };
  try { trk.show = localStorage.getItem('nc.trackShow') !== '0'; } catch { /* ignorato */ }

  const map = createMap(mapEl, {
    onFollowChange: (on) => $('#rt-follow', root).classList.toggle('on', on),
    onTapWaypoint: (id) => { tab = 'wp'; render(); const el = $(`[data-wp="${id}"]`, root); el?.scrollIntoView({ block: 'nearest' }); el?.classList.add('flash'); setTimeout(() => el?.classList.remove('flash'), 1200); },
    onLongPress: (ll) => addWaypoint(ll),
  });
  $('#rt-follow', root).classList.add('on');
  $('#rt-zoom-in', root).onclick = () => map.zoom(1);
  $('#rt-zoom-out', root).onclick = () => map.zoom(-1);
  $('#rt-follow', root).onclick = () => map.recenter();

  // ---------- Dati del core ----------
  async function load() {
    try {
      const j = await (await fetch('/api/userdata', { cache: 'no-store' })).json();
      if (Array.isArray(j.wps)) {
        ud = { ...j, wps: j.wps, routes: Array.isArray(j.routes) ? j.routes : [], dest: j.dest ?? null, route: j.route ?? null, nextId: j.nextId || 1, nextRouteId: j.nextRouteId || 1 };
      }
    } catch { /* core non raggiungibile: si riprova */ }
    render();
  }
  async function save() {
    render();
    try {
      await fetch('/api/userdata', { method: 'POST', headers: { 'Content-Type': 'text/plain' }, body: JSON.stringify(ud) });
    } catch { /* si riprova al prossimo cambio */ }
  }
  // Il core può cambiare la destinazione da solo (arrivo a un waypoint): si rilegge ogni tanto.
  setInterval(() => { if (root.classList.contains('active') && !document.querySelector('.dlg-back')) load(); }, 5000);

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
    const name = await ask('Nome del waypoint', `WP${ud.nextId}`);
    if (name === null) return;
    ud.wps.push({ id: ud.nextId, name: (name || `WP${ud.nextId}`).slice(0, 20), lat: +ll.lat.toFixed(6), lon: +ll.lon.toFixed(6) });
    ud.nextId++;
    tab = 'wp';
    save();
  }
  const activeRoute = () => ud.routes.find((r) => r.id === ud.route) || null;
  const routeWps = (r) => r.wps.map((id) => ud.wps.find((p) => p.id === id)).filter(Boolean);
  const pathNm = (pts) => pts.slice(1).reduce((n, p, i) => n + distBrg(pts[i], p).nm, 0);

  const actions = {
    'wp-go': (id) => {
      ud.dest = ud.dest === id ? null : id;
      const r = activeRoute();
      if (r && (ud.dest === null || !r.wps.includes(ud.dest))) ud.route = null;
      save();
    },
    'wp-show': (id) => { const p = ud.wps.find((x) => x.id === id); map.center(p.lat, p.lon); },
    'wp-rename': async (id) => {
      const p = ud.wps.find((x) => x.id === id);
      const n = await ask('Nuovo nome', p.name);
      if (n) { p.name = n.slice(0, 20); save(); }
    },
    'wp-del': async (id) => {
      const p = ud.wps.find((x) => x.id === id);
      if (!(await confirmBox(`Eliminare ${p.name}?`))) return;
      ud.wps = ud.wps.filter((x) => x.id !== id);
      if (ud.dest === id) ud.dest = null;
      ud.routes.forEach((r) => { r.wps = r.wps.filter((w) => w !== id); });
      save();
    },
    'wp-here': () => { const p = own(); if (p) addWaypoint(p); },
    'wp-center': () => {
      if (!adding) { adding = true; map.setCrosshair(true); render(); return; }
      adding = false; map.setCrosshair(false); addWaypoint(map.centerPoint());
    },
    'wp-cancel': () => { adding = false; map.setCrosshair(false); render(); },
    'rt-new': async () => {
      const n = await ask('Nome della rotta', `Rotta ${ud.nextRouteId}`);
      if (n === null) return;
      ud.routes.push({ id: ud.nextRouteId, name: (n || `Rotta ${ud.nextRouteId}`).slice(0, 20), wps: [] });
      editRoute = ud.nextRouteId++;
      save();
    },
    'rt-follow': (id) => {
      if (ud.route === id) { ud.route = null; ud.dest = null; } else {
        const pts = routeWps(ud.routes.find((r) => r.id === id));
        if (!pts.length) return;
        ud.route = id; ud.dest = pts[0].id;
      }
      save();
    },
    'rt-edit': (id) => { editRoute = id; render(); },
    'rt-done': () => { editRoute = null; render(); },
    'rt-add': (id) => { ud.routes.find((r) => r.id === editRoute).wps.push(id); save(); },
    'rt-remove': (i) => { ud.routes.find((r) => r.id === editRoute).wps.splice(i, 1); save(); },
    'rt-up': (i) => { const w = ud.routes.find((r) => r.id === editRoute).wps; if (i > 0) { [w[i - 1], w[i]] = [w[i], w[i - 1]]; save(); } },
    'rt-rename': async (id) => { const r = ud.routes.find((x) => x.id === id); const n = await ask('Nuovo nome', r.name); if (n) { r.name = n.slice(0, 20); save(); } },
    'rt-del': async (id) => {
      const r = ud.routes.find((x) => x.id === id);
      if (!(await confirmBox(`Eliminare la rotta ${r.name}?`))) return;
      ud.routes = ud.routes.filter((x) => x.id !== id);
      if (ud.route === id) { ud.route = null; ud.dest = null; }
      save();
    },
    'trk-show': () => { trk.show = !trk.show; try { localStorage.setItem('nc.trackShow', trk.show ? '1' : '0'); } catch { /* ignorato */ } render(); },
    'trk-new': async () => {
      if (!(await confirmBox('Iniziare una nuova traccia? Quella attuale resta scaricabile solo finché non la sostituisci.', 'Nuova traccia'))) return;
      await fetch('/api/track/new', { method: 'POST' }).catch(() => {});
      trk.id = null; trk.pts = []; await syncTrack(); render();
    },
    tab: (t) => { tab = t; editRoute = null; render(); },
  };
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
      <div class="rt-title">${esc(p.name)}${isDest ? ' <span class="rt-tag">destinazione</span>' : ''}</div>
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
      ${adding ? '<div class="rt-hint">Sposta la carta finché il mirino arancione è sul punto, poi tocca "Aggiungi al mirino".</div>' : '<div class="rt-hint">Tieni premuto sulla carta per aggiungere un waypoint in quel punto.</div>'}
      ${ud.wps.length ? ud.wps.map(wpCard).join('') : '<div class="rt-empty">Nessun waypoint</div>'}`;
  }
  function renderRoutes() {
    const r = ud.routes.find((x) => x.id === editRoute);
    if (r) {
      const pts = routeWps(r);
      return `<div class="rt-card"><div class="rt-title">${esc(r.name)}</div><div class="rt-sub">Totale ${fmtNm(pathNm(pts))} NM</div>
        ${pts.length ? pts.map((p, i) => `<div class="rt-leg"><span>${i + 1}. ${esc(p.name)}</span>
          <button class="set-btn" data-act="rt-up" data-id="${i}" ${i ? '' : 'disabled'}>↑</button>
          <button class="set-btn danger" data-act="rt-remove" data-id="${i}">×</button></div>`).join('') : '<div class="rt-sub">Aggiungi i waypoint in ordine.</div>'}
        <div class="rt-sub" style="margin-top:10px">Aggiungi:</div>
        <div class="rt-chips">${ud.wps.length ? ud.wps.map((p) => `<button class="set-btn" data-act="rt-add" data-id="${p.id}">+ ${esc(p.name)}</button>`).join('') : '<span class="rt-sub">prima crea dei waypoint</span>'}</div>
        <div class="rt-btns"><button class="set-btn primary" data-act="rt-done">Fatto</button></div></div>`;
    }
    const rem = store.get('route.remaining');
    return `<div class="rt-actions"><button class="set-btn primary" data-act="rt-new">+ Nuova rotta</button></div>
      ${ud.routes.length ? ud.routes.map((x) => {
        const pts = routeWps(x), on = ud.route === x.id;
        return `<div class="rt-card${on ? ' dest' : ''}"><div class="rt-title">${esc(x.name)}${on ? ' <span class="rt-tag">attiva</span>' : ''}</div>
          <div class="rt-sub">${pts.length} waypoint · ${fmtNm(pathNm(pts))} NM${on && Number.isFinite(rem) ? ` · mancano ${fmtNm(rem / 1852)} NM` : ''}</div>
          <div class="rt-sub">${pts.map((p) => (p.id === ud.dest && on ? `<b>${esc(p.name)}</b>` : esc(p.name))).join(' → ')}</div>
          <div class="rt-btns">
            <button class="set-btn ${on ? '' : 'primary'}" data-act="rt-follow" data-id="${x.id}" ${pts.length ? '' : 'disabled'}>${on ? 'Ferma' : 'Segui'}</button>
            <button class="set-btn" data-act="rt-edit" data-id="${x.id}">Modifica</button>
            <button class="set-btn" data-act="rt-rename" data-id="${x.id}">Rinomina</button>
            <button class="set-btn danger" data-act="rt-del" data-id="${x.id}">Elimina</button>
          </div></div>`;
      }).join('') : '<div class="rt-empty">Nessuna rotta</div>'}`;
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
      <div class="rt-sub">Le mappe offline vanno copiate nel Raspberry in /var/lib/navigate/tiles (z/x/y.jpg). Le mappe di sfondo non sono carte nautiche.</div></div>`;
  }

  const panel = $('#rt-panel', root);
  function render() {
    root.querySelectorAll('[data-act="tab"]').forEach((b) => b.classList.toggle('on', b.dataset.id === tab));
    panel.innerHTML = tab === 'wp' ? renderWp() : tab === 'rt' ? renderRoutes() : tab === 'trk' ? renderTrack() : renderMaps();
    panel.querySelectorAll('input[name="tiles"]').forEach((i) => i.addEventListener('change', () => map.setSource(i.value)));
    updateMap();
  }

  function updateMap() {
    const p = own();
    const r = activeRoute();
    map.update({
      own: p ? { lat: p.lat, lon: p.lon, heading: store.get('nav.heading'), cog: store.get('nav.cog'), sog: store.get('nav.sog'), stale: false } : null,
      targets: store.get('ais.targets') || [],
      wps: ud.wps, dest: ud.dest,
      route: r ? routeWps(r) : [],
      track: trk.pts, showTrack: trk.show,
    });
  }

  // Dati dal bus (posizione, barche): si ridisegna la carta, il pannello ogni 2 s.
  let lastPanel = 0;
  store.onUpdate(() => {
    if (!root.classList.contains('active')) return;
    updateMap();
    if (Date.now() - lastPanel > 2000 && !panel.contains(document.activeElement)) { lastPanel = Date.now(); if (tab !== 'maps') render(); }
  });

  load();
  syncTrack().then(render);
  return { show: () => { map.redraw(); load(); syncTrack().then(updateMap); }, map };
}
