// Pagina di avvio: barca 3D, luci di navigazione e accesso alla plancia.

import { LOCALE, lang, setLang, t, T } from './i18n.js';
import * as store from './store.js';
import { initKioskExit } from './kiosk.js';
import { initSafety } from './safety.js';
import { initTheme, onTheme } from './theme.js';
import { createBoat3D, LIGHTS, MODES, lightsFor } from './boat3d.js';
import { watchBoatKind } from './boatkind.js';
import { startElectricalMock } from './electrical-source.js';
import { createRealIo } from './realio.js';
import { initDemo } from './demo.js';
import { startDataSource } from './source.js';

// Prima di tutto: modalità dimostrazione (ultimo stato visto, verificato subito col core).
initDemo();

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
if (MODE_CIRCUITS[params.get('mode')]) panel.setRoles(MODE_CIRCUITS[params.get("mode")]);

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

// Il suggerimento sparisce al primo tocco.
$('#boat3d').addEventListener('pointerdown', () => $('#hint').classList.add('gone'), { once: true });
setTimeout(() => $('#hint').classList.add('gone'), 9000);
