// Setup → Sistema → Aggiornamenti (fase 7). Il core passa la richiesta a navigate-aggiorna
// (POST /api/v1/system/update); lo stato arriva da GET /api/v1/system/update. Durante
// l'installazione il core si riavvia: la pagina continua a chiedere finché non risponde.
// Copia di scorta: GET/POST /api/v1/system/backup (dischi USB, copia-su-sd.sh come root).

import { LOCALE } from './i18n.js';
const $ = (s) => document.querySelector(s);
const esc = (x) => String(x ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);

const FASI = {
  fatto: ['good', '✓'], aggiornato: ['good', '✓'], disponibile: ['warn', '●'],
  scarico: ['', '…'], prova: ['', '…'], errore: ['bad', '✕'],
};

export function initSystem(io) {
  const root = $('#su-system');

  // Modalità dimostrazione: GET/PUT /api/v1/demo (serve l'accesso del Setup).
  let demo = null;
  let scale = 1;
  let gyro = false;
  let gpsOff = false;
  let cams = { bow: true, stern: false };
  async function refreshDemo() {
    let r = null;
    try { r = await io.api('GET', '/api/v1/demo'); } catch { r = null; }
    demo = r?.ok ? !!r.json?.on : null;
    if (r?.ok && Number.isFinite(r.json?.timeScale)) scale = r.json.timeScale;
    if (r?.ok) gyro = !!r.json?.gyro;
    if (r?.ok) gpsOff = !!r.json?.gpsOff;
    if (r?.ok && r.json?.cams) cams = { bow: !!r.json.cams.bow, stern: !!r.json.cams.stern };
    renderDemo();
  }
  function renderDemo(err) {
    const el = root.querySelector('#sy-demo');
    if (demo === null) { el.innerHTML = '<p class="muted">Il core non risponde…</p>'; return; }
    el.innerHTML = `<div class="sp-btns"><span class="su-state ${demo ? 'warn' : 'good'}">${demo ? '● Accesa: gli schermi mostrano dati simulati' : '✓ Spenta: solo dati veri'}</span>
      <button class="set-btn" id="sy-demo-btn">${demo ? 'Spegni la dimostrazione' : 'Accendi la dimostrazione'}</button>
      <label>Velocità <select class="set-select" id="sy-demo-scale" style="min-height:44px;font-size:16px;padding:0 10px;border-radius:10px">${[1, 5, 10, 30].map((v) => `<option value="${v}" ${v === scale ? 'selected' : ''}>${v === 1 ? 'tempo reale' : `${v}× più veloce`}</option>`).join('')}</select></label></div>
      <label class="su-check"><input type="checkbox" id="sy-demo-gyro" ${gyro ? 'checked' : ''}> <span>Guida col giroscopio: la barca va dove punta il giroscopio vero (giralo a mano per seguire la rotta e provare gli allarmi di arrivo e fuori rotta)</span></label>
      <label class="su-check"><input type="checkbox" id="sy-demo-gpsoff" ${gpsOff ? 'checked' : ''}> <span>Simula perdita GPS: il simulatore smette di mandare la posizione (prua, log e vento restano) e la barca prosegue con la navigazione stimata, arancione con il cerchio d'incertezza. Togli la spunta per far tornare il GPS e vedere di quanto sbagliava la stima.</span></label>
      <div class="sp-btns"><span>Telecamere demo:</span>
        <label class="su-check"><input type="checkbox" data-demo-cam="bow" ${cams.bow ? 'checked' : ''}> <span>Prua (gira 180°, prua al centro)</span></label>
        <label class="su-check"><input type="checkbox" data-demo-cam="stern" ${cams.stern ? 'checked' : ''}> <span>Poppa (gira 180°, poppa al centro)</span></label></div>
      <p class="muted-s">La barca fa il giro del Golfo di Trieste (Trieste, Miramare, Sistiana, Grado, Pirano, Isola, Capodistria) con la bora, tra motonavi, mercantili, pescherecci e barche amiche; nella traversata da Grado a Pirano un motoscafo arriva in rotta di collisione. Il giro è una rotta della carta, "Giro demo Trieste", che diventa la rotta attiva: i suoi waypoint si possono spostare dalla pagina Rotte e la barca segue la rotta attiva (anche un'altra, o una destinazione scelta sulla carta). Spenta la dimostrazione torna la rotta di prima. Il giro completo dura circa 6 ore e mezza a tempo reale, 13 minuti a 30×. Durante la dimostrazione GPS, giroscopio, NMEA 2000, AIS e barche LoRa veri non vanno sugli schermi (il giroscopio sì, con la guida col giroscopio); restano attivi la scheda ingressi e uscite e le batterie Bluetooth.</p>
      ${err ? `<p class="bad">${esc(err)}</p>` : ''}`;
    el.querySelector('#sy-demo-scale').addEventListener('change', async (e) => {
      const v = +e.target.value;
      let r = null;
      try { r = await io.api('PUT', '/api/v1/demo', { timeScale: v }); } catch { r = null; }
      if (!r?.ok) { renderDemo(r?.status === 401 ? 'Serve di nuovo l\'accesso al Setup' : 'Velocità non salvata, riprova'); return; }
      scale = v;
    });
    el.querySelector('#sy-demo-gyro').addEventListener('change', async (e) => {
      const v = e.target.checked;
      let r = null;
      try { r = await io.api('PUT', '/api/v1/demo', { gyro: v }); } catch { r = null; }
      if (!r?.ok) { renderDemo(r?.status === 401 ? 'Serve di nuovo l\'accesso al Setup' : 'Scelta non salvata, riprova'); return; }
      gyro = v;
    });
    el.querySelector('#sy-demo-gpsoff').addEventListener('change', async (e) => {
      const v = e.target.checked;
      let r = null;
      try { r = await io.api('PUT', '/api/v1/demo', { gpsOff: v }); } catch { r = null; }
      if (!r?.ok) { renderDemo(r?.status === 401 ? 'Serve di nuovo l\'accesso al Setup' : 'Scelta non salvata, riprova'); return; }
      gpsOff = v;
    });
    el.querySelectorAll('[data-demo-cam]').forEach((cb) => cb.addEventListener('change', async (e) => {
      const k = e.target.dataset.demoCam, v = e.target.checked;
      let r = null;
      try { r = await io.api('PUT', '/api/v1/demo', { cams: { [k]: v } }); } catch { r = null; }
      if (!r?.ok) { renderDemo(r?.status === 401 ? 'Serve di nuovo l\'accesso al Setup' : 'Scelta non salvata, riprova'); return; }
      cams[k] = v;
    }));
    el.querySelector('#sy-demo-btn').addEventListener('click', async () => {
      let r = null;
      try { r = await io.api('PUT', '/api/v1/demo', { on: !demo }); } catch { r = null; }
      if (!r?.ok) { renderDemo(r?.status === 401 ? 'Serve di nuovo l\'accesso al Setup' : (r?.json?.error || 'Il core non ha risposto, riprova')); return; }
      demo = !!r.json?.on;
      renderDemo();
    });
  }
  refreshDemo();
  let st = null;
  let timer = null;

  let bk = null;
  let bkTimer = null;

  async function refreshBackup() {
    let r = null;
    try { r = await io.api('GET', '/api/v1/system/backup'); } catch { r = null; }
    bk = r?.ok ? r.json : null;
    renderBackup();
    clearTimeout(bkTimer);
    // mentre copia si ricontrolla; senza dischi si guarda ogni tanto se ne arriva uno
    const busy = bk && (bk.pending || bk.state?.fase === 'lavoro');
    if (root.offsetParent !== null || busy) bkTimer = setTimeout(refreshBackup, busy ? 3000 : 6000);
  }

  const gb = (b) => `${Math.round(b / 1e9)} GB`;

  function renderBackup() {
    const el = root.querySelector('#sy-backup');
    if (!bk) { el.innerHTML = '<p class="muted">Il core non risponde…</p>'; return; }
    if (!bk.available) {
      el.innerHTML = '<p class="muted">La copia di scorta non è installata su questo sistema: sul Raspberry lancia <code>./deploy/raspberry-pi/install.sh</code> una volta.</p>';
      return;
    }
    const s = bk.state || {};
    const busy = bk.pending || s.fase === 'lavoro';
    const cls = { fatto: 'good', errore: 'bad' }[s.fase] || '';
    const mark = { fatto: '✓', errore: '✕', lavoro: '…' }[s.fase] || '';
    const when = s.quando ? new Date(s.quando).toLocaleString(LOCALE, { day: '2-digit', month: '2-digit', hour: '2-digit', minute: '2-digit' }) : '';
    const disks = (bk.disks || []).map((d) => `
      <div class="sy-disk"><span><b>${esc(d.model || 'Disco USB')}</b> · ${gb(d.bytes)} <span class="muted">(${esc(d.name)})</span></span>
        ${d.big_enough
          ? `<button class="set-btn primary" data-copy="${esc(d.name)}" data-label="${esc(`${d.model || 'Disco USB'} ${gb(d.bytes)}`)}" ${busy ? 'disabled' : ''}>Copia qui</button>`
          : '<span class="su-msg bad">troppo piccolo (servono 16 GB)</span>'}
      </div>`).join('');
    el.innerHTML = `
      <div class="sy-row"><span>Il sistema gira da</span><b>${bk.from_sd ? 'SD' : esc(bk.system_disk || '—')}</b></div>
      <div class="sy-row"><span>Ultima copia</span><span class="su-msg ${cls}">${s.messaggio ? `${mark} ${esc(s.messaggio)}${when ? ` · ${when}` : ''}` : '—'}</span></div>
      ${disks || '<p class="muted">Nessun disco USB: metti la SD di scorta in un lettore USB e collegalo al Raspberry.</p>'}
      ${busy ? '<p class="muted">Copia in corso: puoi continuare a usare Navigate. Non staccare il lettore finché non compare "pronta".</p>' : ''}`;
  }

  async function refresh() {
    refreshBackup();
    let r = null;
    try { r = await io.api('GET', '/api/v1/system/update'); } catch { r = null; }
    st = r?.ok ? r.json : null;
    render();
    const busy = st && (st.pending || ['scarico', 'prova'].includes(st.state?.fase));
    clearTimeout(timer);
    // mentre lavora (o mentre il core riparte) si ricontrolla spesso
    if (busy || !st) timer = setTimeout(refresh, 2000);
  }

  function render() {
    const el = root.querySelector('#sy-update');
    if (!st) { el.innerHTML = '<p class="muted">Il core non risponde (forse si sta riavviando con la versione nuova)…</p>'; return; }
    if (!st.available && st.docker) {
      el.innerHTML = '<p class="muted">Questa copia gira in Docker: si aggiorna dal computer o server che la ospita, non da qui. Versione attuale: <b>' + esc(st.version || '?') + '</b>. Comandi (le impostazioni restano nel volume dei dati):</p>'
        + '<pre class="sy-cmd">docker pull ghcr.io/digitalimpresys/navigate-core-demo:latest\ndocker rm -f navigate\ndocker run -d --name navigate -p 8080:8080 -v navigate-dati:/var/lib/navigate --restart unless-stopped ghcr.io/digitalimpresys/navigate-core-demo</pre>';
      return;
    }
    if (!st.available) {
      el.innerHTML = '<p class="muted">Gli aggiornamenti non sono installati su questo sistema: sul Raspberry lancia <code>./deploy/raspberry-pi/install.sh</code> una volta.</p>';
      return;
    }
    if (st.packages === false) {
      el.innerHTML = '<p class="muted">Gli aggiornamenti dal Setup scaricano i pacchetti pronti per Raspberry (arm64): su questo computer non funzionano. Versione attuale: <b>' + esc(st.version || '?') + '</b>. Per aggiornare, riscarica il pacchetto dalla pagina demo e rilancia install.sh (le impostazioni restano):</p>'
        + '<pre class="sy-cmd">cd ~ && rm -rf navigate-core-pi\ncurl -fLO https://digitalimpresys.github.io/navigate-core-demo/scarica/navigate-core-pi.tar.gz\ntar xzf navigate-core-pi.tar.gz && cd navigate-core-pi\n./deploy/raspberry-pi/install.sh</pre>';
      return;
    }
    const s = st.state || {};
    const [cls, mark] = FASI[s.fase] || ['', ''];
    const when = s.quando ? new Date(s.quando).toLocaleString(LOCALE, { day: '2-digit', month: '2-digit', hour: '2-digit', minute: '2-digit' }) : '';
    const busy = st.pending || ['scarico', 'prova'].includes(s.fase);
    el.innerHTML = `
      <div class="sy-row"><span>Versione in uso</span><b>${esc(st.version || '—')}</b></div>
      <div class="sy-row"><span>Canale degli aggiornamenti</span><b>${esc(st.channel || 'main')}</b></div>
      <div class="sy-row"><span>Versione precedente</span><b>${esc(st.previous || '—')}</b></div>
      <div class="sy-row"><span>Ultima operazione</span><span class="su-msg ${cls}">${s.messaggio ? `${mark} ${esc(s.messaggio)}${when ? ` · ${when}` : ''}` : '—'}</span></div>
      <div class="sy-btns">
        <button class="set-btn" data-act="check" ${busy ? 'disabled' : ''}>Controlla</button>
        <button class="set-btn primary" data-act="install" ${busy ? 'disabled' : ''}>Installa l'ultima versione</button>
        <button class="set-btn" data-act="back" ${busy || !st.previous ? 'disabled' : ''}>Torna alla precedente</button>
      </div>
      ${busy ? '<p class="muted">Sto lavorando: durante l\'installazione lo schermo si ricarica da solo.</p>' : ''}`;
  }

  root.addEventListener('click', async (e) => {
    const c = e.target.closest('[data-copy]');
    if (c) {
      if (!(await io.confirm(`Copiare il Raspberry su ${c.dataset.label}? TUTTO quello che c'è su quel disco verrà cancellato. La scheda da cui gira adesso non si tocca.`))) return;
      let r = null;
      try { r = await io.api('POST', '/api/v1/system/backup', { disk: c.dataset.copy }); } catch { r = null; }
      if (!r?.ok) { io.msg(r?.json?.error || 'Richiesta non inviata', 'bad'); return; }
      io.msg('');
      setTimeout(refreshBackup, 800);
      return;
    }
    const b = e.target.closest('[data-act]');
    if (!b) return;
    const action = b.dataset.act;
    if (action !== 'check' && !(await io.confirm(action === 'install'
      ? 'Installare l\'ultima versione? Il core si riavvia (qualche secondo senza dati); se la versione nuova non parte, torna da sola a quella di adesso.'
      : 'Tornare alla versione precedente? Il core si riavvia.'))) return;
    let r = null;
    try { r = await io.api('POST', '/api/v1/system/update', { action }); } catch { r = null; }
    if (!r?.ok) { io.msg(r?.json?.error || 'Richiesta non inviata', 'bad'); return; }
    io.msg('');
    setTimeout(refresh, 800);
  });

  return { refresh, render };
}
