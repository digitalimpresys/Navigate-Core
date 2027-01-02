// Setup protetto: accesso con email e password, poi le sottopagine Barca, Architettura,
// Ingressi e uscite (composizione del pannello di guida "tieni premuto e sposta"), LoRa,
// Giroscopio e Account. Chi non ha accesso usa solo il pannello di guida (accende e spegne).
// Con ?mock=1, o senza core raggiungibile, è un'anteprima: niente viene salvato.

import { LOCALE, T, keep } from './i18n.js';
import { confirmBox } from './dialogs.js';
import { initKioskExit } from './kiosk.js';
import { initDemo } from './demo.js';
import { initDock } from './dock.js';
import { initTheme } from './theme.js';
import { initOnScreenKeyboard } from './osk.js';
import {
  SLOTS, BOARDS, DEFAULT_ARCH, boardsOf, boardOfOutput, ROLES, ICONS, ICON_NAMES, outputs, inputs, defaultMeta, defaultPanel,
  channelMeta, displayName, displaySub, cacheSetup, cachedSetup,
} from './circuits.js';
import { initSensitive, refreshSensitive } from './setup-sensors.js';
import { initPower, defaultPower } from './setup-power.js';
import { initMaps, defaultMaps } from './setup-maps.js';
import { initCameras, defaultCameras } from './setup-cameras.js';
import { initAlarms } from './setup-alarms.js';
import { initPolar } from './setup-polar.js';
import { initSystem } from './setup-system.js';
import { initLicenza } from './setup-licenza.js';
import { initStatus, mockStatus } from './setup-status.js';
import { initHardware, defaultHardware } from './setup-hardware.js';

const $ = (s) => document.querySelector(s);
const $$ = (s) => [...document.querySelectorAll(s)];
const esc = (x) => String(x ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);
const clone = (o) => JSON.parse(JSON.stringify(o ?? null));

initTheme();
initKioskExit();
// Le funzioni di prova (pilota finto) si vedono solo in modalità dimostrazione.
const demoOnly = (on) => document.querySelectorAll('[data-demo-only]').forEach((e) => { e.hidden = !on; });
// Il Setup non si ricarica quando la dimostrazione si accende o si spegne (si perderebbero le scelte in corso).
initDemo({ onChange: demoOnly }).then(demoOnly);
initDock();
initOnScreenKeyboard();
const tick = () => { $('#sb-clock').textContent = new Date().toLocaleTimeString(LOCALE, { hour: '2-digit', minute: '2-digit' }); };
tick(); setInterval(tick, 10000);

// ---------- Collegamento al core (o anteprima) ----------
const params = new URLSearchParams(location.search);
let preview = params.has('mock');
const TOKEN = 'nc.setup.token';
let token = null;
try { token = sessionStorage.getItem(TOKEN); } catch { /* ignorato */ }
const setToken = (v) => { token = v; try { v ? sessionStorage.setItem(TOKEN, v) : sessionStorage.removeItem(TOKEN); } catch { /* ignorato */ } };
const auth = () => (token ? { Authorization: `Bearer ${token}` } : {});

// Anteprima: un core finto in memoria con la configurazione dell'ultima visita.
const fake = {
  account: params.get('mock') !== 'new', email: 'admin@barca.it', session: false,
  data: { ...(cachedSetup() || {}) },
};
async function mockApi(method, path, body) {
  await new Promise((r) => setTimeout(r, 150));
  if (path === '/api/v1/setup' && method === 'GET') {
    return { ok: true, status: 200, json: { account: fake.account, session: fake.session, email: fake.session ? fake.email : undefined, ...fake.data } };
  }
  if (path === '/api/v1/setup' && method === 'PUT') { Object.assign(fake.data, body); return { ok: true, status: 200, json: { ok: true } }; }
  if (path === '/api/v1/setup/login') {
    if (!body.email || !body.password) return { ok: false, status: 401, json: { error: 'Email o password sbagliate' } };
    fake.session = true; fake.email = body.email; return { ok: true, status: 200, json: { ok: true, token: 'anteprima' } };
  }
  if (path === '/api/v1/setup/logout') { fake.session = false; return { ok: true, status: 200, json: { ok: true } }; }
  if (path === '/api/v1/setup/account') {
    if ((body.password || '').length < 6) return { ok: false, status: 400, json: { error: 'La password deve avere almeno 6 caratteri' } };
    fake.account = true; fake.session = true; fake.email = body.email; return { ok: true, status: 200, json: { ok: true, token: 'anteprima' } };
  }
  if (path === '/api/v1/maps') {
    const m = fake.data.maps || {}, p = (d, def, zooms) => ({ dir: (d || '').trim() || def, default: def, state: (d || '').trim() ? 'missing' : zooms.length ? 'ok' : 'missing', zooms });
    return { ok: true, status: 200, json: {
      tiles: p(m.tilesDir, '/var/lib/navigate/tiles', [8, 9, 10, 11, 12, 13, 14, 15, 16]),
      vector: (m.vectorFile || '').trim() ? { file: m.vectorFile.trim(), default: '/var/lib/navigate/mappa.pmtiles', state: 'missing' }
        : { file: '/var/lib/navigate/mappa.pmtiles', default: '/var/lib/navigate/mappa.pmtiles', state: 'ok', bytes: 1288490188, minZoom: 0, maxZoom: 14, bounds: [12, 39.9, 20.2, 46.1] },
      layers: { depth: p(m.layers?.depth?.dir, '/var/lib/navigate/layers/depth', [3, 4, 5, 6, 7, 8, 9, 10, 11, 12]), contours: p(m.layers?.contours?.dir, '/var/lib/navigate/layers/contours', [8, 9, 10, 11, 12, 13]), seamark: p(m.layers?.seamark?.dir, '/var/lib/navigate/layers/seamark', []) },
    } };
  }
  // Anteprima di allarmi e stato del sistema: valori inventati.
  if (path === '/api/v1/alarms/test') return fake.session ? { ok: true, status: 200, json: { ok: true } } : { ok: false, status: 401, json: {} };
  if (path === '/api/v1/io') return { ok: true, status: 200, json: { master: { connected: true, di: '10010000', do: '00000000' } } };
  if (path === '/api/v1/state') return { ok: true, status: 200, json: { values: { 'wind.tws': { value: 7.9, src: 'n2k', fresh: true }, 'nav.position': { value: { lat: 45.6496, lon: 13.7562 }, src: 'gps-usb', fresh: !!fake.data.hardware?.gps?.enabled } } } };
  if (path === '/api/v1/licenza') {
    if (method === 'POST' && body?.code) fake.lic = true;
    const lic = fake.lic ? { state: 'valid', expires: '2027-12-06', daysLeft: 365, serial: 1, accepted: { terms: 1, name: 'Anteprima', when: '2026-12-06T10:00:00Z' } } : { state: 'none', accepted: null };
    const json = { enforced: true, pi: 'M83D-SXZ7', termsVersion: 1, renewUrl: null, lastOnline: null, ...lic };
    return { ok: true, status: 200, json: method === 'POST' ? { ok: true, licenza: json } : json };
  }
  if (path === '/api/v1/demo') {
    if (method === 'PUT') { if ('on' in body) fake.demo = !!body.on; if (body.timeScale) fake.scale = body.timeScale; if ('gyro' in body) fake.gyro = !!body.gyro; if (body.cams) fake.cams = { ...(fake.cams || { bow: true, stern: false }), ...body.cams }; }
    return { ok: true, status: 200, json: { ok: true, on: !!fake.demo, timeScale: fake.scale || 1, gyro: !!fake.gyro, cams: fake.cams || { bow: true, stern: false } } };
  }
  if (path.startsWith('/api/v1/hardware')) {
    const g = { ...defaultHardware().gps, ...(fake.data.hardware?.gps || {}) };
    const gps = g.enabled ? { ...g, state: 'connected', port: '/dev/serial/by-id/usb-u-blox_AG_-_www.u-blox.com_u-blox_7_-_GPS_GNSS_Receiver-if00', portBaud: 9600, sentences: 1234, errors: 0, lastAgeMs: 400 } : { ...g, state: 'off' };
    const hh = fake.data.hardware?.heltec || {};
    const heltec = { enabled: !!hh.enabled, device: hh.device || 'auto', inConfigFile: false, ...(hh.enabled ? { connected: true, lastAgeMs: 800, info: 'V4 fw 0.3.2 id NAV-5746 radio ok' } : {}) };
    const bd = (k, ip) => { const b = fake.data.hardware?.[k] || {}; return { enabled: !!b.enabled, ip: b.ip || ip, connected: !!b.enabled }; };
    return { ok: true, status: 200, json: { gps, heltec, board8: bd('board8', '192.168.50.10'), relays16: bd('relays16', '192.168.50.11'), n2k: { allowed: true, lastAgeMs: fake.data.hardware?.board8?.enabled || hh.enabled ? 300 : null, bridge: { firmware: '0.6.0', supported: true, mac: '24:6f:28:00:00:01', rate: 45, lastAgeMs: hh.enabled ? 300 : null } }, ais: { allowed: true, messages: 120, lastAgeMs: 2000, targets: 7 }, pilot: { allowed: true, lastSeenMs: 800, commands: true, link: true }, power: { allowed: true, listening: true, problem: null, devices: 5, configured: 5 }, cameras: { allowed: true, configured: 1, visionAllowed: true, vision: { ageS: 3, hailo: true, model: 'navplotter-marine' } }, demo: !!fake.demo, computer: { kind: 'raspberry', model: 'Raspberry Pi 5 Model B Rev 1.0', code: 'M83D-SXZ7' }, net: { port: 8080, addresses: [{ ip: '192.168.1.30', wifi: true, boards: false }, { ip: '192.168.50.1', wifi: false, boards: true }] }, ports: [{ path: '/dev/serial/by-id/usb-u-blox_AG_-_www.u-blox.com_u-blox_7_-_GPS_GNSS_Receiver-if00', name: 'u-blox AG - www.u-blox.com u-blox 7 - GPS GNSS Receiver', used: false }, { path: '/dev/serial/by-id/usb-Espressif_USB_JTAG_serial_debug_unit-if00', name: 'Espressif USB JTAG serial debug unit', used: true }] } };
  }
  if (path === '/api/v1/info') {
    const on = !!fake.data.hardware?.gps?.enabled;
    return { ok: true, status: 200, json: { sources: on ? [{ name: 'gps-usb', kind: 'GPS USB', connected: true, last_age_ms: 400, device_info: '/dev/serial/by-id/usb-u-blox_AG_-_www.u-blox.com_u-blox_7_-_GPS_GNSS_Receiver-if00 · 9600 baud' }] : [] } };
  }
  if (path === '/api/v1/system/status') return { ok: true, status: 200, json: mockStatus() };
  if (path.startsWith('/api/v1/ble') || path === '/api/v1/setup/victron-key') return mockBle(method, path, body);
  return { ok: false, status: 404, json: {} };
}
// Anteprima della lettura Bluetooth: tre Victron finti come quelli di bordo, valori inventati.
const bleFake = { keys: [], searching: false };
function mockBle(method, path, body) {
  if (!fake.session && method !== 'GET') return { ok: false, status: 401, json: {} };
  if (path === '/api/v1/ble/search') { bleFake.searching = true; return { ok: true, status: 200, json: { ok: true } }; }
  if (path === '/api/v1/setup/victron-key') {
    const id = String(body.mac).toLowerCase().replace(/[^0-9a-f]/g, '');
    bleFake.keys = bleFake.keys.filter((k) => k !== id); if (body.key) bleFake.keys.push(id);
    return { ok: true, status: 200, json: { ok: true } };
  }
  const t = Date.now() / 1000, w = (a, b) => +(a + (b - a) * (0.5 + 0.5 * Math.sin(t / 7))).toFixed(2);
  const dev = (mac, name, kind, values) => {
    const id = mac.toLowerCase().replace(/:/g, '');
    return { mac, id, name, kind, rssi: -60 - (id.charCodeAt(11) % 20), ageS: 0, key: bleFake.keys.includes(id) ? 'ok' : 'nokey', values: bleFake.keys.includes(id) ? values : {} };
  };
  const devices = [
    dev('C0:1D:52:7A:10:01', 'IP22 Barca 3 uscite', 'ac', { state: 5, error: 0, v1: w(13.5, 13.6), i1: w(0.4, 1.2), v2: w(13.5, 13.6), i2: 0.3, v3: 13.4, i3: 0, temp: 24 }),
    dev('C0:1D:52:7A:10:02', 'IP22 Servizi', 'ac', { state: 4, error: 0, v1: w(14.1, 14.3), i1: w(8, 12), temp: 31 }),
    dev('D4:2B:11:66:20:03', 'Orion Smart', 'dcdc', { state: 0, error: 0, vin: 12.71, offReason: 128 }),
    dev('E8:9C:3F:05:30:04', 'SmartSolar 100/50', 'solar', { state: 3, error: 0, v: w(13.2, 13.4), i: w(9, 14), pvW: Math.round(w(120, 190)), yieldWh: 640 }),
    { ...dev('A4:C1:38:5B:00:11', 'BM6', 'bm6', {}), key: 'ok', values: { v: w(12.6, 12.8), soc: 88, temp: 17 } },
    { ...dev('A4:C1:38:5B:00:12', 'BM6', 'bm6', {}), key: 'ok', values: { v: w(12.5, 12.7), soc: 84, temp: 17 } },
    { ...dev('C8:47:80:12:00:21', 'L-12320BNNA70', 'litime', {}), key: 'ok', values: { v: w(13.2, 13.3), i: w(-4, 9), soc: 76, ah: 243.2, temp: 19, cycles: 41, cell1: 3.311, cell2: 3.314, cell3: 3.309, cell4: 3.312 } },
  ].filter((d) => bleFake.searching || bleFake.keys.includes(d.id) || d.kind === 'bm6' || d.kind === 'litime');
  return { ok: true, status: 200, json: { listening: true, searching: bleFake.searching, problem: null, keys: bleFake.keys, devices } };
}
async function api(method, path, body) {
  if (preview) return mockApi(method, path, body);
  const r = await fetch(path, {
    method, cache: 'no-store', signal: AbortSignal.timeout(8000),
    headers: { ...(body ? { 'Content-Type': 'application/json' } : {}), ...auth() },
    body: body ? JSON.stringify(body) : undefined,
  });
  return { ok: r.ok, status: r.status, json: await r.json().catch(() => ({})) };
}

// ---------- Stato ----------
let cfg = null;              // ultima lettura di /api/v1/setup
let arch = clone(DEFAULT_ARCH);
let panel = defaultPanel();
let inputNames = {};
let dirty = { boat: false, arch: false, panel: false, power: false, maps: false, traffic: false, cameras: false, alarms: false, polar: false, autopilot: false };
let power = null;
let hardware = null;
let maps = null;
let cameras = null;

async function load() {
  let r;
  try { r = await api('GET', '/api/v1/setup'); } catch { r = null; }
  if (!r || !r.ok || typeof r.json.account !== 'boolean') {
    // Core non raggiungibile (o pagina aperta fuori dal Raspberry): anteprima.
    if (!preview) { preview = true; return load(); }
    return;
  }
  $('#su-preview').hidden = !preview;
  cfg = r.json;
  if (!cfg.account) return showLogin('create');
  if (!cfg.session) { setToken(null); return showLogin('login'); }
  cacheSetup(cfg);
  arch = { ...DEFAULT_ARCH, ...(cfg.arch || {}) };
  panel = cfg.panel?.slots ? clone(cfg.panel) : defaultPanel();
  panel.channels ??= {};
  inputNames = clone(cfg.inputs) || {};
  power = cfg.power?.batteries ? clone(cfg.power) : defaultPower();
  hardware = { ...defaultHardware(), ...clone(cfg.hardware || {}) };
  hardware.gps = { ...defaultHardware().gps, ...(hardware.gps || {}) };
  maps = { ...defaultMaps(), ...(clone(cfg.maps) || {}) };
  maps.layers = { ...defaultMaps().layers, ...(maps.layers || {}) };
  cameras = cfg.cameras?.list ? clone(cfg.cameras) : defaultCameras();
  camerasPage.setSaved(cfg.cameras?.list);
  dirty = { boat: false, arch: false, panel: false, power: false, maps: false, traffic: false, cameras: false, alarms: false, polar: false, autopilot: false };
  showMain();
}

// ---------- Accesso ----------
let loginMode = 'login';
function showLogin(mode, err = '') {
  loginMode = mode;
  $('#su-main').hidden = true; $('#su-login').hidden = false;
  $('#su-user').hidden = true; $('#su-logout').hidden = true;
  const create = mode === 'create';
  $('#su-login-title').textContent = create ? 'Crea l\'account amministratore' : 'Accesso al Setup';
  $('#su-login-sub').textContent = create
    ? 'Primo accesso: scegli email e password dell\'amministratore. Servono per cambiare schede, pannello elettrico, LoRa e giroscopio.'
    : 'Solo l\'amministratore della barca cambia schede, pannello elettrico, LoRa e giroscopio. Al timone si usa il pannello di guida.';
  $('#su-pass2-row').hidden = !create;
  $('#su-login-btn').textContent = create ? 'Crea e entra' : 'Entra';
  $('#su-pass').value = ''; $('#su-pass2').value = '';
  $('#su-login-err').textContent = err;
}
$('#su-login-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const email = $('#su-email').value.trim(), password = $('#su-pass').value;
  const err = (m) => { $('#su-login-err').textContent = m; };
  if (!email.includes('@')) return err('Scrivi l\'email');
  if (!password) return err('Scrivi la password');
  if (loginMode === 'create') {
    if (password.length < 6) return err('La password deve avere almeno 6 caratteri');
    if (password !== $('#su-pass2').value) return err('Le due password non sono uguali');
  }
  $('#su-login-btn').disabled = true; err(loginMode === 'create' ? 'Creo l\'account…' : 'Controllo…');
  let r;
  try { r = await api('POST', loginMode === 'create' ? '/api/v1/setup/account' : '/api/v1/setup/login', { email, password }); } catch { r = null; }
  $('#su-login-btn').disabled = false;
  if (!r) return err('Il core non risponde, riprova');
  if (!r.ok) return err(r.json.error || 'Accesso rifiutato');
  setToken(r.json.token); err('');
  touch();
  load();
});
async function logout(reason = '') {
  try { await api('POST', '/api/v1/setup/logout'); } catch { /* ignorato */ }
  setToken(null);
  showLogin('login', reason);
}
$('#su-logout').addEventListener('click', () => logout());
const denied = () => { setToken(null); showLogin('login', 'Sessione scaduta: rifai l\'accesso'); };

// Uscita automatica dopo 10 minuti senza tocchi (un tablet lasciato aperto al timone).
let lastTouch = Date.now();
const touch = () => { lastTouch = Date.now(); };
['pointerdown', 'keydown'].forEach((ev) => document.addEventListener(ev, touch, { capture: true }));
setInterval(() => { if (!$('#su-main').hidden && Date.now() - lastTouch > 10 * 60 * 1000) logout('Setup chiuso dopo 10 minuti senza tocchi'); }, 15000);
// Mentre si lavora la sessione nel core si rinnova (scade dopo 10 minuti senza richieste).
setInterval(async () => {
  if (preview || !token || $('#su-main').hidden || Date.now() - lastTouch > 3 * 60 * 1000) return;
  try { const r = await api('GET', '/api/v1/setup'); if (r.ok && !r.json.session) denied(); } catch { /* ignorato */ }
}, 2 * 60 * 1000);
// Uscendo dal Setup (Plancia, Pannello…) la sessione si chiude: al ritorno serve di nuovo la password.
window.addEventListener('pagehide', () => {
  if (preview || !token) return;
  try { fetch('/api/v1/setup/logout', { method: 'POST', keepalive: true, headers: auth() }); } catch { /* ignorato */ }
  setToken(null);
});

// ---------- Pagine ----------
const PAGES = ['status', 'hardware', 'boat', 'arch', 'power', 'io', 'lora', 'gyro', 'traffic', 'alarms', 'cameras', 'maps', 'system', 'licenza', 'account'];
function showMain() {
  $('#su-login').hidden = true; $('#su-main').hidden = false;
  $('#su-user').hidden = false; $('#su-user').innerHTML = keep(cfg.email || '');
  $('#su-logout').hidden = false;
  hardwarePage.render(); fillBoat(); renderArch(); renderIo(); renderInputs(); powerPage.render(); mapsPage.render(); camerasPage.render(); fillTraffic(); alarmsPage.render(); polarPage.render(); fillPilot(); fillSelector();
  $('#su-acc-email').value = cfg.email || '';
  renderMounted();
  showPage(PAGES.includes(location.hash.slice(1)) ? location.hash.slice(1) : 'status');
}
function showPage(p) {
  $$('#su-tabs button').forEach((b) => b.classList.toggle('on', b.dataset.page === p));
  $$('.su-page').forEach((el) => { el.hidden = el.dataset.page !== p; });
  if (location.hash.slice(1) !== p) history.replaceState(null, '', `#${p}`);
  if ((p === 'lora' || p === 'gyro') && !preview) refreshSensitive();
  if (p === 'arch') loadMasterState();
  if (p === 'lora') loadLoraState();
  if (p === 'maps') mapsPage.refresh();
  if (p === 'traffic') loadTraffic();
  if (p === 'alarms') { alarmsPage.render(); alarmsPage.refresh(); }
  if (p === 'boat') { polarPage.redraw(); pilotState(); }
  if (p === 'cameras') camerasPage.refresh();
  if (p === 'system') systemPage.refresh();
  if (p === 'status') statusPage.refresh();
  if (p === 'licenza') licenzaPage.refresh();
  if (p === 'hardware') hardwarePage.refresh();
}
$$('#su-tabs button').forEach((b) => b.addEventListener('click', () => showPage(b.dataset.page)));
window.addEventListener('hashchange', () => { if (!$('#su-main').hidden) showPage(location.hash.slice(1) || 'status'); });

function msg(key, text, kind = '') {
  const el = $(`[data-msg="${key}"]`);
  el.textContent = text; el.className = `su-msg ${kind}`;
}
const markDirty = (key) => { dirty[key] = true; msg(key === 'arch' ? 'arch' : key, 'modifiche da salvare', 'warn'); };
async function save(key, body) {
  msg(key, 'salvo…');
  let r;
  try { r = await api('PUT', '/api/v1/setup', body); } catch { r = null; }
  if (r?.status === 401) return denied();
  if (!r?.ok) return msg(key, r?.json?.error ? `NON SALVATO: ${r.json.error}` : 'NON SALVATO: il core non ha risposto, riprova', 'bad');
  Object.assign(cfg, body); cacheSetup(cfg);
  dirty[key] = false;
  msg(key, preview ? '✓ salvato (anteprima: solo in questo schermo)' : '✓ salvato', 'good');
}

// ---------- Impianto elettrico ----------
const powerPage = initPower({
  get: () => power,
  set: (p) => { power = p; },
  dirty: () => markDirty('power'),
  confirm: (text, ok) => confirmBox(text, ok),
  api: (method, path, body) => api(method, path, body),
  denied: () => denied(),
  msg: (text, cls) => msg('power', text, cls),
});
$('[data-save="power"]').addEventListener('click', () => {
  const bad = power.batteries.find((b) => !String(b.name).trim() || !(b.ah > 0));
  if (bad) return msg('power', `Controlla nome e capacità di ${bad.name || 'una batteria'}`, 'bad');
  save('power', { power: clone(power) });
});

// ---------- Allarmi ----------
const alarmsPage = initAlarms({
  get: () => cfg?.alarms,
  power: () => power,
  dirty: () => markDirty('alarms'),
  msg: (text, cls) => msg('alarms', text, cls),
  save: (alarms) => save('alarms', { alarms }),
  inputNames: () => inputNames,
  api: (method, path, body) => api(method, path, body),
  postConfig: async (form) => {
    if (preview) return null;
    try {
      return await fetch('/api/config', { method: 'POST', body: form, headers: auth(), signal: AbortSignal.timeout(8000) });
    } catch { return { ok: false, status: 0 }; }
  },
});

// ---------- Traffico (navi AIS, barche LoRa) ----------
function fillTraffic() {
  const tr = cfg.traffic || {};
  $$('[data-traffic]').forEach((el) => { el.checked = tr[el.dataset.traffic] !== false; });
  $('#ext-net').value = cfg.external?.network === 'meshtastic' ? 'meshtastic' : 'none';
}
$$('[data-traffic]').forEach((el) => el.addEventListener('change', () => markDirty('traffic')));
$('#ext-net').addEventListener('change', () => markDirty('traffic'));
$('[data-save="traffic"]').addEventListener('click', () => {
  const traffic = {};
  $$('[data-traffic]').forEach((el) => { traffic[el.dataset.traffic] = el.checked; });
  save('traffic', { traffic, external: { network: $('#ext-net').value } });
});
let trafficTimer = null;
async function loadTraffic() {
  clearTimeout(trafficTimer);
  if ($('#su-traffic').hidden || $('#su-main').hidden) return;
  let st = null;
  if (preview) st = { ais: { messages: 1284, own: 0, lastAgeS: 1, targets: 6 }, lora: { targets: 2 } };
  else { try { const r = await api('GET', '/api/v1/traffic'); if (r.ok) st = r.json; } catch { /* ignorato */ } }
  const set = (id, text, cls) => { const el = $(id); el.textContent = text; el.className = `su-state ${cls}`; };
  if (!st) set('#tr-ais-state', 'il core non risponde', 'warn');
  else {
    const a = st.ais;
    if (!a.messages) set('#tr-ais-state', 'nessun messaggio AIS ricevuto finora', 'warn');
    else set('#tr-ais-state', `ricevitore attivo: ${a.messages} messaggi, l'ultimo ${a.lastAgeS ?? '?'} s fa · ${a.targets} navi sulla carta`, a.lastAgeS != null && a.lastAgeS < 120 ? 'good' : 'warn');
    set('#tr-lora-state', `${st.lora.targets} barche LoRa sulla carta`, '');
  }
  let ex = null;
  if (preview) ex = { network: 'none' };
  else { try { const r = await api('GET', '/api/v1/external'); if (r.ok) ex = r.json; } catch { /* ignorato */ } }
  if (!ex) set('#ext-state', 'il core non risponde', 'warn');
  else if (ex.network === 'none') set('#ext-state', 'spenta', '');
  else if (!ex.ok) set('#ext-state', ex.error, 'warn');
  else set('#ext-state', `collegata: ${ex.nodes.length} nodi, ${ex.nodes.filter((n) => n.lat != null).length} con posizione`, 'good');
  trafficTimer = setTimeout(loadTraffic, 3000);
}

// ---------- Mappe ----------
const systemPage = initSystem({
  api: (method, path, body) => api(method, path, body),
  msg: (text, cls) => msg('system', text, cls),
  confirm: (text) => confirmBox(text, 'Conferma'),
});
// ---------- Configurazione (livelli dell'hardware di bordo) ----------
const hardwarePage = initHardware({
  get: () => hardware,
  set: (h) => { hardware = h; },
  dirty: () => markDirty('hardware'),
  api: (method, path, body) => api(method, path, body),
  save: () => saveHardware(),
});
// Il Modbus 16 relè della Configurazione è l'estensione dell'Architettura: si tengono insieme.
async function saveHardware() {
  const body = { hardware: clone(hardware) };
  const r16 = hardware.relays16?.enabled;
  if (typeof r16 === 'boolean' && r16 !== (arch.extension === 'modbus16relays')) {
    arch.extension = r16 ? 'modbus16relays' : null;
    body.arch = { master: '8di8do', extension: arch.extension };
    renderArch(); renderIo(); renderInputs();
  }
  await save('hardware', body);
  hardwarePage.saved();
}
$('[data-save="hardware"]').addEventListener('click', () => saveHardware());
const licenzaPage = initLicenza({ api: (method, path, body) => api(method, path, body) });
const statusPage = initStatus({ api: (method, path, body) => api(method, path, body) });
const mapsPage = initMaps({
  get: () => maps,
  dirty: () => markDirty('maps'),
  api: (method, path, body) => api(method, path, body),
});
$('[data-save="maps"]').addEventListener('click', async () => {
  const err = mapsPage.check();
  if (err) return msg('maps', err, 'bad');
  await save('maps', { maps: clone(maps) });
  mapsPage.refresh();
});

// ---------- Telecamere ----------
const camerasPage = initCameras({
  get: () => cameras,
  dirty: () => markDirty('cameras'),
  api: (method, path, body) => api(method, path, body),
  confirm: (text, ok) => confirmBox(text, ok),
  msg: (text, cls) => msg('cameras', text, cls),
});
$('[data-save="cameras"]').addEventListener('click', async () => {
  const err = camerasPage.check();
  if (err) return msg('cameras', err, 'bad');
  await save('cameras', { cameras: clone(cameras) });
  if (!dirty.cameras) { camerasPage.setSaved(cameras.list); camerasPage.render(); }
});

// ---------- A) Barca ----------
const BOAT_NUM = ['loa', 'beam', 'height', 'draft', 'fuelLph'];
function fillBoat() {
  const b = cfg.boat || {};
  $$('[data-boat]').forEach((el) => { el.value = b[el.dataset.boat] ?? ''; });
  $('[data-boat="kind"]').value = b.kind === 'motor' ? 'motor' : 'sail';
  boatFig();
}
// Disegno della barca sotto i dati: a vela o a motore, come il tipo scelto.
function boatFig() {
  const k = $('[data-boat="kind"]').value;
  $$('.su-boat-fig').forEach((f) => f.toggleAttribute('hidden', f.dataset.fig !== k)); // SVG: niente proprietà .hidden
}
$('[data-boat="kind"]').addEventListener('change', boatFig);
$$('[data-boat]').forEach((el) => el.addEventListener('input', () => markDirty('boat')));
$('[data-save="boat"]').addEventListener('click', () => {
  const boat = {};
  for (const el of $$('[data-boat]')) {
    const k = el.dataset.boat, v = el.value.trim();
    if (BOAT_NUM.includes(k)) {
      if (v === '') { boat[k] = null; continue; }
      const n = Number(v.replace(',', '.'));
      if (!Number.isFinite(n) || n < 0) return msg('boat', `Valore non valido: ${el.closest('label').querySelector('span').textContent}`, 'bad');
      boat[k] = Math.round(n * 100) / 100;
    } else boat[k] = v;
  }
  if (boat.mmsi && !/^\d{9}$/.test(boat.mmsi)) return msg('boat', 'L\'MMSI ha 9 cifre (o lascialo vuoto)', 'bad');
  save('boat', { boat });
});

// Polare della barca (stessa pagina)
const polarPage = initPolar({
  get: () => cfg?.polar,
  boat: () => cfg?.boat,
  dirty: () => markDirty('polar'),
  msg: (text, cls) => msg('polar', text, cls),
});
$('[data-save="polar"]').addEventListener('click', () => {
  const polar = polarPage.value();
  if (polar) save('polar', { polar });
});

// Pilota automatico (stessa pagina): comandi permessi o no, pilota finto per le prove
// Selettore batterie: due uscite M della 8DI8DO (sezione "selector", core/src/selector.rs).
const SEL_OUTS = ['', 'M1', 'M2', 'M3', 'M4', 'M5', 'M6', 'M7', 'M8'];
const SEL_INS = ['', 'I1', 'I2', 'I3', 'I4', 'I5', 'I6', 'I7', 'I8'];
const SEL_OPTS = { engineOut: SEL_OUTS, houseOut: SEL_OUTS, engineIn: SEL_INS, houseIn: SEL_INS };
function fillSelector() {
  const v = cfg?.selector || {};
  $('[data-sel="enabled"]').checked = v.enabled === true;
  for (const [k, list] of Object.entries(SEL_OPTS)) {
    $(`[data-sel="${k}"]`).innerHTML = list.map((o) => `<option value="${o}" ${(v[k] || '') === o ? 'selected' : ''}>${o || (k.endsWith('In') ? 'nessuna' : '—')}</option>`).join('');
  }
}
document.querySelectorAll('[data-sel]').forEach((e) => e.addEventListener('change', () => markDirty('selector')));
$('[data-save="selector"]').addEventListener('click', () => {
  const v = { enabled: $('[data-sel="enabled"]').checked };
  for (const k of Object.keys(SEL_OPTS)) v[k] = $(`[data-sel="${k}"]`).value || null;
  if (v.enabled && (!v.engineOut || !v.houseOut)) return msg('selector', 'Scegli le due uscite', 'bad');
  if (v.enabled && v.engineOut === v.houseOut) return msg('selector', 'Le due uscite devono essere diverse', 'bad');
  save('selector', { selector: v });
});

function fillPilot() { $('[data-ap="commands"]').checked = cfg?.autopilot?.commands === true; }
$('[data-ap="commands"]').addEventListener('change', () => markDirty('autopilot'));
$('[data-save="autopilot"]').addEventListener('click', () => save('autopilot', { autopilot: { ...(cfg?.autopilot || {}), commands: $('[data-ap="commands"]').checked } }));
let pilotSim = false;
async function pilotState() {
  let st = null;
  if (!preview) { try { const r = await fetch('/api/v1/autopilot', { cache: 'no-store', signal: AbortSignal.timeout(5000) }); st = r.ok ? await r.json() : null; } catch { st = null; } }
  pilotSim = !!st?.sim;
  const s = st?.status;
  $('#ap-state').textContent = !st ? 'Stato del pilota non disponibile (core non raggiungibile).'
    : s?.linked ? `${st.sim ? 'Pilota finto' : 'Pilota collegato'}: ${String(s.mode).toUpperCase()}, prua ${Math.round(s.heading)}°.`
      : st.interface ? 'Interfaccia SeaTalk configurata, ma il pilota non si sente: è acceso? È collegato al filo SeaTalk?'
        : 'Nessuna interfaccia SeaTalk configurata nel core (sorgente kind = "seatalk" in /etc/navigate/core.toml).';
  $('#ap-sim').textContent = pilotSim ? 'Spegni il pilota finto' : 'Accendi il pilota finto';
}
$('#ap-sim').addEventListener('click', async () => {
  if (preview) return;
  try { await fetch('/api/v1/autopilot/sim', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ on: !pilotSim }) }); } catch { /* ignorato */ }
  setTimeout(pilotState, 600);
});
setInterval(() => { if (!$('#su-main').hidden && location.hash === '#boat') pilotState(); }, 4000);

// ---------- B) Architettura ----------
function renderArch() {
  const ext = arch.extension || 'none';
  $$('#su-ext-seg button').forEach((b) => b.classList.toggle('on', b.dataset.ext === ext));
  $('#su-ext-card').classList.toggle('on', ext !== 'none');
  $('#su-ext-specs').hidden = ext === 'none';
  $('#su-ext-card h3').textContent = ext === 'none' ? 'Nessuna estensione' : BOARDS[ext].hw;
  $('#su-ext-state').textContent = ext === 'none' ? 'facoltativa' : 'scelta';
  $('#su-ext-specs').innerHTML = (EXT_SPECS[ext] || []).map((s) => `<li>${s}</li>`).join('');
}
const EXT_SPECS = {
  modbus16relays: [
    '<b>16</b> relè A1…A16 per i servizi (10 A, contatti NA e NC)',
    'Modbus TCP, cavo di rete: due porte LAN, alimentazione PoE o 7…36 V',
    'Nel core è la sorgente "servizi" (kind = "modbus")',
  ],
  'kc868-a16': [
    '<b>16</b> uscite A1…A16 per i servizi, <b>16</b> ingressi X1…X16',
    'Non ancora collegata al core: le sue uscite restano simulate',
  ],
};
$$('#su-ext-seg button').forEach((b) => b.addEventListener('click', () => {
  arch.extension = b.dataset.ext === 'none' ? null : b.dataset.ext;
  renderArch(); renderIo(); renderInputs(); markDirty('arch');
}));
$('[data-save="arch"]').addEventListener('click', () => save('arch', { arch: { master: '8di8do', extension: arch.extension ?? null } }));
async function loadMasterState() {
  const el = $('#su-master-state');
  if (preview) { el.textContent = 'anteprima'; el.className = 'su-state'; return; }
  try {
    const info = await (await fetch('/api/v1/info', { cache: 'no-store', signal: AbortSignal.timeout(5000) })).json();
    const io = (info.sources || []).find((s) => /^scheda I\/O/.test(s.kind || ''));
    el.textContent = !io ? 'non configurata nel core' : io.connected ? 'collegata' : 'non collegata';
    el.className = `su-state ${io?.connected ? 'good' : 'warn'}`;
  } catch { el.textContent = '—'; }
}

// ---------- Ingressi e uscite: composizione del pannello di guida ----------
const icon = (name) => `<svg viewBox="0 0 24 24">${ICONS[name] || ICONS.power}</svg>`;
const meta = (id) => ({ id, ...channelMeta(id, panel) });
let selected = null;   // uscita aperta nell'editor

function tileHtml(id, extra = '') {
  const c = meta(id);
  const off = !outputs(arch).some((o) => o.id === id);
  return `<div class="su-tile${off ? ' off' : ''}${selected === id ? ' sel' : ''} ${extra}" data-id="${esc(id)}">
    <span class="c-icon">${icon(c.icon)}</span>
    <span class="su-tl"><span class="c-name">${keep(displayName(c))}</span><span class="c-sub">${off ? 'scheda tolta: non compare' : keep(displaySub(c) || '—')}</span></span>
    <b class="su-id">${esc(id)}</b></div>`;
}
function renderIo() {
  const sideHtml = (from, to, label) => `<div class="su-side"><div class="side-head"><span>${label}</span><span>${from + 1}–${to}</span></div>
    <div class="su-side-grid">${Array.from({ length: to - from }, (_, k) => {
      const pos = from + k, id = panel.slots[pos];
      return `<div class="su-slot${id ? '' : ' empty'}" data-pos="${pos}">${id ? tileHtml(id) : `<span class="su-slot-n">${pos + 1}</span><span class="su-slot-free">posto libero</span>`}</div>`;
    }).join('')}</div></div>`;
  $('#su-slots').innerHTML = sideHtml(0, 8, 'Lato sinistro') + sideHtml(8, 16, 'Lato destro');
  const placed = new Set(panel.slots.filter(Boolean));
  const groups = boardsOf(arch);
  $('#su-palette').innerHTML = groups.map((b) => {
    const free = outputs(arch).filter((o) => o.board === b.id && !placed.has(o.id));
    const note = b.id === '8di8do' ? 'master · di solito fuori dal pannello' : 'servizi';
    return `<div class="su-pal-group"><div class="su-pal-title">${esc(b.name)} <span>${note}</span></div>
      ${free.length ? free.map((o) => tileHtml(o.id, 'pal')).join('') : '<div class="su-pal-empty">tutte nel pannello</div>'}</div>`;
  }).join('');
  renderEditor();
}

function renderEditor() {
  const ed = $('#su-editor');
  $('.su-io-side').classList.toggle('editing', !!selected);
  if (!selected) { ed.hidden = true; return; }
  const c = meta(selected);
  const pos = panel.slots.indexOf(selected);
  ed.hidden = false;
  ed.innerHTML = `<div class="su-ed-head"><b>${esc(selected)}</b><span class="muted-s">${pos >= 0 ? `posto ${pos + 1}` : 'non nel pannello'}</span><button class="su-x" data-ed="close" aria-label="Chiudi">×</button></div>
    <label class="su-field"><span>Nome</span><input data-f="name" type="text" maxlength="28" value="${esc(c.name)}" placeholder="${esc(T`Uscita ${selected}`)}"></label>
    <label class="su-field"><span>Descrizione</span><input data-f="sub" type="text" maxlength="40" value="${esc(c.sub)}"></label>
    <div class="su-field"><span>Simbolo</span><div class="su-icons">${Object.keys(ICONS).map((k) => `<button type="button" class="${k === c.icon ? 'on' : ''}" data-icon="${k}" title="${esc(ICON_NAMES[k])}">${icon(k)}</button>`).join('')}</div></div>
    <div class="su-ed-row">
      <label class="su-field"><span>Assorbimento</span><div class="su-unit"><input data-f="amps" type="number" step="0.1" min="0" max="60" value="${c.amps ?? ''}"><b>A</b></div></label>
      <label class="su-field"><span>Luci della barca 3D</span><select data-f="role">${Object.entries(ROLES).map(([k, r]) => `<option value="${k}"${(c.role || '') === k ? ' selected' : ''}>${esc(r.name)}</option>`).join('')}</select></label>
    </div>
    ${selected.startsWith('A') ? `<label class="su-field"><span>Dopo un'interruzione di corrente della scheda</span><select data-f="power"><option value=""${c.power === 'off' ? '' : ' selected'}>Rimetti com'era</option><option value="off"${c.power === 'off' ? ' selected' : ''}>Resta spento</option></select></label>` : ''}
    <div class="su-ed-btns">${pos >= 0 ? '<button type="button" class="set-btn" data-ed="remove">Togli dal pannello</button>' : ''}<button type="button" class="set-btn" data-ed="reset">Valori predefiniti</button></div>`;
}
function setField(id, k, v) {
  const ch = (panel.channels[id] ??= {});
  ch[k] = v;
  markDirty('panel');
  // Si aggiorna solo la piastrella (l'editor resta com'è: il campo ha ancora il fuoco).
  $$(`.su-tile[data-id="${CSS.escape(id)}"]`).forEach((el) => { el.outerHTML = tileHtml(id, el.classList.contains('pal') ? 'pal' : ''); });
}
$('#su-editor').addEventListener('input', (e) => {
  const f = e.target.dataset.f;
  if (!f || !selected) return;
  if (f === 'amps') { const n = Number(e.target.value); if (Number.isFinite(n) && n >= 0) setField(selected, 'amps', n); return; }
  setField(selected, f, e.target.value);
});
$('#su-editor').addEventListener('change', (e) => {
  const f = e.target.dataset.f;
  if (f === 'role') setField(selected, 'role', e.target.value);
  if (f === 'power') {
    if (e.target.value === 'off') setField(selected, 'power', 'off');
    else { delete panel.channels[selected]?.power; markDirty('panel'); }
  }
});
$('#su-editor').addEventListener('click', (e) => {
  const ic = e.target.closest('[data-icon]');
  if (ic) { setField(selected, 'icon', ic.dataset.icon); $$('#su-editor [data-icon]').forEach((b) => b.classList.toggle('on', b === ic)); return; }
  const a = e.target.closest('[data-ed]')?.dataset.ed;
  if (a === 'close') { selected = null; renderIo(); }
  if (a === 'remove') { panel.slots[panel.slots.indexOf(selected)] = null; markDirty('panel'); renderIo(); }
  if (a === 'reset') { delete panel.channels[selected]; markDirty('panel'); renderIo(); }
});

// Tieni premuto e sposta. Un tocco breve apre l'editor; spostarsi prima del tempo è uno
// scorrimento normale della lista.
const HOLD_MS = 380, SLOP = 8;
let drag = null;
function cancelDrag() {
  if (!drag) return;
  clearTimeout(drag.timer);
  drag.ghost?.remove();
  drag.el.classList.remove('lifting', 'lifted');
  $$('.su-drop').forEach((el) => el.classList.remove('su-drop'));
  document.body.classList.remove('su-dragging');
  drag = null;
}
function dropTarget(x, y) {
  const el = document.elementFromPoint(x, y);
  return el?.closest('.su-slot') || el?.closest('#su-palette, .su-io-side') || null;
}
document.addEventListener('pointerdown', (e) => {
  const tile = e.target.closest('.su-tile');
  if (!tile || e.button > 0) return;
  cancelDrag();
  drag = { el: tile, id: tile.dataset.id, x: e.clientX, y: e.clientY, from: tile.closest('.su-slot')?.dataset.pos ?? null, lifted: false, pid: e.pointerId };
  tile.classList.add('lifting');
  drag.timer = setTimeout(() => {
    if (!drag) return;
    drag.lifted = true;
    tile.classList.remove('lifting'); tile.classList.add('lifted');
    document.body.classList.add('su-dragging');
    const r = tile.getBoundingClientRect();
    const g = tile.cloneNode(true);
    g.classList.add('su-ghost'); g.classList.remove('lifted', 'sel');
    g.style.width = `${r.width}px`; g.style.height = `${r.height}px`;
    drag.dx = drag.x - r.left; drag.dy = drag.y - r.top;
    g.style.transform = `translate(${r.left}px, ${r.top}px)`;
    document.body.appendChild(g);
    drag.ghost = g;
    navigator.vibrate?.(20);
  }, HOLD_MS);
});
document.addEventListener('pointermove', (e) => {
  if (!drag || e.pointerId !== drag.pid) return;
  if (!drag.lifted) {
    if (Math.hypot(e.clientX - drag.x, e.clientY - drag.y) > SLOP) cancelDrag();
    return;
  }
  e.preventDefault();
  drag.ghost.style.transform = `translate(${e.clientX - drag.dx}px, ${e.clientY - drag.dy}px) scale(1.04)`;
  const tgt = dropTarget(e.clientX, e.clientY);
  $$('.su-drop').forEach((el) => { if (el !== tgt) el.classList.remove('su-drop'); });
  tgt?.classList.add('su-drop');
}, { passive: false });
// Mentre si trascina, il dito non deve far scorrere la pagina.
document.addEventListener('touchmove', (e) => { if (drag?.lifted) e.preventDefault(); }, { passive: false });
document.addEventListener('pointerup', (e) => {
  if (!drag || e.pointerId !== drag.pid) return;
  const d = drag;
  if (!d.lifted) {
    cancelDrag();
    selected = selected === d.id ? null : d.id;
    renderIo();
    return;
  }
  const tgt = dropTarget(e.clientX, e.clientY);
  cancelDrag();
  const from = d.from === null ? null : +d.from;
  if (tgt?.classList.contains('su-slot')) {
    const to = +tgt.dataset.pos;
    if (to === from) return;
    const prev = panel.slots[to];
    panel.slots[to] = d.id;
    if (from !== null) panel.slots[from] = prev ?? null; // scambio fra due posti
    markDirty('panel');
  } else if (tgt && from !== null) {
    panel.slots[from] = null; // riportata fra le uscite disponibili
    markDirty('panel');
  }
  selected = null;
  renderIo();
});
document.addEventListener('pointercancel', cancelDrag);
document.addEventListener('contextmenu', (e) => { if (e.target.closest('.su-tile')) e.preventDefault(); });

// Pannello di guida / ingressi
$$('#su-io-seg button').forEach((b) => b.addEventListener('click', () => {
  $$('#su-io-seg button').forEach((x) => x.classList.toggle('on', x === b));
  $('#su-io-out').hidden = b.dataset.io !== 'out';
  $('#su-io-in').hidden = b.dataset.io !== 'in';
  $('#su-io-ctl').hidden = b.dataset.io !== 'ctl';
  // Il tasto Salva serve al pannello e agli ingressi, non ai comandi delle uscite.
  $('[data-save="panel"]').hidden = b.dataset.io === 'ctl';
  if (b.dataset.io === 'ctl') { renderCtl(); pollCtl(); }
}));
function renderInputs() {
  const groups = boardsOf(arch).filter((b) => b.ins > 0);
  $('#su-inlist').innerHTML = groups.map((b) => `<div class="su-in-group"><div class="su-pal-title">${esc(b.name)} <span>ingressi ${b.in}1…${b.in}${b.ins}</span></div>
    <div class="su-in-grid">${inputs(arch).filter((i) => i.board === b.id).map((i) => `<label class="su-in"><b>${i.id}</b><input data-in="${i.id}" type="text" maxlength="28" placeholder="non usato" value="${esc(inputNames[i.id]?.name ?? '')}"></label>`).join('')}</div></div>`).join('');
}
$('#su-inlist').addEventListener('input', (e) => {
  const id = e.target.dataset.in;
  if (!id) return;
  const v = e.target.value;
  if (v.trim()) inputNames[id] = { name: v }; else delete inputNames[id];
  markDirty('panel');
});
$('[data-save="panel"]').addEventListener('click', () => {
  const slots = panel.slots.slice(0, SLOTS);
  while (slots.length < SLOTS) slots.push(null);
  // Si salvano solo i campi cambiati rispetto ai predefiniti.
  const channels = {};
  for (const [id, ch] of Object.entries(panel.channels)) {
    const d = defaultMeta(id), out = {};
    for (const [k, v] of Object.entries(ch)) if (d[k] !== v) out[k] = v;
    if (Object.keys(out).length) channels[id] = out;
  }
  save('panel', { panel: { slots, channels }, inputs: inputNames });
});

// ---------- Uscite delle schede comandate dall'amministratore ----------
// Si comandano le schede collegate al core (8DI8DO e modbus16relays); la KC868-A16 no.
let ctlBits = {};              // sorgente → stringa "do" della scheda, null = non collegata
const ctlErr = new Map();      // uscita → messaggio
const ctlBoards = () => boardsOf(arch).filter((b) => b.source);
const ctlIds = () => outputs(arch).filter((o) => boardOfOutput(o.id, arch)?.source).map((o) => o.id);
const bitsOf = (id) => ctlBits[boardOfOutput(id, arch)?.source] ?? null;
function renderCtl() {
  const bs = ctlBoards();
  const allOk = bs.every((b) => bitsOf(`${b.out}1`) !== null);
  $('#su-ctl-state').textContent = preview ? 'anteprima'
    : bs.map((b) => `${b.name} ${bitsOf(`${b.out}1`) !== null ? 'collegata' : 'non collegata'}`).join(' · ');
  $('#su-ctl-state').className = `muted-s ${allOk ? 'su-good' : 'su-warn'}`;
  $('#su-ctl-grid').innerHTML = bs.map((b) => {
    const ids = ctlIds().filter((id) => id[0] === b.out);
    const tiles = ids.map((id) => {
      const c = meta(id), n = +id.slice(1), bits = bitsOf(id), ok = bits !== null;
      const on = ok && bits[n - 1] === '1';
      const inPanel = panel.slots.includes(id);
      const e = ctlErr.get(id);
      return `<button type="button" class="su-ctl${on ? ' on' : ''}${ok ? '' : ' off'}" data-ctl="${id}" aria-pressed="${on}">
      <span class="c-icon">${icon(c.icon)}</span>
      <span class="su-tl"><span class="c-name">${keep(displayName(c))}</span><span class="c-sub">${e ? `⚠ ${esc(e)}` : `${id} · ${on ? 'acceso' : 'spento'}${inPanel ? ' · nel pannello' : ''}`}</span></span>
      <span class="sw" aria-hidden="true"></span></button>`;
    }).join('');
    return `<div class="su-pal-title su-ctl-title">${esc(b.name)} <span>${b.out}1…${b.out}${b.outs}</span></div>${tiles}`;
  }).join('');
}
async function pollCtl() {
  if ($('#su-io-ctl').hidden || $('#su-main').hidden) return;
  if (preview) {
    for (const b of ctlBoards()) ctlBits[b.source] ??= '0'.repeat(b.outs);
    renderCtl(); return;
  }
  let j = null;
  try { j = await (await fetch('/api/v1/io', { cache: 'no-store', signal: AbortSignal.timeout(2500) })).json(); } catch { /* sotto */ }
  ctlBits = {};
  for (const b of ctlBoards()) ctlBits[b.source] = j?.[b.source]?.connected ? j[b.source].do : null;
  renderCtl();
}
setInterval(pollCtl, 1000);
$('#su-ctl-grid').addEventListener('click', async (e) => {
  const b = e.target.closest('[data-ctl]');
  if (!b) return;
  const id = b.dataset.ctl, on = b.getAttribute('aria-pressed') !== 'true';
  const src = boardOfOutput(id, arch)?.source;
  if (!src || ctlBits[src] == null) return;
  const name = displayName(meta(id));
  if (!on && !(await confirmBox(`Spegnere ${id} (${name})? Se alimenta router, switch o altre parti vitali, si spengono anche quelle.`, 'Spegni'))) return;
  ctlErr.delete(id);
  if (preview) {
    const n = +id.slice(1), bits = ctlBits[src];
    ctlBits[src] = bits.slice(0, n - 1) + (on ? '1' : '0') + bits.slice(n);
    return renderCtl();
  }
  let r;
  try { r = await api('POST', '/api/v1/io/out', { id, on }); } catch { r = null; }
  if (r?.status === 401) return denied();
  if (!r?.ok) ctlErr.set(id, r?.json?.error || 'il core non risponde');
  pollCtl(); setTimeout(pollCtl, 300);
});

// ---------- LoRa e giroscopio (codice condiviso con la plancia di prima) ----------
initSensitive({ base: () => (preview ? null : ''), auth, onDenied: denied });

// Giroscopio montato sì/no (si salva subito) e disegno dell'allineamento.
function renderMounted() {
  const on = cfg.sensors?.gyroMounted !== false;
  $$('#su-gyro-mounted button').forEach((b) => b.classList.toggle('on', (b.dataset.v === '1') === on));
  $('#su-gyro-body').hidden = !on;
  // Giroscopio via cavo (ESP32-S3-ETH): niente Heltec, quindi niente associazione.
  const eth = cfg.hardware?.gyro?.kind === 'ethernet';
  $('#gp-row').hidden = eth;
  $('#su-gyro-sub').textContent = (eth
    ? 'BNO08x su ESP32-S3-ETH, via cavo di rete. Con «No» qui si nasconde l\'allineamento'
    : 'BNO08x via ESP-NOW, ricevuto dalla Heltec. Con «No» qui si nascondono allineamento e associazione');
}
$$('#su-gyro-mounted button').forEach((b) => b.addEventListener('click', async () => {
  const sensors = { ...(cfg.sensors || {}), gyroMounted: b.dataset.v === '1' };
  await save('sensors', { sensors });
  renderMounted();
}));
function drawAlign() {
  // Con 90° (il valore di fabbrica) la X del sensore guarda a prua; 0° a dritta.
  const v = Number($('#imu-offset').value) || 0;
  $('#su-align-sensor').setAttribute('transform', `rotate(${90 - v} 100 120)`);
}
$('#imu-offset').addEventListener('input', drawAlign);
$('#imu-offset').addEventListener('imu-loaded', drawAlign);
$$('#su-quick button').forEach((b) => b.addEventListener('click', () => {
  $('#imu-offset').value = b.dataset.o;
  $('#imu-offset').dispatchEvent(new Event('input', { bubbles: true }));
}));
async function loadLoraState() {
  const set = (id, v) => { $(id).textContent = v; };
  if (preview) { set('#su-lora-conn', 'anteprima'); return; }
  try {
    const info = await (await fetch('/api/v1/info', { cache: 'no-store', signal: AbortSignal.timeout(5000) })).json();
    const m = (info.sources || []).find((s) => /^Heltec modem/.test(s.kind || ''));
    if (!m) { set('#su-lora-conn', 'non configurata nel core'); return; }
    set('#su-lora-conn', m.connected ? 'collegata' : 'non collegata');
    $('#su-lora-conn').className = m.connected ? 'good' : 'warn';
    set('#su-lora-fw', (m.device_info || '—').replace(/^READY\s*/, ''));
    set('#su-lora-pk', String(m.lora_packets ?? 0));
    set('#su-lora-age', m.last_age_ms == null ? 'mai' : `${Math.round(m.last_age_ms / 1000)} s fa`);
  } catch { set('#su-lora-conn', 'core non raggiungibile'); }
}

// ---------- Account ----------
$('#su-acc-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const email = $('#su-acc-email').value.trim(), old = $('#su-acc-old').value, neu = $('#su-acc-new').value;
  if (!old) return msg('account', 'Scrivi la password attuale', 'bad');
  if (neu && neu.length < 6) return msg('account', 'La nuova password deve avere almeno 6 caratteri', 'bad');
  msg('account', 'salvo…');
  let r;
  try { r = await api('POST', '/api/v1/setup/account', { email, password: neu || old, oldPassword: old }); } catch { r = null; }
  if (r?.status === 401) return denied();
  if (!r?.ok) return msg('account', r?.json?.error || 'NON SALVATO: il core non ha risposto', 'bad');
  setToken(r.json.token);
  cfg.email = email; $('#su-user').innerHTML = keep(email);
  $('#su-acc-old').value = ''; $('#su-acc-new').value = '';
  msg('account', '✓ salvato', 'good');
});

// Uscire dal Setup con modifiche non salvate: si chiede prima.
document.querySelectorAll('.dock a, .su-back').forEach((a) => a.addEventListener('click', async (e) => {
  if (!Object.values(dirty).some(Boolean) || $('#su-main').hidden) return;
  e.preventDefault();
  if (await confirmBox('Ci sono modifiche non salvate: uscire lo stesso?', 'Esci senza salvare')) location.href = a.href;
}));

load();
