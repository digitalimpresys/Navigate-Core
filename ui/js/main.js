// Avvio dell'interfaccia: sceglie la sorgente dati, collega store, barca, carta e app.

import { LOCALE, lang, setLang, t, T, keep } from './i18n.js';
import * as store from './store.js';
import { fmt } from './units.js';
import { createBoat } from './boat.js';
import { createChart } from './chart.js';
import { startDataSource, fetchInfo } from './source.js';
import { initKioskExit } from './kiosk.js';
import { createMap, setSimulated } from './map.js';
import { createRoutesView } from './routes.js';
import { initOnScreenKeyboard } from './osk.js';
import { initSafety } from './safety.js';
import { createAnchorView } from './anchor.js';
import { createBoatsView } from './boats.js';
import * as userdata from './userdata.js';
import { confirmBox, notice } from './dialogs.js';
import { savedLights } from './electrical-source.js';
// Vele alzate o ammainate come nella Home: giù con luce di fonda o fanale di via (motore) accesi.
// Le luci vengono dal bus se ci sono, altrimenti dal quadro salvato in questo browser.
let litCache = { t: 0, set: new Set() };
function sailsUp() {
  const bus = ['steaming', 'anchor'].map((id) => store.get(`lights.nav.${id}`));
  if (bus.some((v) => typeof v === 'boolean')) return !bus.includes(true);
  if (Date.now() - litCache.t > 2000) litCache = { t: Date.now(), set: savedLights() };
  return !litCache.set.has('steaming') && !litCache.set.has('anchor');
}
import { createHeel, createHighway, createRadar, createPager } from './navviews.js';
const hms = (t) => new Date(t).toLocaleTimeString(LOCALE);

const $ = (s) => document.querySelector(s);
const g = store.get;

// ---------- Tema ----------
const THEMES = [['night', 'Notte'], ['day', 'Giorno'], ['red', 'Notte rossa']];
function setTheme(t) {
  document.documentElement.dataset.theme = t;
  $('#theme-label').textContent = THEMES.find(([k]) => k === t)[1];
  document.querySelectorAll('#theme-seg button').forEach((b) => b.classList.toggle('on', b.dataset.theme === t));
  try { localStorage.setItem('nc.theme', t); } catch { /* storage non disponibile */ }
}
$('#theme-btn').addEventListener('click', () => {
  const i = THEMES.findIndex(([k]) => k === document.documentElement.dataset.theme);
  setTheme(THEMES[(i + 1) % THEMES.length][0]);
});
document.querySelectorAll('#theme-seg button').forEach((b) => b.addEventListener('click', () => setTheme(b.dataset.theme)));
document.querySelectorAll('#lang-seg button').forEach((b) => {
  b.classList.toggle('on', b.dataset.lang === lang);
  b.addEventListener('click', () => { if (b.dataset.lang !== lang) changeLang(b.dataset.lang); });
});
// Il cambio lingua ricarica la pagina: prima si controlla che non si perda niente (MOB in invio,
// core spento: la pagina non si riaprirebbe e sparirebbe il pulsante MOB).
let langBusy = false;
async function changeLang(l) {
  if (langBusy) return;
  langBusy = true;
  try {
    const why = safety?.reloadBlock?.();
    if (why) { notice(t('Lingua non cambiata'), t(why), 'dlg-alarm'); return; }
    const ctl = new AbortController();
    const timer = setTimeout(() => ctl.abort(), 3000);
    let ok = false;
    try { ok = (await fetch(location.pathname, { cache: 'no-store', signal: ctl.signal })).ok; } catch { ok = false; }
    clearTimeout(timer);
    const again = safety?.reloadBlock?.();
    if (!ok || again) { notice(t('Lingua non cambiata'), t(again || 'Il core non risponde: ricaricando la pagina potresti perdere il pulsante MOB e gli allarmi. Riprova quando il core è collegato.'), 'dlg-alarm'); return; }
    setLang(l);
  } finally { langBusy = false; }
}
const params = new URLSearchParams(location.search);
let savedTheme = null;
try { savedTheme = localStorage.getItem('nc.theme'); } catch { /* ignorato */ }
setTheme(params.get('theme') || savedTheme || 'night');

initKioskExit();
initOnScreenKeyboard();

// ---------- Dock / app ----------
let routesView = null, anchorView = null, boatsView = null;
function openApp(name) {
  document.querySelectorAll('.dock-btn').forEach((b) => b.classList.toggle('active', b.dataset.app === name));
  document.querySelectorAll('.view').forEach((v) => v.classList.toggle('active', v.dataset.view === name));
  if (name === 'routes') routesView?.show();
  if (name === 'anchor') anchorView?.show();
  if (name === 'boats') boatsView?.show();
  if (name === 'nav') realMap?.redraw();
  if (name === 'settings') loadNodeSettings();
}
document.querySelectorAll('.dock-btn').forEach((b) => b.addEventListener('click', () => openApp(b.dataset.app)));
if (params.get('app')) openApp(params.get('app'));

// ---------- Orologio ----------
const tick = () => { $('#sb-clock').textContent = new Date().toLocaleTimeString(LOCALE, { hour: '2-digit', minute: '2-digit' }); };
tick(); setInterval(tick, 10000);

// ---------- Barca e carta ----------
const boat = createBoat($('#boat-stage'));
const heel = createHeel($('#heel'));
const highway = createHighway($('#lp-highway'));
const radar = createRadar($('#lp-radar'));
createPager($('#left-pager'), (i) => { highway.setVisible(i === 1); radar.setVisible(i === 2); });
const chart = createChart($('#chart'), {
  onFollowChange: (on) => $('#recenter').classList.toggle('on', on),
});
$('#recenter').classList.add('on');
// Con dati veri (niente simulatore) la plancia mostra la carta vera a tasselli; con il simulatore
// (o senza core) torna la carta disegnata con l'isola inventata, segnata come simulazione.
let realMap = null, realOn = false;
function useRealMap(on) {
  if (on && !realMap) realMap = createMap($('#real-map'), { onFollowChange: (f) => $('#recenter').classList.toggle('on', f) });
  if (on === realOn) return;
  realOn = on;
  $('#real-map').hidden = !on;
  $('#chart').hidden = on;
  $('#recenter').classList.add('on');
  if (on) realMap.recenter(); else chart.recenter();
}
$('#zoom-in').addEventListener('click', () => (realOn ? realMap.zoom(1) : chart.zoom(1.4)));
$('#zoom-out').addEventListener('click', () => (realOn ? realMap.zoom(-1) : chart.zoom(1 / 1.4)));
$('#recenter').addEventListener('click', () => (realOn ? realMap.recenter() : chart.recenter()));

// ---------- Collegamento dati ----------
const bindings = {
  sog: () => fmt.knots(g('nav.sog')),
  // Prua vera; se manca (giroscopio senza declinazione) quella magnetica, segnata con "M".
  hdg: () => (Number.isFinite(g('nav.heading')) ? fmt.bearing(g('nav.heading')) : Number.isFinite(g('nav.headingMagnetic')) ? `${fmt.bearing(g('nav.headingMagnetic'))} M` : '—'),
  cog: () => fmt.bearing(g('nav.cog')),
  depth: () => fmt.meters(g('nav.depth')),
  tws: () => fmt.knots(g('wind.tws')),
  twd: () => fmt.bearing(g('wind.twd')),
  aws: () => fmt.knots(g('wind.aws')),
  awa: () => fmt.relAngle(g('wind.awa')),
  soc: () => fmt.percent(g('elec.battery.house.soc')),
  battV: () => fmt.volts(g('elec.battery.house.voltage')),
  airT: () => fmt.celsius(g('env.airTemp')),
  lat: () => fmt.lat(g('nav.position')?.lat),
  lon: () => fmt.lon(g('nav.position')?.lon),
  wpName: () => g('route.nextWp')?.name ?? t('Nessuna rotta'),
  routeName: () => g('route.active')?.name ?? '',
  dtw: () => fmt.nm(g('route.dtw')),
  btw: () => fmt.bearing(g('route.btw')),
  eta: () => fmt.time(g('route.eta')),
  xte: () => fmt.xte(g('route.xte')),
  gnss: () => {
    // GSA dà 2D/3D; un GPS che manda solo RMC/GGA (es. Heltec V4) dà solo la qualità.
    const f = g('sys.gnss.fix') ?? (g('sys.gnss.quality') > 0 ? 'OK' : undefined);
    const sats = g('sys.gnss.sats');
    return f && f !== 'none' ? `GPS ${f}${sats !== undefined ? ` · ${sats} sat` : ''}` : f === 'none' ? 'GPS senza fix' : 'GPS —';
  },
};
const bound = [...document.querySelectorAll('[data-bind]')].map((el) => [el, bindings[el.dataset.bind]]);

const depthHist = [];
const SHALLOW_ALARM_M = 5;

// Sbandamento e beccheggio in gradi (rollio > 0 = sbandata a dritta, beccheggio > 0 = prua su).
const tilt = (rad, pos, neg) => {
  if (!Number.isFinite(rad)) return '—';
  const d = Math.round(rad * 180 / Math.PI);
  return d === 0 ? '0°' : `${Math.abs(d)}° ${d > 0 ? pos : neg}`;
};
const IMU_CAL = ['da tarare', 'scarsa', 'media', 'buona'];
// Montaggio del giroscopio (dal core): finché non è verificato con la prova lo si dice.
let imuMount = null;
const imuCheck = () => (imuMount?.verified ? '' : ' · montaggio da verificare');
const INSTRUMENTS = [
  ['SOG', 'nodi', () => fmt.knots(g('nav.sog'))],
  ['STW', 'nodi', () => fmt.knots(g('nav.stw'))],
  [lang === 'en' ? 'Heading' : 'Prua', () => `${Number.isFinite(g('nav.heading')) ? 'vera' : Number.isFinite(g('nav.headingMagnetic')) ? 'magnetica (manca la declinazione)' : 'vera'}${imuCheck()}`,
    () => fmt.bearing(g('nav.heading') ?? g('nav.headingMagnetic'))],
  ['Sbandamento', () => `D = dritta · S = sinistra${imuCheck()}`, () => tilt(g('nav.roll'), lang === 'en' ? 'STBD' : 'D', lang === 'en' ? 'PORT' : 'S')],
  ['Beccheggio', () => `prua su / giù${imuCheck()}`, () => tilt(g('nav.pitch'), lang === 'en' ? 'up' : 'su', lang === 'en' ? 'down' : 'giù')],
  ['Accostata', '°/min · D = verso dritta', () => { const r = g('nav.rateOfTurn'); return Number.isFinite(r) ? `${Math.abs(Math.round(r * 180 / Math.PI * 60))}° ${r >= 0 ? (lang === 'en' ? 'STBD' : 'D') : (lang === 'en' ? 'PORT' : 'S')}` : '—'; }],
  ['Taratura giroscopio', '0 = da tarare · 3 = buona', () => { const c = g('sys.imu.calibration'); return Number.isInteger(c) && c >= 0 && c <= 3 ? `${c} · ${IMU_CAL[c]}` : '—'; }],
  ['COG', 'vera', () => fmt.bearing(g('nav.cog'))],
  ['Profondità', 'metri', () => fmt.meters(g('nav.depth'))],
  ['Vento reale', 'nodi', () => fmt.knots(g('wind.tws'))],
  ['Angolo vento reale', 'D = dritta · S = sinistra', () => fmt.relShort(g('wind.twa'))],
  ['Direzione vento', 'da', () => fmt.bearing(g('wind.twd'))],
  ['Vento apparente', 'nodi', () => fmt.knots(g('wind.aws'))],
  ['Angolo apparente', 'D = dritta · S = sinistra', () => fmt.relShort(g('wind.awa'))],
  ['Temp. acqua', '°C', () => { const v = g('env.waterTemp'); return Number.isFinite(v) ? v.toFixed(1) : '—'; }],
  ['Pressione', 'hPa', () => { const v = g('env.pressure'); return Number.isFinite(v) ? (v / 100).toFixed(1) : '—'; }],
];
const unitOf = (u) => (typeof u === 'function' ? u() : u);
$('#inst-grid').innerHTML = INSTRUMENTS.map(([label, unit]) =>
  `<div class="inst"><div class="t-label">${label}</div><div class="big">—</div><div class="unit">${unitOf(unit)}</div></div>`).join('');
const instEls = [...document.querySelectorAll('#inst-grid .big')];
const instUnits = [...document.querySelectorAll('#inst-grid .unit')];

$('#energy-grid').innerHTML = `
  <div class="e-card"><h3>Batteria servizi</h3>
    <div class="e-big"><span id="e-soc">—</span><small>%</small></div>
    <div class="t-bar"><i id="e-soc-bar"></i></div>
    <div class="e-row"><span>Tensione</span><b id="e-v">—</b></div>
    <div class="e-row"><span>Corrente</span><b id="e-a">—</b></div>
  </div>
  <div class="e-card"><h3>Solare</h3>
    <div class="e-big"><span id="e-solar">—</span><small>W</small></div>
    <div class="e-row"><span>Bilancio</span><b id="e-balance">—</b></div>
  </div>
  <div class="e-card"><h3>Serbatoi</h3>
    <div class="tank"><div class="e-row"><span>Gasolio</span><b id="e-fuel">—</b></div><div class="tank-bar"><i id="e-fuel-bar"></i></div></div>
    <div class="tank"><div class="e-row"><span>Acqua</span><b id="e-water">—</b></div><div class="tank-bar"><i id="e-water-bar"></i></div></div>
  </div>`;

function render(msg) {
  for (const [el, fn] of bound) if (fn) el.textContent = fn();

  const soc = g('elec.battery.house.soc');
  $('#soc-bar').style.width = Number.isFinite(soc) ? `${soc * 100}%` : '0';

  const fix = g('sys.gnss.fix');
  $('#sb-gps').classList.toggle('ok', fix === '3D' || fix === '2D' || (fix === undefined && g('sys.gnss.quality') > 0));

  const depth = g('nav.depth');
  if (Number.isFinite(depth)) {
    depthHist.push(depth);
    if (depthHist.length > 120) depthHist.shift();
    const max = Math.max(...depthHist, 10);
    $('#depth-spark').setAttribute('d', 'M' + depthHist.map((d, i) => `${(i / 119) * 100},${(d / max) * 22 + 1}`).join('L'));
  }
  $('#tile-depth').classList.toggle('alarm', Number.isFinite(depth) && depth < SHALLOW_ALARM_M);

  const hdgAny = g('nav.heading') ?? g('nav.headingMagnetic');
  boat.update({ heading: hdgAny, cog: g('nav.cog'), awa: g('wind.awa'), twa: g('wind.twa'), sog: g('nav.sog'), roll: g('nav.roll'), wp: { btw: g('route.btw'), name: g('route.nextWp')?.name } });
  heel.update(g('nav.roll'), imuMount?.verified === true ? '' : 'montaggio da verificare', imuMount?.verified === true);
  {
    // Direzione di riferimento per strada e radar: in prova di rotta la rotta simulata (la prua
    // del giroscopio è quella vera, ferma al tavolo); altrimenti la prua, poi il COG.
    const own = g('nav.position'), cog = g('nav.cog'), sog = g('nav.sog');
    const simOn = g('sim.route')?.active || own?.sim === true;
    let ref = null, label = '';
    if (simOn && Number.isFinite(cog)) { ref = cog; label = 'SIMULAZIONE · rotta simulata in alto'; }
    else if (Number.isFinite(g('nav.heading'))) ref = g('nav.heading');
    else if (Number.isFinite(g('nav.headingMagnetic'))) { ref = g('nav.headingMagnetic'); label = 'prua magnetica (senza declinazione)'; }
    else if (Number.isFinite(cog) && Number.isFinite(sog) && sog > 0.5 * 0.514444) { ref = cog; label = 'rotta (COG) in alto: manca la prua'; }
    const ok = own && Number.isFinite(own.lat);
    const targets = g('ais.targets') || [];
    radar.update(ok && ref !== null ? { own, hdg: ref, label, targets } : null);
    // La strada va dove va la barca: in moto il COG, da ferma la stessa direzione del radar.
    const moving = Number.isFinite(cog) && Number.isFinite(sog) && sog > 0.5 * 0.514444;
    const road = simOn || !moving ? ref : cog;
    const roadLabel = simOn ? label : moving ? 'rotta (COG) in alto' : label || 'prua in alto (barca ferma)';
    // La barca 3D si inclina solo con il montaggio del giroscopio verificato; senza vento, vele al centro.
    const boatInfo = { sog, roll: imuMount?.verified === true ? g('nav.roll') : null, awa: g('wind.awa'), sailsUp: sailsUp() };
    const wp = { btw: g('route.btw'), name: g('route.nextWp')?.name };
    highway.update(ok && road !== null ? { own, hdg: road, label: roadLabel, targets, boat: boatInfo, wp } : { boat: boatInfo, none: true });
  }

  if (msg.values['sim.trackHistory']) chart.seedTrack(msg.values['sim.trackHistory']);
  const routeWps = g('route.active')?.waypoints;
  const next = g('route.nextWp');
  if (realOn) {
    const p = g('nav.position');
    const mob = g('alarm.mob');
    const wps = (routeWps || (next ? [next] : [])).map((w, i) => ({ id: i, name: w.name, lat: w.lat, lon: w.lon }));
    // I punti MOB si vedono sempre, anche se la destinazione è un'altra: ogni persona, e la
    // seconda posizione nota alla pressione (schermo o core) quando è diversa.
    const marks = [];
    for (const p of (mob && mob.persons) || []) {
      const tag = mob.persons.length > 1 ? ` · persona ${p.n}` : '';
      if (Number.isFinite(p.lat)) marks.push({ id: `mob-${p.id}`, name: `${p.name}${tag}`, lat: p.lat, lon: p.lon });
      if (Number.isFinite(p.altLat)) marks.push({ id: `mob-alt-${p.id}`, name: `${p.name}${tag} · ${t('altra posizione')} (${p.altSrc || '?'})`, lat: p.altLat, lon: p.altLon });
    }
    // Pressioni da decidere (o con una scelta in salvataggio): contano come persone possibili,
    // quindi sulla carta ci sono sempre.
    for (const o of (mob && mob.others) || []) {
      if (o.person !== 'pending') continue;
      if (Number.isFinite(o.lat)) marks.push({ id: `mob-${o.id}`, name: `MOB ${hms(o.t)} · da decidere`, lat: o.lat, lon: o.lon });
      if (Number.isFinite(o.altLat)) marks.push({ id: `mob-alt-${o.id}`, name: `MOB ${hms(o.t)} · ${t('altra posizione')} (${o.altSrc || '?'})`, lat: o.altLat, lon: o.altLon });
    }
    for (const m of marks) {
      const i = wps.findIndex((w) => w.lat === m.lat && w.lon === m.lon);
      if (i >= 0) wps[i].mob = true; else wps.push({ ...m, mob: true });
    }
    const an = g('anchor.position');
    realMap.update({
      own: p ? { lat: p.lat, lon: p.lon, heading: hdgAny, cog: g('nav.cog'), sog: g('nav.sog') } : null,
      targets: g('ais.targets') || [],
      wps, dest: next ? (routeWps ? next.index : 0) : null, route: routeWps || [],
      anchor: an ? { lat: an.lat, lon: an.lon, radius: g('anchor.radius') ?? 40, alarm: !!g('alarm.anchor') } : null,
    });
  } else {
    chart.update({
      position: g('nav.position'), cog: g('nav.cog'), sog: g('nav.sog'), heading: g('nav.heading'),
      aisTargets: g('ais.targets'), nextWpIndex: routeWps && next ? next.index : undefined, nextWpPos: next,
    });
  }

  setSimulated(g('sim.route')?.active || g('nav.position')?.sim === true ? 'sim' : baseSim);
  instEls.forEach((el, i) => { el.textContent = INSTRUMENTS[i][2](); });
  instUnits.forEach((el, i) => { if (typeof INSTRUMENTS[i][1] === 'function') el.textContent = INSTRUMENTS[i][1](); });

  const cur = g('elec.battery.house.current');
  const solar = g('elec.solar.power');
  $('#e-soc').textContent = fmt.percent(soc);
  $('#e-soc-bar').style.width = Number.isFinite(soc) ? `${soc * 100}%` : '0';
  $('#e-v').textContent = fmt.volts(g('elec.battery.house.voltage'));
  $('#e-a').textContent = Number.isFinite(cur) ? `${cur >= 0 ? '+' : ''}${cur.toFixed(1)} A` : '—';
  $('#e-solar').textContent = Number.isFinite(solar) ? Math.round(solar) : '—';
  $('#e-balance').textContent = Number.isFinite(cur) ? (cur >= 0 ? 'In carica' : 'In scarica') : '—';
  for (const t of ['fuel', 'water']) {
    const v = g(`tank.${t}.level`);
    $(`#e-${t}`).textContent = Number.isFinite(v) ? `${Math.round(v * 100)}%` : '—';
    $(`#e-${t}-bar`).style.width = Number.isFinite(v) ? `${v * 100}%` : '0';
  }
}

store.onUpdate(render);

let coreBase = null;
// Stato del simulatore NMEA (dal core); la simulazione di rotta si aggiunge quando è accesa.
let baseSim = false;
// Scritta in alto: cambia anche quando sulla rete NMEA 2000 compare o sparisce un simulatore.
let coreChip = () => {};
setInterval(() => coreChip(), 2000);
startDataSource(store.apply, (st) => {
  const chip = $('#sb-source');
  if (st.kind === 'mock') {
    $('#set-source').textContent = 'Simulazione nel browser';
    $('#set-sensors').innerHTML = '<span class="muted">nessun core collegato</span>';
    return;
  }
  coreBase = st.url.replace(/^ws/, 'http').replace(/\/api\/v1\/stream.*$/, '');
  if (!imuMount) loadImu();
  // simulator: true, false o null (non verificato: trattato come non reale e detto).
  const real = st.simulator === false;
  chart.setDemo(st.simulator === true);
  baseSim = st.simulator === true ? 'sim' : real ? false : 'unknown';
  setSimulated(g('sim.route')?.active || g('nav.position')?.sim === true ? 'sim' : baseSim);
  // La carta inventata solo con il simulatore certo; se non si sa, carta vera con l'avviso.
  if (st.live) useRealMap(st.simulator !== true);
  if (st.live && !routesView) {
    userdata.start();
    routesView = createRoutesView($('.view-routes:not(.view-anchor)'), { mapEl: $('#rt-map') });
    anchorView = createAnchorView($('.view-anchor'), { mapEl: $('#an-map'), coreBase: () => coreBase });
    boatsView = createBoatsView($('.view-boats'), {
      coreBase: () => coreBase,
      onUnread: (n) => { const b = $('#boats-badge'); b.hidden = !n; b.textContent = n; },
    });
  }
  coreChip = () => { const n2k = st.live && Number.isFinite(g('sys.n2k.simulator')); const txt = !st.live ? 'CORE OFFLINE' : st.simulator === true ? 'CORE · SIM' : n2k ? 'CORE · N2K SIM' : real ? 'CORE' : 'CORE · ?'; if (chip.textContent !== txt) chip.textContent = txt; chip.classList.toggle('live', st.live && real && !n2k); chip.classList.toggle('sim', st.live && (!real || n2k)); };
  coreChip();
  $('#set-source').textContent = st.simulator === true ? 'Core di bordo (simulatore NMEA attivo)' : real ? 'Core di bordo' : 'Core di bordo (stato del simulatore non verificato)';
});

// MOB e allarmi (anche nelle altre pagine). "Mostra" porta la carta sul punto MOB.
function showMob(mob) {
  openApp('nav');
  if (!mob || !Number.isFinite(mob.lat)) return;
  if (realOn) realMap.center(mob.lat, mob.lon);
}
const safety = initSafety({ showMob, openApp });
// Arrivati da un'altra pagina con "Mostra" o dopo un MOB: si centra appena arriva il punto.
if (location.hash === '#mob') {
  openApp('nav');
  const wait = setInterval(() => {
    const m = safety?.values['alarm.mob'];
    if (Number.isFinite(m?.lat) && realOn) { showMob(m); clearInterval(wait); }
  }, 500);
  setTimeout(() => clearInterval(wait), 15000);
}

// Stato dei sensori in Impostazioni.
const esc = (t) => String(t).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);
// Versione installata: version.json scritto da install.sh, più la versione del core.
async function loadVersion() {
  const el = $('#set-version');
  if (!el) return;
  const get = async (u) => { try { const r = await fetch(u, { cache: 'no-store' }); return r.ok ? await r.json() : null; } catch { return null; } };
  const [v, info] = await Promise.all([get('version.json'), get('/api/v1/info')]);
  const when = (iso) => { const d = new Date(iso); return Number.isNaN(+d) ? '' : d.toLocaleString(LOCALE, { day: '2-digit', month: '2-digit', year: 'numeric', hour: '2-digit', minute: '2-digit' }); };
  const parts = [];
  if (v?.commit) {
    parts.push(v.commit + (v.localChanges ? (lang === 'en' ? ' + local changes' : ' + modifiche locali') : ''));
    if (v.installed) parts.push(`${lang === 'en' ? 'installed' : 'installata il'} ${when(v.installed)}`);
  } else parts.push(lang === 'en' ? 'not recorded (copy not installed with install.sh)' : 'non registrata (copia non installata con install.sh)');
  if (info?.version) parts.push(`core ${info.version}`);
  el.textContent = parts.join(' · ');
}
loadVersion();

async function refreshSensors() {
  if (coreBase === null || !document.querySelector('.view[data-view="settings"].active')) return;
  const info = await fetchInfo(coreBase);
  const el = $('#set-sensors');
  if (!info) { el.innerHTML = '<span class="muted">core non raggiungibile</span>'; return; }
  if (!info.sources.length) { el.innerHTML = '<span class="muted">nessun sensore configurato</span>'; return; }
  el.innerHTML = info.sources.map((s) => {
    const fresh = s.last_age_ms !== null && s.last_age_ms < 5000;
    const state = !s.connected ? (s.last_error ?? 'non collegato')
      : fresh ? `${s.sentences} frasi` : 'collegato, nessun dato';
    return `<div class="src-item ${fresh ? 'ok' : 'err'}"><span class="dot"></span><b>${keep(s.name)}</b> · ${esc(s.kind)} · ${esc(state)}</div>`;
  }).join('');
}
setInterval(refreshSensors, 2000);
document.querySelectorAll('.dock-btn').forEach((b) => b.addEventListener('click', () => setTimeout(refreshSensors, 0)));

// Aggiorna anche senza messaggi, così i dati scaduti diventano "—".
setInterval(() => render({ values: {} }), 2000);

// ---------- Impostazioni del nodo LoRa (nome, condivisione della posizione) ----------
// `form`: aggiorna anche i campi di Impostazioni (no nel giro periodico: si starebbe scrivendo).
async function loadImu(form = true) {
  if (coreBase === null) return;
  try {
    imuMount = await (await fetch(`${coreBase}/api/v1/imu`, { cache: 'no-store' })).json();
    if (!form) return;
    const m = imuMount;
    if (document.activeElement !== $('#imu-offset')) $('#imu-offset').value = Math.round(m.headingOffsetDeg > 180 ? m.headingOffsetDeg - 360 : m.headingOffsetDeg);
    $('#imu-pitch').checked = !!m.invertPitch; $('#imu-roll').checked = !!m.invertRoll; $('#imu-ok').checked = !!m.verified;
    $('#imu-state').textContent = m.verified ? 'verificato' : 'da verificare: X del sensore verso prua, Y a sinistra (+90°, beccheggio invertito)';
  } catch { /* core non raggiungibile */ }
}
// Cambiare offset o segni toglie la conferma: va rifatta la prova con i valori nuovi.
['#imu-offset', '#imu-pitch', '#imu-roll'].forEach((s) => $(s).addEventListener('input', () => { $('#imu-ok').checked = false; }));
// Montaggio cambiato da un altro schermo: le scritte "da verificare" si aggiornano.
setInterval(() => loadImu(false), 60000);
$('#imu-save').addEventListener('click', async () => {
  if (coreBase === null) return;
  const raw = $('#imu-offset').value.trim();
  const off = Number(raw);
  if (raw === '' || !Number.isFinite(off)) { $('#imu-state').textContent = 'Correzione prua non valida: scrivi i gradi (es. 90). Non salvato.'; return; }
  const body = { headingOffsetDeg: off, invertPitch: $('#imu-pitch').checked, invertRoll: $('#imu-roll').checked, verified: $('#imu-ok').checked };
  let ok = false;
  try {
    const r = await fetch(`${coreBase}/api/v1/imu`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body), signal: AbortSignal.timeout(5000) });
    ok = r.ok;
  } catch { /* sotto */ }
  if (!ok) { $('#imu-state').textContent = 'NON SALVATO: il core non ha risposto, riprova'; return; }
  loadImu();
});

// ---------- Associazione del giroscopio alla Heltec ----------
let gp = null;
// Errore del comando appena dato (rifiuto, nessuna risposta): resta finché non si fa altro.
let gpErr = '';
// Numero dell'operazione partita da questo schermo: il messaggio del core vale solo se è di quella o dopo.
let gpOp = 0;
async function loadPair(refresh = false) {
  if (coreBase === null) return;
  try {
    const r = refresh
      ? await fetch(`${coreBase}/api/v1/imu/pair`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{"action":"status"}', signal: AbortSignal.timeout(5000) })
      : await fetch(`${coreBase}/api/v1/imu/pair`, { cache: 'no-store', signal: AbortSignal.timeout(5000) });
    const j = await r.json();
    const before = gp?.atMs;
    const boot = gp?.boot;
    gp = j.state ?? j;
    // Core ripartito: i numeri delle operazioni ricominciano da zero.
    if (boot && gp.boot !== boot) gpOp = 0;
    // Giroscopio cambiato: il montaggio è tornato "da verificare".
    if (gp.ok === true && gp.atMs !== before) loadImu();
    if (gpErr.startsWith('Annullamento') && !gp.busy) gpErr = '';
  } catch { gp = null; }
  renderPair();
  // La risposta a IMU? arriva poco dopo.
  if (refresh) setTimeout(() => loadPair(), 700);
}
function renderPair() {
  const st = gp?.status;
  $('#gp-state').textContent = !gp ? 'core non raggiungibile'
    : !gp.connected ? 'Heltec non collegata'
    : !gp.supported ? `firmware Heltec ${gp.version ?? '?'}: serve 0.3.1 o più`
    : gp.busy && gp.phase === 'waiting' ? 'nessun giroscopio associato: in attesa di quello nuovo'
    : st ? `${st.mac ?? 'nessun giroscopio'} · ${st.on ? 'ricezione accesa' : 'ricezione SPENTA'} · frasi ${st.sentences}, perse ${st.dropped}, scartate ${st.bad}, altri trasmettitori ${st.foreign} · letto ${Math.round(st.ageMs / 1000)} s fa`
    : 'in lettura…';
  const busy = !!gp?.busy;
  const can = !!gp?.connected && !!gp?.supported && !busy && !gp?.restorePending;
  $('#gp-pair').disabled = !can; $('#gp-setmac').disabled = !can;
  $('#gp-cancel').hidden = !(busy || gp?.restorePending);
  $('#gp-cancel').textContent = busy ? 'Annulla' : 'Riprova a rimettere il giroscopio di prima';
  $('#gp-undo').hidden = !gp?.undo || busy;
  if (gp?.undo) $('#gp-undo').textContent = `Torna al giroscopio di prima (${gp.undo})`;
  const mine = gp && gp.op >= gpOp;
  const msg = gp?.message && mine ? (gp.ok === true ? '✓ ' : gp.ok === false ? '⚠ ' : '… ') + gp.message : '';
  const pend = gp?.restorePending && !busy ? `⚠ Da rimettere il giroscopio di prima (${gp.restorePending}): riprovo da solo. ` : '';
  const bad = gp?.corrupt ? '⚠ File dell\'associazione rovinato: associa a mano il MAC giusto. ' : '';
  $('#gp-msg').textContent = gpErr ? `⚠ ${gpErr}` : `${bad}${pend}${msg}`;
}
async function pairCmd(body) {
  gpErr = '';
  try {
    const r = await fetch(`${coreBase}/api/v1/imu/pair`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body), signal: AbortSignal.timeout(5000) });
    const j = await r.json().catch(() => ({}));
    if (!r.ok) gpErr = j.error ?? 'il core ha rifiutato';
    else {
      gp = j.state ?? gp;
      if (body.action !== 'cancel') gpOp = gp?.op ?? gpOp;
      if (j.cancelRequested) gpErr = 'Annullamento richiesto: aspetta l\'esito qui sotto';
    }
  } catch { gpErr = 'Esito sconosciuto: il core non ha risposto. Guarda lo stato qui sopra fra qualche secondo'; }
  renderPair();
  loadPair();
}
$('#gp-pair').addEventListener('click', async () => {
  const ok = await confirmBox('Associa nuovo giroscopio: spegni il giroscopio vecchio e accendi SOLO quello nuovo (la Heltec prende il primo che sente, anche di un\'altra barca). Barca ferma. Fino a 2 minuti; se non arriva, torna quello di prima.', 'Associa');
  if (ok) pairCmd({ action: 'pair' });
});
$('#gp-setmac').addEventListener('click', async () => {
  const mac = $('#gp-mac').value.trim();
  if (!/^([0-9a-fA-F]{2}[:-]){5}[0-9a-fA-F]{2}$/.test(mac)) { $('#gp-msg').textContent = '⚠ MAC non valido: scrivilo come aa:bb:cc:dd:ee:ff'; return; }
  const ok = await confirmBox(`Associare il giroscopio ${mac}? Deve essere acceso: se non manda dati entro 15 secondi torna quello di prima.`, 'Associa');
  if (ok) pairCmd({ action: 'mac', mac });
});
$('#gp-cancel').addEventListener('click', () => pairCmd({ action: 'cancel' }));
$('#gp-undo').addEventListener('click', async () => {
  const ok = await confirmBox(`Tornare al giroscopio di prima (${gp?.undo})? Deve essere acceso.`, 'Torna');
  if (ok) pairCmd({ action: 'undo' });
});
// Durante un'associazione si segue da vicino; altrimenti ogni tanto (i contatori aiutano a capire le pause).
setInterval(() => { if (gp?.busy || gp?.restorePending) loadPair(); }, 1000);
setInterval(() => { if (document.querySelector('#gp-row')?.offsetParent) loadPair(true); }, 15000);

async function loadNodeSettings() {
  loadPair(true);
  loadImu();
  if (coreBase === null) return;
  try {
    const c = await (await fetch(`${coreBase}/api/config`, { cache: 'no-store' })).json();
    if (document.activeElement !== $('#set-node-name')) $('#set-node-name').value = c.name ?? '';
    document.querySelectorAll('#set-share button').forEach((b) => b.classList.toggle('on', (b.dataset.v === '1') === (c.share !== false)));
  } catch { /* core non raggiungibile */ }
}
async function saveNodeSetting(params) {
  if (coreBase === null) return;
  try { await fetch(`${coreBase}/api/config`, { method: 'POST', body: new URLSearchParams(params) }); } catch { /* ignorato */ }
  loadNodeSettings();
}
document.querySelectorAll('#set-share button').forEach((b) => b.addEventListener('click', () => saveNodeSetting({ share: b.dataset.v })));
$('#set-node-name').addEventListener('change', (e) => { if (e.target.value.trim()) saveNodeSetting({ name: e.target.value.trim() }); });
