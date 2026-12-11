// Vista "Ancora": l'allarme lo controlla il core (/api/v1/anchor, anchor.*, alarm.anchor), anche
// con lo schermo spento. Qui si cala, si salpa, si cambia il raggio e si guarda il brandeggio.

import * as store from './store.js';
import { createMap } from './map.js';
import { confirmBox } from './dialogs.js';

const $ = (s, el = document) => el.querySelector(s);
const STEP = 5;
const SWING_MAX = 3600;   // punti di brandeggio tenuti (circa un'ora)

export function createAnchorView(root, { mapEl, coreBase }) {
  const map = createMap(mapEl, { onFollowChange: (on) => $('#an-follow', root).classList.toggle('on', on) });
  $('#an-follow', root).classList.add('on');
  $('#an-zoom-in', root).onclick = () => map.zoom(1);
  $('#an-zoom-out', root).onclick = () => map.zoom(-1);
  $('#an-follow', root).onclick = () => map.recenter();
  const panel = $('#an-panel', root);
  let busy = false, error = '';

  // Brandeggio: posizioni da quando l'ancora è giù, raccolte anche fuori da questa vista.
  const swing = [];
  let swingKey = null;
  store.onUpdate(() => {
    const a = store.get('anchor.position'), p = store.get('nav.position');
    const key = a ? `${a.lat},${a.lon}` : null;
    if (key !== swingKey) { swing.length = 0; swingKey = key; }
    if (a && p && Number.isFinite(p.lat)) {
      const last = swing[swing.length - 1];
      if (!last || Math.abs(last.lat - p.lat) + Math.abs(last.lon - p.lon) > 2e-6) {
        swing.push({ lat: p.lat, lon: p.lon });
        if (swing.length > SWING_MAX) swing.shift();
      }
    }
    if (root.classList.contains('active')) update();
  });

  async function send(body) {
    const base = coreBase();
    if (base === null) { error = 'Lo schermo non è collegato al core.'; render(); return; }
    busy = true; error = ''; render();
    try {
      const r = await fetch(`${base}/api/v1/anchor`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body), signal: AbortSignal.timeout(10000) });
      const j = await r.json().catch(() => ({}));
      if (!r.ok) error = j.error || `Errore ${r.status}`;
    } catch (e) { error = e.name === 'TimeoutError' ? 'Il core non ha risposto in tempo: guarda lo stato dell\'ancora qui sopra per sapere com\'è andata.' : 'Il core non risponde.'; }
    busy = false; render();
  }

  let pendingRadius = 40;
  root.addEventListener('click', async (e) => {
    const b = e.target.closest('[data-an]');
    if (!b || busy) return;
    const down = store.get('anchor.state') === 'down';
    const r = down ? store.get('anchor.radius') : pendingRadius;
    switch (b.dataset.an) {
      case 'drop': send({ action: 'drop', radius: pendingRadius }); break;
      case 'raise':
        if (await confirmBox('Salpare? L\'allarme d\'ancora si spegne.', 'Salpa')) send({ action: 'raise' });
        break;
      case 'minus': case 'plus': case 'set': {
        const v = b.dataset.an === 'set' ? +b.dataset.v : Math.max(10, Math.min(500, r + (b.dataset.an === 'plus' ? STEP : -STEP)));
        if (down) send({ action: 'radius', radius: v }); else { pendingRadius = v; render(); }
        break;
      }
    }
  });

  let fitted = null;
  function update() {
    const p = store.get('nav.position'), a = store.get('anchor.position');
    // Calata l'ancora (o cambiato il raggio) si ingrandisce sul cerchio.
    const fitKey = a ? `${a.lat},${a.lon},${store.get('anchor.radius')}` : null;
    if (a && fitKey !== fitted) { fitted = fitKey; map.fitRadius(a.lat, store.get('anchor.radius') ?? 40); }
    if (!a) fitted = null;
    const alarm = store.get('alarm.anchor');
    map.update({
      own: p ? { lat: p.lat, lon: p.lon, est: p.est === true, errM: p.errM, heading: store.get('nav.heading') ?? store.get('nav.headingMagnetic'), cog: store.get('nav.cog'), sog: store.get('nav.sog') } : null,
      anchor: a ? { lat: a.lat, lon: a.lon, radius: store.get('anchor.radius') ?? 40, alarm: !!alarm } : null,
      track: swing, showTrack: true,
      targets: store.get('ais.targets') || [],
    });
    renderInfo();
  }

  function renderInfo() {
    const down = store.get('anchor.state') === 'down';
    const d = store.get('anchor.distance'), r = store.get('anchor.radius');
    const alarm = store.get('alarm.anchor');
    const el = $('.an-info', panel);
    if (!el) return;
    const noGps = down && store.get('anchor.gps') !== 'ok';
    el.className = `an-info rt-card${alarm || noGps ? ' an-alarm' : down ? ' dest' : ''}`;
    const state = store.get('anchor.state');
    el.innerHTML = state === undefined
      ? '<div class="rt-title">Stato non disponibile</div><div class="rt-sub">Il core non risponde.</div>'
      : state === 'unknown'
        ? '<div class="rt-title">Stato dell\'ancora sconosciuto</div><div class="rt-sub">Il core non riesce a leggere lo stato salvato. Se l\'ancora è giù, calala di nuovo qui sotto; altrimenti salpa.</div>'
      : down
        ? `<div class="rt-title">${alarm ? (alarm.reason === 'gps' ? 'Posizione GPS persa da più di 30 s' : 'Fuori dal cerchio!')
            : store.get('anchor.gps') !== 'ok' ? 'Controllo non disponibile: manca la posizione GPS' : 'Ancora giù · dentro il cerchio'}</div>
           <div class="an-big"><span>${Number.isFinite(d) ? Math.round(d) : '—'}</span><small> m dall'ancora</small></div>
           <div class="t-bar${alarm ? ' bad' : ''}"><i style="width:${Number.isFinite(d) && r ? Math.min(100, d / r * 100) : 0}%"></i></div>
           <div class="rt-sub">Raggio di guardia ${Math.round(r)} m</div>`
        : '<div class="rt-title">Ancora su</div><div class="rt-sub">Cala l\'ancora quando sei sul punto: il core prende la posizione della barca.</div>';
    if (store.get('anchor.saving')) el.innerHTML += '<div class="rt-sub"><b>Comando in salvataggio sul core…</b></div>';
  }

  function render() {
    const down = store.get('anchor.state') === 'down';
    const r = down ? Math.round(store.get('anchor.radius')) : pendingRadius;
    const hasPos = !!store.get('nav.position');
    panel.innerHTML = `<div class="an-info rt-card"></div>
      <div class="rt-card"><div class="rt-title">Raggio di guardia</div>
        <div class="an-radius"><button class="set-btn" data-an="minus">−</button><b>${r} m</b><button class="set-btn" data-an="plus">+</button></div>
        <div class="rt-chips">${[20, 30, 40, 60, 80, 120].map((v) => `<button class="set-btn${v === r ? ' primary' : ''}" data-an="set" data-v="${v}">${v} m</button>`).join('')}</div>
        <div class="rt-sub">Conta la catena filata più la lunghezza della barca (l'antenna GPS non è a prua), più un margine di 10-20 m per l'errore del GPS.</div>
      </div>
      <div class="rt-actions">${store.get('anchor.state') === 'unknown' ? '<button class="set-btn danger" data-an="raise">Salpa (azzera)</button>' : ''}${down
        ? '<button class="set-btn danger an-main" data-an="raise">Salpa</button>'
        : `<button class="set-btn primary an-main" data-an="drop" ${hasPos ? '' : 'disabled'}>Cala l'ancora qui</button>`}</div>
      ${!down && !hasPos ? '<div class="rt-hint">Serve la posizione GPS per calare l\'ancora.</div>' : ''}
      ${error ? `<div class="rt-error">${error}</div>` : ''}
      <div class="rt-hint">Il core controlla l'ancora anche a schermo spento: allarme se la barca esce dal cerchio o se manca la posizione per più di 30 secondi (anche dopo un riavvio del Raspberry senza GPS). <b>Il suono però esce dallo schermo</b>: tienilo acceso e con il volume alto.</div>`;
    renderInfo();
  }

  // Si ridisegna il pannello quando cambia qualcosa che ci compare (non a ogni dato, per i tocchi).
  let lastKey = null;
  setInterval(() => {
    if (!root.classList.contains('active')) return;
    const key = `${store.get('anchor.state')}|${!!store.get('nav.position')}|${store.get('anchor.radius')}`;
    if (key !== lastKey) { lastKey = key; render(); }
  }, 500);

  render();
  return { show: () => { map.redraw(); render(); update(); }, map };
}
