// Pannello elettrico: strumenti (amperometro, voltmetro), selettore batterie e 16 circuiti.

import { LOCALE, lang, setLang, t, T } from './i18n.js';
import * as store from './store.js';
import { initKioskExit } from './kiosk.js';
import { initSafety } from './safety.js';
import { initTheme } from './theme.js';
import { SIDES, ICONS, displayName, displaySub, loadCircuits, cacheSetup, cachedSetup, boardOfOutput, DEFAULT_ARCH } from './circuits.js';
const escH = (x) => String(x ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);
import { startElectricalMock } from './electrical-source.js';
import { initDemo, isDemo } from './demo.js';

// Prima di tutto: modalità dimostrazione (ultimo stato visto, verificato subito col core).
initDemo();

const $ = (s) => document.querySelector(s);
const g = store.get;

initTheme();
initKioskExit();
initSafety();
const tick = () => { $('#sb-clock').textContent = new Date().toLocaleTimeString(LOCALE, { hour: '2-digit', minute: '2-digit' }); };
tick(); setInterval(tick, 10000);

// ---------- Strumenti analogici ----------
const ARC = 110; // ampiezza in gradi, centrata in alto
function gauge(svg, { min, max, step, major, zone }) {
  const R = 92;
  const pt = (v, r) => {
    const a = ((v - min) / (max - min) - 0.5) * ARC * Math.PI / 180;
    return [Math.sin(a) * r, -Math.cos(a) * r];
  };
  const arc = (a, b, r) => {
    const [x1, y1] = pt(a, r), [x2, y2] = pt(b, r);
    return `M${x1},${y1} A${r},${r} 0 0 1 ${x2},${y2}`;
  };
  let s = `<path class="g-track" d="${arc(min, max, R)}"/>`;
  if (zone) s += `<path class="g-zone" d="${arc(zone[0], zone[1], R)}"/>`;
  for (let v = min; v <= max + 1e-9; v += step) {
    const isMajor = Math.abs(v / major - Math.round(v / major)) < 1e-6;
    const [x1, y1] = pt(v, R - 9), [x2, y2] = pt(v, R - (isMajor ? 20 : 14));
    s += `<line class="g-tick${isMajor ? ' major' : ''}" x1="${x1}" y1="${y1}" x2="${x2}" y2="${y2}"/>`;
    if (isMajor) { const [tx, ty] = pt(v, R - 31); s += `<text class="g-num" x="${tx}" y="${ty}">${v}</text>`; }
  }
  s += `<line class="g-needle" x1="0" y1="0" x2="0" y2="${-(R - 4)}"/><circle class="g-hub" r="6"/>`;
  svg.innerHTML = s;
  const needle = svg.querySelector('.g-needle');
  return (v) => {
    const c = Math.max(min, Math.min(max, Number.isFinite(v) ? v : min));
    needle.style.transform = `rotate(${((c - min) / (max - min) - 0.5) * ARC}deg)`;
  };
}
const ampGauge = gauge($('#amp-gauge'), { min: 0, max: 30, step: 2, major: 10 });
const voltGauge = gauge($('#volt-gauge'), { min: 0, max: 15, step: 1, major: 5, zone: [12, 14.4] });

// ---------- Circuiti ----------
const SEL_LABEL = { engine: 'Batteria motore', off: 'Spento: nessuna alimentazione', house: 'Batteria servizi' };
const SEL_ANGLE = { engine: -90, off: 0, house: 90 };
store.onUpdate(render);
// Uscite vere: quelle delle schede collegate al core (8DI8DO M1…M8, modbus16relays A1…A16),
// comandate quando la pagina arriva dal Raspberry. Le altre (KC868-A16) restano simulate.
const LIVE = location.protocol.startsWith('http') && new URLSearchParams(location.search).get('mock') !== '1';
// Un'uscita è vera solo se il core ha la sua scheda nel core.toml (finché la modbus16relays non
// è configurata, A1…A16 restano simulate come prima).
let coreSources = new Set(['master']);
const sourceOf = (id) => boardOfOutput(id, cachedSetup()?.arch || DEFAULT_ARCH)?.source ?? null;
const isReal = (id) => LIVE && coreSources.has(sourceOf(id));
let selCore = null, selBusy = false, selErr = null; // selettore batterie vero (sotto)
const panel = startElectricalMock(store.apply, isReal, { realOn: (id) => g(`elec.circuit.${id}.on`) === true, setReal });
const outErr = new Map(); // uscita → [messaggio, scadenza]

// Stato vero delle schede, letto ogni secondo.
async function pollIo() {
  if (!LIVE || !loadCircuits().some((c) => sourceOf(c.id))) return;
  let boards = null;
  try { boards = await (await fetch('/api/v1/io', { cache: 'no-store', signal: AbortSignal.timeout(2500) })).json(); } catch { /* sotto */ }
  if (boards && typeof boards === 'object') coreSources = new Set(Object.keys(boards));
  const ids = loadCircuits().map((c) => c.id).filter(isReal);
  const v = {};
  for (const id of ids) {
    const b = boards?.[sourceOf(id)];
    const ok = !!b?.connected;
    const on = ok && b.do?.[+id.slice(1) - 1] === '1';
    v[`elec.circuit.${id}.on`] = on;
    v[`elec.circuit.${id}.powered`] = on;
    v[`elec.circuit.${id}.offline`] = !ok;
  }
  store.apply({ type: 'delta', values: v });
}
if (LIVE) { pollIo(); setInterval(pollIo, 1000); }

async function setReal(id, on) {
  let msg = '';
  try {
    const r = await fetch('/api/v1/io/out', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ id, on }), signal: AbortSignal.timeout(4000) });
    if (!r.ok) msg = (await r.json().catch(() => ({}))).error || 'comando rifiutato';
  } catch { msg = 'il core non risponde'; }
  if (msg) outErr.set(id, [msg, Date.now() + 5000]);
  pollIo(); setTimeout(pollIo, 300);
  render();
}

// Il pannello di guida mostra solo gli interruttori che l'amministratore ha messo nei 16 posti
// del Setup; qui si accendono e si spengono e basta.
function build() {
  const placed = loadCircuits();
  const bySlot = new Map(placed.map((c) => [c.pos, c]));
  for (const sd of SIDES) {
    let rows = '';
    for (let pos = sd.from; pos < sd.to; pos++) {
      const c = bySlot.get(pos);
      rows += c ? `
        <button class="circuit${c.name ? '' : ' free'}" data-id="${c.id}" aria-pressed="false" data-i18n-noattr title="${escH(displayName(c) + (c.sub ? ' · ' + displaySub(c) : ''))}">
          <span class="c-icon"><svg viewBox="0 0 24 24">${ICONS[c.icon] || ICONS.power}</svg></span>
          <span style="min-width:0"><div class="c-name" data-i18n-skip>${escH(displayName(c))}</div><div class="c-sub"><b>${c.id}</b> · <span class="c-amp">—</span></div></span>
          <span class="led" aria-hidden="true"></span>
          <span class="sw" aria-hidden="true"></span>
        </button>` : '<div class="circuit empty" aria-hidden="true"></div>';
    }
    $(`#side-${sd.id}`).innerHTML = `<div class="side-head"><span>${sd.name}</span></div><div class="side-grid">${rows}</div>`;
  }
  document.querySelectorAll('.circuit[data-id]').forEach((row) => row.addEventListener('click', () => {
    const id = row.dataset.id;
    const on = g(`elec.circuit.${id}.on`) !== true;
    if (isReal(id)) setReal(id, on); else panel.setCircuit(id, on);
  }));
  render();
}
build();
window.addEventListener('storage', (e) => { if (e.key === 'nc.setup.cache' || e.key === 'nc.circuits') { panel.reload(); build(); } });

// Composizione decisa nel Setup: si rilegge dal core ogni tanto (un altro schermo può cambiarla).
let lastCfg = '';
async function syncSetup() {
  if (!location.protocol.startsWith('http') || new URLSearchParams(location.search).get('mock') === '1') return;
  try {
    const r = await fetch('/api/v1/setup', { cache: 'no-store', signal: AbortSignal.timeout(4000) });
    if (!r.ok) return;
    const cfg = await r.json();
    const key = JSON.stringify([cfg.arch, cfg.panel]);
    if (key === lastCfg) return;
    lastCfg = key;
    cacheSetup(cfg);
    panel.reload();
    build();
  } catch { /* core non raggiungibile: resta la copia nel browser */ }
}
syncSetup();
setInterval(syncSetup, 10000);

function render() {
  for (const row of document.querySelectorAll('.circuit[data-id]')) {
    const id = row.dataset.id;
    const on = g(`elec.circuit.${id}.on`) === true;
    const powered = g(`elec.circuit.${id}.powered`) === true;
    const amps = g(`elec.circuit.${id}.current`);
    row.classList.toggle('on', on);
    row.classList.toggle('powered', powered);
    row.setAttribute('aria-pressed', String(on));
    if (isReal(id)) {
      const e = outErr.get(id);
      const offline = g(`elec.circuit.${id}.offline`) !== false;
      row.classList.toggle('offline', offline);
      row.querySelector('.c-amp').textContent = e && e[1] > Date.now() ? `⚠ ${e[0]}` : offline ? 'scheda non collegata' : on ? 'acceso' : 'spento';
      continue;
    }
    const noBoard = g(`elec.circuit.${id}.offline`) === true;
    row.classList.toggle('offline', noBoard);
    row.querySelector('.c-amp').textContent = noBoard ? 'scheda non collegata' : powered && Number.isFinite(amps) ? `${amps.toFixed(1)} A` : on ? 'senza alimentazione' : 'spento';
  }
  // Selettore batterie: vero se configurato nel Setup (due uscite della 8DI8DO), simulato in
  // dimostrazione, altrimenti fermo con la scritta "non collegato".
  const real = selCore?.configured === true;
  const corePos = real && ['engine', 'house', 'off'].includes(selCore.position) ? selCore.position : undefined;
  const selLive = real ? corePos !== undefined && !selBusy : isDemo();
  const sel = real ? (corePos ?? 'off') : (g('elec.selector') ?? (isDemo() ? 'off' : 'house'));
  const load = g('elec.load.current');
  const volt = g(sel === 'engine' ? 'elec.battery.engine.voltage' : 'elec.battery.house.voltage');
  ampGauge(load); voltGauge(volt);
  $('#amp-val').textContent = Number.isFinite(load) ? load.toFixed(1) : '—';
  $('#volt-val').textContent = Number.isFinite(volt) ? volt.toFixed(2) : '—';
  $('#volt-label').textContent = sel === 'engine' ? 'batteria motore' : 'batteria servizi';
  $('#sb-volt').textContent = Number.isFinite(volt) ? `${volt.toFixed(1)} V` : '—';

  $('#knob').style.transform = `rotate(${selLive ? SEL_ANGLE[sel] : 0}deg)`;
  $('#sel-state').textContent = selErr && selErr[1] > Date.now() ? `⚠ ${selErr[0]}`
    : real ? (selBusy ? 'cambio in corso…' : selCore.position === 'both' ? '⚠ TUTTE E DUE ACCESE' : !selCore.connected ? '8DI8DO non collegata'
      : corePos === undefined ? 'posizione non nota' : `${SEL_LABEL[sel]}${selCore.confirmed === false ? ' · ⚠ i contatti non confermano' : ''}`)
    : selLive ? SEL_LABEL[sel] : 'non collegato';
  document.querySelectorAll('#selector button').forEach((b) => { b.classList.toggle('on', selLive && b.dataset.sel === sel); b.disabled = !selLive; });
  document.querySelector('.selector-card').classList.toggle('off', !selLive || sel === 'off');
}

// Selettore vero (core/src/selector.rs): stato ogni secondo, comando con POST.
async function pollSelector() {
  if (!LIVE) return;
  try { selCore = await (await fetch('/api/v1/selector', { cache: 'no-store', signal: AbortSignal.timeout(2500) })).json(); } catch { /* resta l'ultimo */ }
  render();
}
if (LIVE) { pollSelector(); setInterval(pollSelector, 1000); }
async function setRealSelector(pos) {
  selBusy = true; render();
  let e = '';
  try {
    const r = await fetch('/api/v1/selector', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ position: pos }), signal: AbortSignal.timeout(15000) });
    if (!r.ok) e = (await r.json().catch(() => ({}))).error || 'comando rifiutato';
  } catch { e = 'il core non risponde'; }
  selBusy = false;
  selErr = e ? [e, Date.now() + 8000] : null;
  pollSelector();
}
document.querySelectorAll('#selector button').forEach((b) => b.addEventListener('click', () => {
  if (selCore?.configured) { if (!selBusy) setRealSelector(b.dataset.sel); } else panel.setSelector(b.dataset.sel);
}));
