// Pilota automatico (SeaTalk 1, Autohelm ST4000): un solo "telecomando" condiviso da due viste.
// - il riquadro sulla carta di Navigazione (modo, rotta, prua, timone e tasti piccoli);
// - la pagina Pilota del menu in basso, pensata per il tablet al timone: bussola grande con la
//   prua in alto e la rotta impostata, barra del timone, tasti grandi.
// I tasti vanno subito (la virata va tenuta premuta 1 s); il core li manda solo se i comandi sono
// accesi nel Setup e il pilota risponde, e dice "fatto" solo quando il pilota lo mostra.

import * as store from './store.js';
import { lang } from './i18n.js';
import { notice } from './dialogs.js';
import { makeDraggable } from './drag.js';

const L = (it, en) => (lang === 'en' ? en : it);
const D = 180 / Math.PI;
const norm = (d) => ((d % 360) + 360) % 360;
const deg = (r) => (Number.isFinite(r) ? String(Math.round(norm(r * D)) % 360).padStart(3, '0') + '°' : '—');
const MODES = { standby: ['STANDBY', 'STANDBY'], auto: ['AUTO', 'AUTO'], vane: ['VENTO', 'WIND'], track: ['ROTTA', 'TRACK'] };
const STEP = { '-1': -1, '-10': -10, '+1': 1, '+10': 10, 'tack-port': -100, 'tack-starboard': 100 };

// ---------- Il telecomando condiviso ----------
const pilot = { info: null, busy: false, msg: '', views: new Set() };
let started = false;

function refresh() { for (const v of pilot.views) v(); }

async function poll() {
  try {
    const r = await fetch('/api/v1/autopilot', { cache: 'no-store', signal: AbortSignal.timeout(5000) });
    pilot.info = r.ok ? await r.json() : null;
  } catch { pilot.info = null; }
  refresh();
}

function start() {
  if (started) return;
  started = true;
  poll();
  setInterval(poll, 3000);
  store.onUpdate(() => { if (store.get('autopilot.mode') || pilot.info) refresh(); });
}

// Il pilota si vede (riquadro e dati) se arriva il suo stato: dall'interfaccia SeaTalk, dal
// pilota finto o dalla rete NMEA 2000 (PGN Raymarine, solo lettura).
function present() {
  const i = pilot.info;
  if (store.get('autopilot.mode')) return true;
  return !!i && !!(i.sim || i.interface) && !!i.status?.linked;
}
// I comandi partono solo dall'interfaccia SeaTalk (o verso il pilota finto).
const canCommand = () => !!pilot.info && !!(pilot.info.sim || (pilot.info.commands && pilot.info.interface));
const readOnly = () => !!pilot.info && !pilot.info.sim && !pilot.info.interface;
const rudder = () => store.get('autopilot.rudder') ?? store.get('nav.rudder');

function enabled(cmd) {
  const mode = store.get('autopilot.mode');
  const needAuto = cmd !== 'auto' && cmd !== 'standby';
  return !pilot.busy && canCommand() && !!mode && !(needAuto && mode !== 'auto');
}

let msgTimer = 0;
async function send(cmd) {
  if (!enabled(cmd)) return;
  clearTimeout(msgTimer);
  pilot.busy = true; pilot.msg = L('Mando al pilota…', 'Sending to the autopilot…'); refresh();
  let res = null;
  try {
    const r = await fetch('/api/v1/autopilot', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ cmd, confirmed: true }), signal: AbortSignal.timeout(8000) });
    res = await r.json().catch(() => ({ ok: false }));
  } catch { res = { ok: false, error: L('Il Raspberry non risponde', 'The Raspberry does not answer') }; }
  pilot.busy = false;
  pilot.msg = res.ok ? L('✓ fatto', '✓ done') : '';
  refresh();
  if (!res.ok) notice(L('Comando non eseguito', 'Command not done'), (res.error || '').replace(/[&<>]/g, ''), 'warn');
  else msgTimer = setTimeout(() => { if (!pilot.busy) { pilot.msg = ''; refresh(); } }, 2500);
}

function hint() {
  if (pilot.busy || pilot.msg) return pilot.msg;
  if (readOnly()) return L('Solo lettura: i comandi al pilota non sono ancora collegati', 'Read only: autopilot commands are not connected yet');
  if (!canCommand()) return L('Comandi spenti: si accendono in Setup → Barca', 'Commands off: turn them on in Setup → Boat');
  if (store.get('autopilot.mode') && store.get('autopilot.mode') !== 'auto') return L('Per correggere la rotta inserisci prima AUTO', 'Engage AUTO first to change the course');
  return '';
}

function modeLabel(mode) { const m = MODES[mode] || ['—', '—']; return lang === 'en' ? m[1] : m[0]; }
const modeOn = (mode) => mode === 'auto' || mode === 'track' || mode === 'vane';
function rudderText(rd) {
  if (!Number.isFinite(rd)) return '—';
  const a = Math.abs(Math.round(rd * D));
  return a === 0 ? '0°' : `${a}° ${rd > 0 ? L('D', 'STBD') : L('S', 'PORT')}`;
}
function alarmText() {
  const al = store.get('autopilot.alarm');
  return al === 'offCourse' ? L('Fuori rotta', 'Off course') : al === 'windShift' ? L('Salto di vento', 'Wind shift') : al ? L('Allarme pilota', 'Autopilot alarm') : '';
}
// I tasti vanno subito al pilota, come su un telecomando (scelta di Gianni, 5 dic 2026).
// La virata no: 100° di colpo con la randa a segno è pericolosa, quindi va tenuta premuta per
// un secondo (come i due tasti insieme sui telecomandi Raymarine). Un tocco breve lo ricorda.
const HOLD_MS = 1000;
function wire(el) {
  let hold = null;
  const stop = () => { if (hold) { clearTimeout(hold.t); hold.b.classList.remove('holding'); hold = null; } };
  el.addEventListener('pointerdown', (e) => {
    const b = e.target.closest('[data-cmd^="tack"]');
    if (!b || b.disabled) return;
    stop();
    b.classList.add('holding');
    hold = { b, t: setTimeout(() => { const c = b.dataset.cmd; stop(); send(c); }, HOLD_MS) };
  });
  for (const ev of ['pointerup', 'pointercancel', 'pointerleave']) {
    el.addEventListener(ev, (e) => {
      if (!hold || (ev === 'pointerleave' && e.target !== el)) return;
      stop();
      pilot.msg = L('Per virare tieni premuto il tasto per un secondo', 'Hold the key for one second to tack');
      refresh();
      clearTimeout(msgTimer);
      msgTimer = setTimeout(() => { if (!pilot.busy) { pilot.msg = ''; refresh(); } }, 2500);
    });
  }
  el.addEventListener('contextmenu', (e) => { if (e.target.closest('[data-cmd]')) e.preventDefault(); });
  el.addEventListener('click', (e) => {
    const b = e.target.closest('[data-cmd]');
    if (b && !b.disabled && !b.dataset.cmd.startsWith('tack')) send(b.dataset.cmd);
  });
}
function paintButtons(el) { el.querySelectorAll('[data-cmd]').forEach((b) => { b.disabled = !enabled(b.dataset.cmd); }); }

// ---------- Finestrella Pilota (in tutte le pagine, si sposta col dito) ----------
// Si trascina dalla testata; il tasto "–" la riduce a una pastiglia (modo e prua) che si
// riapre con un tocco; il tasto con le frecce apre la pagina Pilota. Posizione e stato si
// ricordano per schermo (localStorage nc.pilotWin, js/drag.js). Nella pagina Pilota si nasconde.
export function initAutopilot(host, { open, hiddenOn } = {}) {
  start();
  const el = document.createElement('div');
  el.className = 'glass pil-card pil-win';
  el.hidden = true;
  el.innerHTML = `<div class="pil-head pil-drag"><span class="pil-grip" aria-hidden="true"></span><span class="pil-title">${L('Pilota', 'Autopilot')}</span><b class="pil-mode">—</b><span class="pil-sim" hidden>SIM</span>
      <span class="pil-mini-v" data-p="mini"></span>
      <span class="pil-tools">${open ? `<button class="pil-open" type="button" data-act="open" aria-label="${L('Apri la pagina Pilota', 'Open the Autopilot page')}"><svg viewBox="0 0 24 24" class="ic"><path d="M14 4h6v6M10 20H4v-6M20 4l-7 7M4 20l7-7"/></svg></button>` : ''}
      <button class="pil-open" type="button" data-act="min" aria-label="${L('Riduci', 'Minimise')}"><svg viewBox="0 0 24 24" class="ic pil-ic-min"><path d="M5 12h14"/></svg><svg viewBox="0 0 24 24" class="ic pil-ic-max"><rect x="5" y="5" width="14" height="14" rx="2"/></svg></button>
      <button class="pil-open" type="button" data-act="close" aria-label="${L('Chiudi', 'Close')}"><svg viewBox="0 0 24 24" class="ic"><path d="M6 6l12 12M18 6L6 18"/></svg></button></span></div>
    <div class="pil-body">
    <div class="pil-vals"><div><span class="k">${L('ROTTA', 'COURSE')}</span><span class="v" data-p="course">—</span></div>
      <div><span class="k">${L('PRUA', 'HEADING')}</span><span class="v" data-p="heading">—</span></div>
      <div><span class="k">${L('TIMONE', 'RUDDER')}</span><span class="v" data-p="rudder">—</span></div></div>
    <div class="pil-alarm" hidden></div>
    <div class="pil-row"><button class="set-btn" data-cmd="standby">Standby</button><button class="set-btn primary" data-cmd="auto">Auto</button></div>
    <div class="pil-row pil-steer"><button class="set-btn" data-cmd="-10">−10</button><button class="set-btn" data-cmd="-1">−1</button><button class="set-btn" data-cmd="+1">+1</button><button class="set-btn" data-cmd="+10">+10</button></div>
    <div class="pil-row"><button class="set-btn" data-cmd="tack-port">◀ ${L('Virata', 'Tack')}</button><button class="set-btn" data-cmd="tack-starboard">${L('Virata', 'Tack')} ▶</button></div>
    <div class="pil-msg"></div></div>`;
  host.appendChild(el);
  const $ = (s) => el.querySelector(s);
  wire(el);
  const win = makeDraggable(el, $('.pil-drag'), 'nc.pilotWin', { onTap: () => { if (el.classList.contains('mini')) setMini(false); } });
  el.classList.toggle('mini', !!win.get('min'));
  // Chiusa con la ✕ resta chiusa (anche dopo un ricarica) finché non la si riapre dalla pagina
  // Pilota; torna da sola se il pilota dà un allarme.
  pilot.winClosed = !!win.get('closed');
  pilot.reopenWin = () => { pilot.winClosed = false; win.set('closed', false); refresh(); };
  function setMini(on) {
    win.set('min', on);
    el.classList.toggle('mini', on);
    win.place();
  }
  el.addEventListener('click', (e) => {
    const b = e.target.closest('[data-act]');
    if (!b) return;
    if (b.dataset.act === 'open') open?.();
    if (b.dataset.act === 'min') setMini(!el.classList.contains('mini'));
    if (b.dataset.act === 'close') { pilot.winClosed = true; win.set('closed', true); refresh(); }
  });

  pilot.views.add(() => {
    const was = el.hidden;
    el.hidden = !present() || !!hiddenOn?.() || (pilot.winClosed && !alarmText());
    if (el.hidden) return;
    if (was) win.place();
    const mode = store.get('autopilot.mode');
    $('.pil-mode').textContent = modeLabel(mode);
    $('.pil-mode').className = `pil-mode${modeOn(mode) ? ' on' : ''}`;
    $('.pil-sim').hidden = !pilot.info?.sim;
    const crs = mode === 'standby' ? '—' : deg(store.get('autopilot.course'));
    $('[data-p="course"]').textContent = crs;
    $('[data-p="heading"]').textContent = deg(store.get('autopilot.heading'));
    $('[data-p="mini"]').textContent = mode === 'standby' || crs === '—' ? deg(store.get('autopilot.heading')) : crs;
    $('[data-p="rudder"]').textContent = rudderText(rudder());
    const al = alarmText();
    $('.pil-alarm').hidden = !al;
    $('.pil-alarm').textContent = al;
    el.classList.toggle('pil-alarm-on', !!al);
    paintButtons(el);
    $('.pil-msg').textContent = hint();
  });
  return { refresh };
}

// ---------- Pagina Pilota (tablet al timone) ----------
function rose() {
  // Rosa graduata: tacche ogni 5°, numeri ogni 30°, lettere cardinali. Gira tutta con la prua.
  let s = '';
  for (let a = 0; a < 360; a += 5) {
    const long = a % 30 === 0, mid = a % 10 === 0;
    const r1 = 200, r2 = long ? 180 : mid ? 187 : 192;
    s += `<line x1="0" y1="${-r1}" x2="0" y2="${-r2}" transform="rotate(${a})" class="${long ? 'tk-l' : 'tk'}"/>`;
  }
  const card = { 0: 'N', 90: 'E', 180: 'S', 270: L('O', 'W') };
  for (let a = 0; a < 360; a += 30) {
    const t = card[a] ?? String(a / 10).padStart(2, '0');
    s += `<text x="0" y="-158" transform="rotate(${a})" class="${card[a] ? 'cd' : 'nm'}">${t}</text>`;
  }
  return s;
}

export function createPilotView(root) {
  start();
  root.innerHTML = `
    <div class="pv-compass glass">
      <svg viewBox="-215 -215 430 430" class="pv-svg" aria-hidden="true">
        <circle r="205" class="pv-ring"/>
        <path class="pv-err" d=""/>
        <g class="pv-rose">${rose()}</g>
        <g class="pv-crs"><path d="M0,-206 L-13,-228 L13,-228 Z"/><line x1="0" y1="-200" x2="0" y2="-120"/></g>
        <g class="pv-wind" hidden><path d="M0,-150 L-9,-128 L0,-134 L9,-128 Z"/></g>
        <path class="pv-lubber" d="M0,-214 L-11,-192 L11,-192 Z"/>
        <line class="pv-lub-line" x1="0" y1="-190" x2="0" y2="-120"/>
      </svg>
      <div class="pv-center">
        <span class="k">${L('PRUA', 'HEADING')}</span>
        <b class="pv-hdg">—</b>
        <span class="pv-crs-txt"><span class="k">${L('ROTTA IMPOSTATA', 'SET COURSE')}</span> <b data-p="course">—</b></span>
        <span class="pv-diff"></span>
      </div>
    </div>
    <div class="pv-side">
      <div class="pv-head glass">
        <b class="pil-mode pv-mode">—</b>
        <span class="pil-sim" hidden>${L('pilota finto', 'simulated pilot')}</span>
        <div class="pv-rud">
          <span class="k">${L('TIMONE', 'RUDDER')} <b data-p="rudder">—</b></span>
          <div class="pv-rud-bar"><span class="s">${L('S', 'P')}</span><div class="pv-rud-track"><i class="pv-rud-zero"></i><i class="pv-rud-fill"></i></div><span class="d">${L('D', 'S')}</span></div>
        </div>
        <div class="pil-alarm pv-alarm" hidden></div>
        <button class="set-btn pv-winbtn" type="button" hidden>${L('Mostra la finestrella nelle altre pagine', 'Show the small window on other pages')}</button>
      </div>
      <div class="pv-keys glass">
        <div class="pv-row2"><button class="set-btn pv-standby" data-cmd="standby">Standby</button><button class="set-btn primary pv-auto" data-cmd="auto">Auto</button></div>
        <div class="pv-row4"><button class="set-btn" data-cmd="-10">−10°</button><button class="set-btn" data-cmd="-1">−1°</button><button class="set-btn" data-cmd="+1">+1°</button><button class="set-btn" data-cmd="+10">+10°</button></div>
        <div class="pv-row2"><button class="set-btn" data-cmd="tack-port">◀ ${L('Virata a sinistra', 'Tack to port')}</button><button class="set-btn" data-cmd="tack-starboard">${L('Virata a dritta', 'Tack to starboard')} ▶</button></div>
        <div class="pil-msg pv-msg"></div>
      </div>
    </div>
    <div class="pv-none glass" hidden>
      <h2>${L('Pilota non collegato', 'Autopilot not connected')}</h2>
      <p>${L('Il Raspberry non riceve dati dal pilota automatico. Quando il pilota sarà collegato (SeaTalk o rete NMEA 2000) qui vedrai la bussola, la rotta impostata e il timone, con i tasti per governarlo.',
    'The Raspberry receives no data from the autopilot. Once it is connected (SeaTalk or NMEA 2000) you will see the compass, the set course and the rudder here, with the keys to steer.')}</p>
      <p class="pv-none-tip">${L('Per provare la pagina: Setup → Barca → Pilota automatico → "Accendi il pilota finto".', 'To try this page: Setup → Boat → Autopilot → "Start the simulated pilot".')}</p>
    </div>`;
  const $ = (s) => root.querySelector(s);
  wire(root);
  $('.pv-winbtn').addEventListener('click', () => pilot.reopenWin?.());
  let visible = false;
  // La rosa gira dolcemente: si segue l'angolo più corto per non fare il giro lungo su 359→0.
  let shown = null;

  function paint() {
    if (!visible) return;
    const ok = present();
    $('.pv-none').hidden = ok;
    root.classList.toggle('pv-off', !ok);
    if (!ok) return;
    const mode = store.get('autopilot.mode');
    const hdgR = store.get('autopilot.heading'), crsR = store.get('autopilot.course');
    const hdg = Number.isFinite(hdgR) ? norm(hdgR * D) : null;
    const crs = mode !== 'standby' && Number.isFinite(crsR) ? norm(crsR * D) : null;
    $('.pv-mode').textContent = modeLabel(mode);
    $('.pv-mode').className = `pil-mode pv-mode${modeOn(mode) ? ' on' : ''}`;
    root.querySelector('.pv-head .pil-sim').hidden = !pilot.info.sim;
    $('.pv-hdg').textContent = deg(hdgR);
    $('[data-p="course"]').textContent = crs == null ? '—' : deg(crsR);
    if (hdg != null) {
      shown = shown == null ? hdg : shown + ((((hdg - shown) % 360) + 540) % 360 - 180);
      $('.pv-rose').setAttribute('transform', `rotate(${-shown})`);
    }
    const crsG = $('.pv-crs');
    crsG.style.display = crs == null || hdg == null ? 'none' : '';
    let diff = null;
    if (crs != null && hdg != null) {
      diff = ((crs - hdg + 540) % 360) - 180; // + = la rotta è a dritta della prua
      crsG.setAttribute('transform', `rotate(${diff})`);
      // Arco tra prua e rotta: si vede a colpo d'occhio quanto e da che parte manca.
      const a = Math.max(-170, Math.min(170, diff)) / D, r = 205;
      const big = Math.abs(diff) > 180 ? 1 : 0;
      $('.pv-err').setAttribute('d', Math.abs(diff) < 0.5 ? '' : `M0,${-r} A${r},${r} 0 ${big} ${diff > 0 ? 1 : 0} ${r * Math.sin(a)},${-r * Math.cos(a)}`);
      $('.pv-err').classList.toggle('far', Math.abs(diff) >= 15);
    } else $('.pv-err').setAttribute('d', '');
    $('.pv-diff').textContent = diff == null || Math.abs(diff) < 1 ? '' : `${Math.abs(Math.round(diff))}° ${diff > 0 ? L('a dritta', 'to starboard') : L('a sinistra', 'to port')}`;
    // Vento apparente intorno alla rosa (se c'è): aiuta in virata.
    const awa = store.get('wind.awa');
    const wg = $('.pv-wind');
    wg.hidden = !Number.isFinite(awa);
    if (Number.isFinite(awa)) wg.setAttribute('transform', `rotate(${awa * D})`);
    const rd = rudder();
    $('[data-p="rudder"]').textContent = rudderText(rd);
    const fill = $('.pv-rud-fill');
    if (Number.isFinite(rd)) {
      const p = Math.max(-1, Math.min(1, (rd * D) / 35)) * 50; // ±35° = fondo scala
      fill.style.left = `${p < 0 ? 50 + p : 50}%`;
      fill.style.width = `${Math.abs(p)}%`;
      fill.className = `pv-rud-fill ${p < 0 ? 'port' : 'stbd'}`;
    } else fill.style.width = '0';
    const al = alarmText();
    $('.pv-alarm').hidden = !al;
    $('.pv-alarm').textContent = al;
    paintButtons(root);
    $('.pv-winbtn').hidden = !pilot.winClosed;
    $('.pv-msg').textContent = hint();
  }
  pilot.views.add(paint);
  return {
    show() { visible = true; poll(); paint(); },
    hide() { visible = false; },
  };
}
