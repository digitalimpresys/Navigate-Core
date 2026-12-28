// Pagina di avvio: barca 3D, luci di navigazione e accesso alla plancia.

import { LOCALE, lang, setLang, t, T, keep } from './i18n.js';
import * as store from './store.js';
import { initKioskExit } from './kiosk.js';
import { initSafety, loraQuiet } from './safety.js';
import { initTheme, onTheme } from './theme.js';
import { createBoat3D, LIGHTS, MODES, lightsFor } from './boat3d.js';
import { watchBoatKind } from './boatkind.js';
import { startElectricalMock } from './electrical-source.js';
import { createRealIo } from './realio.js';
import { initDemo, isDemo, onDemo } from './demo.js';
import { initDock } from './dock.js';
import { startDataSource } from './source.js';

// Prima di tutto: modalità dimostrazione (spenta finché il core non dice che è accesa).
initDemo();
initDock();

const $ = (s) => document.querySelector(s);
const params = new URLSearchParams(location.search);

// ---------- Saluto e orologio ----------
function tick() {
  const now = new Date();
  $('#sb-clock').textContent = now.toLocaleTimeString(LOCALE, { hour: '2-digit', minute: '2-digit' });
  const h = now.getHours();
  $('#g-hello').textContent = h < 5 ? 'Buona notte' : h < 13 ? 'Buongiorno' : h < 18 ? 'Buon pomeriggio' : 'Buonasera';
  const d = now.toLocaleDateString(LOCALE, { weekday: 'long', day: 'numeric', month: 'long' });
  $('#g-date').textContent = d.charAt(0).toUpperCase() + d.slice(1);
}
tick(); setInterval(tick, 10000);

// ---------- Barca 3D ----------
const SIDE = (b) => (b > 0 ? 'dritta' : 'sinistra');
function describe(bearing) {
  const a = Math.abs(bearing);
  if (a < 10) return 'di prua';
  if (a > 170) return 'di poppa';
  const zone = a < 35 ? 'prua' : a < 65 ? 'mascone' : a < 115 ? 'traverso' : a < 150 ? 'giardinetto' : 'poppa';
  return `${zone} di ${SIDE(bearing)}`;
}

const viewChip = $('#view-chip');
const boat = createBoat3D($('#boat3d'), {
  sky: true,
  onView(bearing, visible) {
    const b = Math.round(((bearing % 360) + 360) % 360);
    viewChip.innerHTML = `Vista da <b>${String(b).padStart(3, '0')}°</b> ${describe(bearing)}`;
    document.querySelectorAll('.light-row').forEach((row) => row.classList.toggle('hidden', !visible.includes(row.dataset.id)));
    renderStates();
  },
});

// ---------- Cielo ----------
// Posizione e prua arrivano dal core; senza GPS si usa l'ultima posizione nota (o il Golfo di
// Trieste) e il nord in alto, e lo si dice sotto il saluto.
startDataSource(store.apply);
const HOME_POS = { lat: 45.65, lon: 13.75 };
let lastPos = HOME_POS;
try { const p = JSON.parse(localStorage.getItem('nc.lastPos') || 'null'); if (Number.isFinite(p?.lat)) lastPos = p; } catch { /* ignorato */ }
// Prova del cielo a un'altra ora senza toccare l'orologio del Raspberry: index.html?ora=22:30
// sposta solo il cielo (stelle, Sole, Luna); l'ora scorre normalmente da lì.
const skyShift = (() => {
  const m = /^(\d{1,2})[:.]?(\d{2})?$/.exec(params.get('ora') || '');
  if (!m) return 0;
  const t = new Date(); t.setHours(+m[1] % 24, +(m[2] || 0), 0, 0);
  return t - Date.now();
})();
const hhmm = (d) => (d ? d.toLocaleTimeString(LOCALE, { hour: '2-digit', minute: '2-digit' }) : '—');
let skyNote = '';
function skyTick() {
  const p = store.get('nav.position');
  const live = Number.isFinite(p?.lat) && Number.isFinite(p?.lon);
  if (live && (Math.abs(p.lat - lastPos.lat) + Math.abs(p.lon - lastPos.lon) > 0.01)) {
    lastPos = { lat: p.lat, lon: p.lon };
    try { localStorage.setItem('nc.lastPos', JSON.stringify(lastPos)); } catch { /* ignorato */ }
  }
  let hdg = store.get('nav.heading');
  if (!Number.isFinite(hdg)) hdg = store.get('nav.headingMagnetic');
  if (!Number.isFinite(hdg)) { const cog = store.get('nav.cog'), sog = store.get('nav.sog'); if (Number.isFinite(cog) && sog > 0.26) hdg = cog; }
  const pos = live ? p : lastPos;
  boat.setSky({ lat: pos.lat, lon: pos.lon, heading: Number.isFinite(hdg) ? hdg : 0, date: new Date(Date.now() + skyShift) });
  document.body.classList.toggle('sky-bright', boat.skyDay > 0.5);
  // Barche vicine (AIS e LoRa): sagome sul mare, solo con posizione nota.
  const own = live ? p : null, h = Number.isFinite(hdg) ? hdg : 0;
  boat.setGhosts(own ? (store.get('ais.targets') || []).filter((t) => Number.isFinite(t.lat) && Number.isFinite(t.lon)).map((t) => {
    const dy = (t.lat - own.lat) * 111320, dx = (t.lon - own.lon) * 111320 * Math.cos(own.lat * Math.PI / 180);
    return { id: String(t.mmsi ?? t.id ?? t.name), name: t.name || (t.mmsi ? `MMSI ${t.mmsi}` : 'barca'), dist: Math.hypot(dx, dy),
      bearingRel: Math.atan2(dx, dy) - h, courseRel: Number.isFinite(t.cog) && t.sog > 0.2 ? t.cog - h : NaN,
      alarm: !!t.alarm, old: t.ageS > 90 };
  }).filter((t) => t.dist < 37040).sort((a, b) => a.dist - b.dist) : []);
  const t = boat.skyTimes();
  if (t) {
    const note = skyShift ? ` · prova: cielo delle ${hhmm(new Date(Date.now() + skyShift))}` : !live ? ' · posizione non nota: cielo indicativo' : !Number.isFinite(hdg) ? ' · prua non nota: nord a prua' : '';
    const txt = `☀ ${hhmm(t.sunrise)} – ${hhmm(t.sunset)} · ☾ ${Math.round(t.illum * 100)}% ${t.waxing ? 'crescente' : 'calante'}, sorge ${hhmm(t.moonrise)}${note}`;
    if (txt !== skyNote) { skyNote = txt; $('#g-sky').textContent = txt; }
  }
}
setInterval(skyTick, 1000); setTimeout(skyTick, 300);

initTheme();
initKioskExit();
initSafety();
onTheme((t) => boat.setTheme(t));
boat.setTheme(document.documentElement.dataset.theme);

// ---------- Pannello luci ----------
function lightList(kind) {
  $('#lp-list').innerHTML = lightsFor(kind).map((l) => `
  <div class="light-row" data-id="${l.id}" style="--lamp:${l.css}">
    <span class="lamp"></span>
    <span><div class="l-name">${l.name}</div><div class="l-sub">${l.where} · ${l.arc}</div></span>
    <span class="l-state">Spenta</span>
  </div>`).join('');
}
lightList('sail');

// Lo stato delle luci arriva dal quadro elettrico (simulato solo in dimostrazione).
// Fanali sulle uscite vere (8DI8DO): le combinazioni li comandano davvero, anche fuori demo.
const io = createRealIo((v) => store.apply({ type: 'delta', ts: Date.now(), values: v }), () => panel.reload());
const panel = startElectricalMock(store.apply, io.isReal, { realOn: io.realOn, setReal: io.set });
// Combinazioni rapide: agiscono sui circuiti del quadro, come gli interruttori.
const MODE_CIRCUITS = {
  sail: { nav: true, steaming: false, anchor: false },
  motor: { nav: true, steaming: true, anchor: false },
  anchor: { nav: false, steaming: false, anchor: true },
  off: { nav: false, steaming: false, anchor: false },
};

const state = () => Object.fromEntries(LIGHTS.map((l) => [l.id, store.get(`lights.nav.${l.id}`) === true]));

function renderStates() {
  const s = state();
  let n = 0;
  document.querySelectorAll('.light-row').forEach((row) => {
    const on = s[row.dataset.id];
    if (on) n++;
    row.classList.toggle('on', on);
    row.querySelector('.l-state').innerHTML = !on ? 'Spenta' : row.classList.contains('hidden') ? 'Accesa<br>fuori settore' : 'Accesa<br>visibile';
  });
  $('#lp-count').textContent = n === 1 ? '1 accesa' : `${n} accese`;
  // Modalità corrispondente, se lo stato coincide con una combinazione prevista.
  const active = Object.entries(MODES).find(([, ids]) => LIGHTS.every((l) => s[l.id] === ids.includes(l.id)))?.[0];
  document.querySelectorAll('#mode-seg button').forEach((b) => b.classList.toggle('on', b.dataset.mode === active));
}

store.onUpdate(() => {
  const s = state();
  boat.setLights(s);
  boat.setSailsUp(!s.steaming && !s.anchor);
  renderStates();
});
boat.setLights(state());
boat.setSailsUp(!state().steaming && !state().anchor);
renderStates();

document.querySelectorAll('#mode-seg button').forEach((b) => b.addEventListener('click', () => panel.setRoles(MODE_CIRCUITS[b.dataset.mode])));
const startMode = MODE_CIRCUITS[params.get('mode')];
if (startMode) { panel.setRoles(startMode); if (!isDemo()) onDemo(() => panel.setRoles(startMode)); }

// Barca a vela o a motore (Setup → Barca): modello, posto delle luci e niente "A vela" a motore.
watchBoatKind((k) => {
  boat.setKind(k);
  lightList(k);
  const sailBtn = document.querySelector('#mode-seg button[data-mode="sail"]');
  if (sailBtn) sailBtn.hidden = k === 'motor';
  renderStates();
});

// ---------- Viste rapide ----------
document.querySelectorAll('.view-btns button[data-view]').forEach((b) => b.addEventListener('click', () => boat.viewFrom(+b.dataset.view)));
$('#sectors-btn').addEventListener('click', (e) => {
  const on = !e.currentTarget.classList.contains('on');
  e.currentTarget.classList.toggle('on', on);
  boat.setSectors(on);
});
if (params.get('view') !== null) boat.viewFrom(+params.get('view'));

// ---------- Scheda di una barca vicina: si apre toccando la sua sagoma sul mare ----------
const L = (it, en) => (lang === 'en' ? en : it);
const ghostId = (t) => String(t.mmsi ?? t.id ?? t.name);
const nfh = (v, d) => Number(v).toLocaleString(LOCALE, { minimumFractionDigits: d, maximumFractionDigits: d });
const deg3 = (r) => `${String(Math.round(((r * 180 / Math.PI) + 360) % 360)).padStart(3, '0')}°`;
const shipCard = $('#ship-card');
let shipSel = null;
function renderShip() {
  if (!shipSel) return;
  const tg = (store.get('ais.targets') || []).find((x) => ghostId(x) === shipSel);
  if (!tg) { shipCard.innerHTML = `<div class="sc-head"><div class="sc-name">${L('Barca non più ricevuta', 'Boat no longer received')}</div><button class="sc-x" data-close aria-label="Chiudi">✕</button></div>`; return; }
  const own = store.get('nav.position');
  const ais = tg.src === 'ais' || (tg.src == null && tg.mmsi != null);
  const rows = [];
  if (own && Number.isFinite(own.lat)) {
    const R = Math.PI / 180, p1 = own.lat * R, p2 = tg.lat * R, dl = (tg.lon - own.lon) * R;
    const h = Math.sin((p2 - p1) / 2) ** 2 + Math.cos(p1) * Math.cos(p2) * Math.sin(dl / 2) ** 2;
    const m = 2 * 6371000 * Math.asin(Math.sqrt(h));
    const brg = Math.atan2(Math.sin(dl) * Math.cos(p2), Math.cos(p1) * Math.sin(p2) - Math.sin(p1) * Math.cos(p2) * Math.cos(dl));
    rows.push([L('Distanza', 'Distance'), m < 185 ? `${Math.round(m)} m` : `${nfh(m / 1852, 2)} NM`], [L('Rilevamento', 'Bearing'), deg3(brg)]);
  }
  if (Number.isFinite(tg.sog)) rows.push([L('Velocità', 'Speed'), tg.sog > 0.26 ? `${nfh(tg.sog * 1.943844, 1)} kn` : L('ferma', 'stopped')]);
  if (Number.isFinite(tg.cog) && tg.sog > 0.26) rows.push([L('Rotta', 'Course'), deg3(tg.cog)]);
  if (Number.isFinite(tg.heading)) rows.push([L('Prua', 'Heading'), deg3(tg.heading)]);
  if (tg.cpaValid && tg.tcpa > 0) {
    rows.push(['CPA', `${nfh(tg.cpa, 2)} NM (${Math.round(tg.cpa * 1852)} m)`]);
    rows.push(['TCPA', tg.tcpa < 60 ? `${Math.round(tg.tcpa)} s` : `${Math.round(tg.tcpa / 60)} min`]);
  }
  if (tg.kind) rows.push([L('Tipo', 'Type'), `${t(tg.kind)}${tg.cls ? ` · ${L('classe', 'class')} ${tg.cls}` : ''}`]);
  const ais0 = tg.src === 'ais' || (tg.src == null && tg.mmsi != null);
  if (tg.mmsi != null) rows.push(ais0 ? ['MMSI', String(tg.mmsi)] : [L('Nodo LoRa', 'LoRa node'), (tg.mmsi >>> 0).toString(16).toUpperCase().padStart(8, '0')]);
  if (tg.callsign) rows.push([L('Nominativo', 'Call sign'), tg.callsign]);
  if (Number.isFinite(tg.ageS)) rows.push([L('Ultimo dato', 'Last data'), tg.ageS < 60 ? `${Math.round(tg.ageS)} ${L('s fa', 's ago')}` : `${Math.round(tg.ageS / 60)} ${L('min fa', 'min ago')}`]);
  const src = ais ? (tg.lora ? 'AIS · LoRa' : 'AIS') : 'LoRa';
  const go = ais ? `nav.html?app=ais&mmsi=${encodeURIComponent(tg.mmsi)}` : `nav.html?app=boats&peer=${(tg.mmsi >>> 0).toString(16).toUpperCase().padStart(8, '0')}`;
  shipCard.innerHTML = `<div class="sc-head"><div><div class="sc-name">${keep(tg.name || (tg.mmsi != null ? `MMSI ${tg.mmsi}` : L('barca', 'boat')))}</div><div class="sc-src">${src}${tg.sim ? ` · ${L('simulata', 'simulated')}` : ''}</div></div><button class="sc-x" data-close aria-label="Chiudi">✕</button></div>
    ${tg.alarm ? `<p class="sc-alarm">${L('RISCHIO COLLISIONE', 'COLLISION RISK')}</p>` : ''}
    <div class="sc-rows">${rows.map(([k, v]) => `<span>${k}</span><b>${keep(v)}</b>`).join('')}</div>
    ${!ais ? (tg.quiet ? `<p class="sc-q">${L('Allarme collisione tacitato fino al riavvio', 'Collision alarm silenced until restart')}</p><button class="sc-qb" data-quiet="0">${L('Riattiva allarme', 'Re-enable alarm')}</button>`
    : `<button class="sc-qb" data-quiet="1">${L('Tacita allarme di questa barca', 'Silence this boat\'s alarm')}</button>`) : ''}
    <a class="sc-go" href="${go}">${ais ? L('Apri nella Plancia', 'Open in Helm') : L('Apri Barche e chat', 'Open Boats and chat')}</a>`;
}
function openShip(id) { shipSel = id; shipCard.hidden = !id; renderShip(); }
shipCard.addEventListener('click', async (e) => {
  if (e.target.closest('[data-close]')) { openShip(null); return; }
  const q = e.target.closest('[data-quiet]');
  const tg = q && (store.get('ais.targets') || []).find((x) => ghostId(x) === shipSel);
  if (tg) { q.disabled = true; await loraQuiet(null, tg.mmsi, q.dataset.quiet === '1'); }
});
setInterval(renderShip, 1000);
// Un tocco breve (non un trascinamento per ruotare) sulla sagoma o sulla sua scritta.
let tapStart = null;
$('#boat3d').addEventListener('pointerdown', (e) => { tapStart = { x: e.clientX, y: e.clientY, t: Date.now() }; });
$('#boat3d').addEventListener('pointerup', (e) => {
  const st = tapStart; tapStart = null;
  if (!st || Date.now() - st.t > 600 || Math.hypot(e.clientX - st.x, e.clientY - st.y) > 10) return;
  const id = boat.pickGhost(e.clientX, e.clientY);
  if (id) openShip(id); else if (shipSel) openShip(null);
});

// Il suggerimento sparisce al primo tocco.
$('#boat3d').addEventListener('pointerdown', () => $('#hint').classList.add('gone'), { once: true });
setTimeout(() => $('#hint').classList.add('gone'), 9000);
