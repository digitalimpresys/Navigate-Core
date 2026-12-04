// Impostazioni delicate spostate nel Setup protetto: nodo LoRa (nome, condivisione della
// posizione), montaggio del giroscopio e associazione del giroscopio alla Heltec.
// Il codice è quello che prima stava in Impostazioni (main.js); le modifiche al giroscopio
// mandano il gettone della sessione del Setup.

import { confirmBox } from './dialogs.js';

const $ = (s) => document.querySelector(s);
let base = () => null;
let auth = () => ({});
let onDenied = () => {};

export function initSensitive(opts) {
  base = opts.base; auth = opts.auth; onDenied = opts.onDenied ?? onDenied;
}
export function refreshSensitive() { loadNodeSettings(); }

// `form`: aggiorna anche i campi di Impostazioni (no nel giro periodico: si starebbe scrivendo).
let mount = null;
async function loadImu(form = true) {
  if (base() === null) return;
  try {
    mount = await (await fetch(`${base()}/api/v1/imu`, { cache: 'no-store' })).json();
    if (!form) return;
    const m = mount;
    if (document.activeElement !== $('#imu-offset')) $('#imu-offset').value = Math.round(m.headingOffsetDeg > 180 ? m.headingOffsetDeg - 360 : m.headingOffsetDeg);
    $('#imu-pitch').checked = !!m.invertPitch; $('#imu-roll').checked = !!m.invertRoll; $('#imu-ok').checked = !!m.verified;
    $('#imu-offset').dispatchEvent(new Event('imu-loaded', { bubbles: true }));
    $('#imu-state').textContent = m.verified ? 'verificato' : 'da verificare: X del sensore verso prua, Y a sinistra (+90°, beccheggio invertito)';
  } catch { /* core non raggiungibile */ }
}
// Cambiare offset o segni toglie la conferma: va rifatta la prova con i valori nuovi.
['#imu-offset', '#imu-pitch', '#imu-roll'].forEach((s) => $(s).addEventListener('input', () => { $('#imu-ok').checked = false; }));
// Montaggio cambiato da un altro schermo: le scritte "da verificare" si aggiornano.
setInterval(() => loadImu(false), 60000);
$('#imu-save').addEventListener('click', async () => {
  if (base() === null) return;
  const raw = $('#imu-offset').value.trim();
  const off = Number(raw);
  if (raw === '' || !Number.isFinite(off)) { $('#imu-state').textContent = 'Correzione prua non valida: scrivi i gradi (es. 90). Non salvato.'; return; }
  const body = { headingOffsetDeg: off, invertPitch: $('#imu-pitch').checked, invertRoll: $('#imu-roll').checked, verified: $('#imu-ok').checked };
  let ok = false;
  try {
    const r = await fetch(`${base()}/api/v1/imu`, { method: 'POST', headers: { 'Content-Type': 'application/json', ...auth() }, body: JSON.stringify(body), signal: AbortSignal.timeout(5000) });
    ok = r.ok;
    if (r.status === 401) { onDenied(); return; }
  } catch { /* sotto */ }
  if (!ok) { $('#imu-state').textContent = 'NON SALVATO: il core non ha risposto o serve rifare l\'accesso, riprova'; return; }
  loadImu();
});

// ---------- Associazione del giroscopio alla Heltec ----------
let gp = null;
// Errore del comando appena dato (rifiuto, nessuna risposta): resta finché non si fa altro.
let gpErr = '';
// Numero dell'operazione partita da questo schermo: il messaggio del core vale solo se è di quella o dopo.
let gpOp = 0;
async function loadPair(refresh = false) {
  if (base() === null) return;
  try {
    const r = refresh
      ? await fetch(`${base()}/api/v1/imu/pair`, { method: 'POST', headers: { 'Content-Type': 'application/json', ...auth() }, body: '{"action":"status"}', signal: AbortSignal.timeout(5000) })
      : await fetch(`${base()}/api/v1/imu/pair`, { cache: 'no-store', signal: AbortSignal.timeout(5000) });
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
    const r = await fetch(`${base()}/api/v1/imu/pair`, { method: 'POST', headers: { 'Content-Type': 'application/json', ...auth() }, body: JSON.stringify(body), signal: AbortSignal.timeout(5000) });
    const j = await r.json().catch(() => ({}));
    if (!r.ok) { gpErr = j.error ?? 'il core ha rifiutato'; if (r.status === 401) onDenied(); }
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
setInterval(() => loadImu(false), 60000);

async function loadNodeSettings() {
  loadPair(true);
  loadImu();
  if (base() === null) return;
  try {
    const c = await (await fetch(`${base()}/api/config`, { cache: 'no-store' })).json();
    if (document.activeElement !== $('#set-node-name')) $('#set-node-name').value = c.name ?? '';
    document.querySelectorAll('#set-share button').forEach((b) => b.classList.toggle('on', (b.dataset.v === '1') === (c.share !== false)));
  } catch { /* core non raggiungibile */ }
}
async function saveNodeSetting(params) {
  if (base() === null) return;
  try {
    const r = await fetch(`${base()}/api/config`, { method: 'POST', headers: auth(), body: new URLSearchParams(params) });
    if (r.status === 401) { onDenied(); return; }
  } catch { /* ignorato */ }
  loadNodeSettings();
}
document.querySelectorAll('#set-share button').forEach((b) => b.addEventListener('click', () => saveNodeSetting({ share: b.dataset.v })));
$('#set-node-name').addEventListener('change', (e) => { if (e.target.value.trim()) saveNodeSetting({ name: e.target.value.trim() }); });
