// Sicurezza su ogni pagina (plancia, pagina iniziale, pannello): pulsante MOB sempre visibile e
// barra degli allarmi con suono. Ha un suo collegamento al core, separato dal resto della pagina,
// così funziona ovunque. Gli allarmi li decide il core (alarm.mob, alarm.anchor, lora.alarm,
// alarm.depth, alarm.battery, alarm.gps, alarm.arrival, alarm.xte, alarm.wind, alarm.engine, alarm.inputs).
// Un allarme con `test: true` viene da "Prova" in Setup → Allarmi: si scrive PROVA nel titolo.
//
// - Se il core non risponde più, l'ultimo stato resta sullo schermo con "CORE SCOLLEGATO" e un
//   suono: un allarme non sparisce solo perché manca il collegamento.
// - "Silenzia" toglie il suono per due minuti su questo schermo; l'allarme resta.
// - Se il browser blocca il suono (nessun tocco dopo l'avvio) lo si dice.

import { LOCALE, lang, keep as keepText } from './i18n.js';
import { choose, confirmBox, notice } from './dialogs.js';
import { makeDraggable } from './drag.js';
import { startDemoCam } from './democam.js';

/** Tacita (o riattiva) l'allarme collisione di una barca LoRa fino al riavvio del core. */
export function loraQuiet(base, id, on) {
  if (base == null) { const c = coreUrls(); if (!c) return Promise.resolve(); base = c.http; }
  const body = new URLSearchParams({ id: (id >>> 0).toString(16).toUpperCase().padStart(8, '0'), on: on ? '1' : '0' });
  return fetch(`${base}/api/quiet`, { method: 'POST', body, signal: AbortSignal.timeout(5000) }).catch(() => {});
}

const D2R = Math.PI / 180;
const SILENCE_MS = 120000;
const STANDBY_MS = 10 * 60000;
const FOREVER = 8.64e15;           // "tacitato finché dura" (numero, così si salva nel browser)
const UI_KEY = 'nc.alarmUi';
const STALE_MS = 5000;       // senza notizie dal core per più di così: scollegato
const esc = (t) => String(t).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);
const PATHS = ['alarm.*', 'lora.alarm', 'ais.targets', 'nav.position', 'nav.fix', 'nav.dr', 'anchor.state', 'sim.route'];

// ---------- Suono (Web Audio: niente file) ----------
let ac = null;
function audio() {
  if (!ac) { try { ac = new (window.AudioContext || window.webkitAudioContext)(); } catch { return null; } }
  if (ac.state === 'suspended') ac.resume().catch(() => {});
  return ac;
}
addEventListener('pointerdown', () => audio(), { capture: true });
const audioBlocked = () => !ac || ac.state !== 'running';

function tones(seq) {
  const a = audio();
  if (!a) return;
  let t = a.currentTime + 0.02;
  for (const [f, d] of seq) {
    if (f) {
      const o = a.createOscillator(), g = a.createGain();
      o.type = 'square'; o.frequency.value = f;
      g.gain.setValueAtTime(0.0001, t);
      g.gain.exponentialRampToValueAtTime(0.25, t + 0.01);
      g.gain.setValueAtTime(0.25, t + d - 0.02);
      g.gain.exponentialRampToValueAtTime(0.0001, t + d);
      o.connect(g).connect(a.destination);
      o.start(t); o.stop(t + d + 0.02);
    }
    t += d;
  }
}
const SOUNDS = {
  mob: { every: 2500, seq: [[1300, 0.18], [850, 0.18], [1300, 0.18], [850, 0.18], [1300, 0.18], [850, 0.18]] },
  anchor: { every: 3000, seq: [[1000, 0.3], [0, 0.15], [1000, 0.3], [0, 0.15], [1000, 0.3]] },
  collision: { every: 4000, seq: [[1600, 0.12], [0, 0.08], [1600, 0.12], [0, 0.08], [1600, 0.12]] },
  depth: { every: 3000, seq: [[1200, 0.15], [0, 0.1], [1200, 0.15], [0, 0.1], [1200, 0.15], [0, 0.1], [1200, 0.15]] },
  battery: { every: 20000, seq: [[700, 0.4], [0, 0.2], [700, 0.4]] },
  gps: { every: 10000, seq: [[900, 0.25], [0, 0.15], [600, 0.4]] },
  arrival: { every: 1e9, seq: [[660, 0.15], [880, 0.15], [1100, 0.3]] },
  xte: { every: 10000, seq: [[700, 0.2], [500, 0.2], [700, 0.2]] },
  wind: { every: 8000, seq: [[800, 0.2], [1000, 0.2], [800, 0.2], [1000, 0.2]] },
  engine: { every: 4000, seq: [[1400, 0.3], [0, 0.1], [1400, 0.3], [0, 0.1], [1400, 0.3]] },
  inputs: { every: 3000, seq: [[1100, 0.25], [0, 0.1], [900, 0.25], [0, 0.1], [1100, 0.25]] },
  inputsWarn: { every: 1e9, seq: [[900, 0.2], [0, 0.1], [900, 0.2]] },
  offline: { every: 6000, seq: [[600, 0.4], [0, 0.2], [450, 0.6]] },
};

function distBrg(a, b) {
  const p1 = a.lat * D2R, p2 = b.lat * D2R, dl = (b.lon - a.lon) * D2R;
  const h = Math.sin((p2 - p1) / 2) ** 2 + Math.cos(p1) * Math.cos(p2) * Math.sin(dl / 2) ** 2;
  const m = 2 * 6371000 * Math.asin(Math.sqrt(h));
  const brg = (Math.atan2(Math.sin(dl) * Math.cos(p2), Math.cos(p1) * Math.sin(p2) - Math.sin(p1) * Math.cos(p2) * Math.cos(dl)) / D2R + 360) % 360;
  return { m, brg };
}
const fmtDist = (m) => (m < 1000 ? `${Math.round(m)} m` : `${(m / 1852).toFixed(2).replace('.', lang === 'en' ? '.' : ',')} NM`);
const L = (it, en) => (lang === 'en' ? en : it);
const num1 = (v, d = 1) => Number(v).toLocaleString(LOCALE, { minimumFractionDigits: d, maximumFractionDigits: d });
const fmtAge = (ms) => (ms < 60000 ? `${Math.round(ms / 1000)} s` : `${Math.round(ms / 60000)} min`);
const hms = (t) => new Date(t).toLocaleTimeString(LOCALE);

/** Dove sta il core: stessa origine della pagina, oppure ?ws=..., oppure nessuno (file aperto da disco). */
function coreUrls() {
  const p = new URLSearchParams(location.search);
  if (p.get('mock') === '1') return null;
  const ws = p.get('ws');
  if (ws) return { ws, http: ws.replace(/^ws/, 'http').replace(/\/api\/v1\/stream.*$/, '') };
  if (!location.protocol.startsWith('http')) return null;
  return { ws: `${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/api/v1/stream`, http: '' };
}

/**
 * opts.showMob(mob): cosa fare con "Mostra" (la plancia centra la carta sul punto MOB);
 * se manca, si apre la plancia.
 */
export function initSafety(opts = {}) {
  const core = coreUrls();
  const header = document.querySelector('.statusbar');
  if (!header) return;

  // Pulsante MOB e barra allarmi, se la pagina non li ha già.
  let btn = document.getElementById('mob-btn');
  if (!btn) {
    btn = document.createElement('button');
    btn.id = 'mob-btn'; btn.className = 'mob-btn'; btn.textContent = 'MOB';
    btn.setAttribute('aria-label', 'Uomo a mare: salva la posizione');
    header.querySelector('.sb-right')?.prepend(btn);
  }
  // Campanella degli allarmi accanto a MOB: apre la pagina Allarmi.
  let bell = document.getElementById('alarm-bell');
  if (!bell) {
    bell = document.createElement('button');
    bell.id = 'alarm-bell'; bell.className = 'alarm-bell'; bell.type = 'button';
    bell.innerHTML = '<svg viewBox="0 0 24 24" class="ic"><path d="M6 16V11a6 6 0 0 1 12 0v5l2 2H4z"/><path d="M10 20.5a2 2 0 0 0 4 0"/></svg><b class="ab-n"></b>';
    btn.after(bell);
  }
  const panel = document.createElement('div');
  panel.className = 'alarm-panel'; panel.hidden = true;
  panel.setAttribute('role', 'dialog');
  panel.innerHTML = `<div class="ap-sheet">
      <div class="ap-head"><b>Allarmi</b><span class="muted-s">ogni allarme è già scritto nel giornale di bordo quando parte e quando finisce</span>
        <button class="set-btn" data-alarm="mute-all">Tacita tutti</button><button class="set-btn primary" data-alarm="close">Chiudi</button></div>
      <div class="ap-list"></div>
      <p class="ap-empty muted">Nessun allarme in corso.</p>
      <p class="muted-s ap-note">Tacita: niente suono finché l'allarme dura. Standby: niente suono per 10 minuti, poi torna nella barra e suona. Elimina: lo toglie anche da qui per 2 minuti; se la causa c'è ancora torna nella barra e suona. L'uomo a mare ha i suoi pulsanti. Valgono solo su questo schermo.</p>
    </div>`;
  document.body.appendChild(panel);
  const openPanel = (on) => { panel.hidden = !on; render(); };
  bell.addEventListener('click', () => openPanel(panel.hidden));
  panel.addEventListener('click', (e) => { if (e.target === panel) openPanel(false); });
  let bar = document.getElementById('alarm-bar');
  if (!bar) {
    bar = document.createElement('div');
    bar.id = 'alarm-bar'; bar.className = 'alarm-bar'; bar.hidden = true;
    header.after(bar);
  }

  // ---------- Stato dal core ----------
  // Il collegamento WebSocket già aperto: MOB passa anche da qui, così parte anche quando tutte le
  // connessioni HTTP del browser sono occupate (carta, waypoint, disco del core lento).
  let sock = null;
  const wsWaiters = new Map();
  // Età con due orologi: quello monotono della pagina (un cambio dell'ora non lo falsa) e l'ora
  // di sistema (va avanti anche se la pagina è stata sospesa). Vale la più grande; se l'ora di
  // sistema è tornata indietro (Raspberry senza batteria dell'orologio che si rimette all'ora
  // giusta) vale solo quello monotono, così un salto dell'ora non dà "CORE SCOLLEGATO".
  const mono = () => performance.now();
  const vals = {}, at = {}, atWall = {};
  let lastMsg = -FOREVER, lastMsgWall = 0, connected = false, everConnected = false;
  const ageOf = (m, w) => { const dm = mono() - m, dw = Date.now() - w; return dw < -1000 ? dm : Math.max(dm, dw); };
  const ageMs = (k) => (k in at ? ageOf(at[k], atWall[k]) : FOREVER);
  function apply(msg) {
    if (msg.type === 'snapshot') { for (const k of Object.keys(vals)) delete vals[k]; ready = true; }
    const now = mono(), wall = Date.now();
    for (const [k, v] of Object.entries(msg.values || {})) { vals[k] = v; at[k] = now; atWall[k] = wall; }
    lastMsg = now; lastMsgWall = wall;
    render();
    try { camPop(); } catch (e) { console.error(e); }
    try { drBack(); } catch (e) { console.error(e); }
  }
  // GPS tornato dopo la navigazione stimata: quanto era lontana la stima (una volta per schermo).
  let drToast = null;
  function drBack() {
    const b = vals['nav.dr']?.back;
    if (!b || !Number.isFinite(b.at) || !Number.isFinite(b.offM)) return;
    let seenAt = 0;
    try { seenAt = +localStorage.getItem('nc.drBackSeen') || 0; } catch { /* ignorato */ }
    if (b.at <= seenAt) return;
    try { localStorage.setItem('nc.drBackSeen', String(b.at)); } catch { /* ignorato */ }
    drToast?.remove();
    const m = (v) => (v >= 1000 ? `${num1(v / 1852, 2)} NM` : `${Math.round(v)} m`);
    const el = document.createElement('div');
    el.className = 'glass lora-toast';
    el.setAttribute('role', 'status');
    el.innerHTML = `<div class="lt-ic" aria-hidden="true"><svg viewBox="0 0 24 24" class="ic"><circle cx="12" cy="12" r="3"/><path d="M12 2v4M12 18v4M2 12h4M18 12h4"/></svg></div>
      <div class="lt-txt"><b class="lt-who">${L('GPS tornato', 'GPS back')}</b><span class="lt-msg">${L(`Dopo ${fmtAge(b.secs * 1000)} di navigazione stimata la stima era a <b>${m(b.offM)}</b> dalla posizione vera (cerchio d'incertezza ${m(b.errM)}).`, `After ${fmtAge(b.secs * 1000)} of dead reckoning the estimate was <b>${m(b.offM)}</b> from the true position (uncertainty circle ${m(b.errM)}).`)}</span></div>
      <button class="pil-open lt-x" type="button" aria-label="${L('Chiudi', 'Close')}"><svg viewBox="0 0 24 24" class="ic"><path d="M6 6l12 12M18 6L6 18"/></svg></button>`;
    document.body.appendChild(el);
    drToast = el;
    const close = () => { el.remove(); if (drToast === el) drToast = null; };
    el.querySelector('.lt-x').addEventListener('click', close);
    setTimeout(close, 60000);
  }
  // Posizione della barca solo se aggiornata (e con il core collegato).
  const boatPos = () => {
    const p = vals['nav.position'];
    return p && Number.isFinite(p.lat) && ageMs('nav.position') <= STALE_MS && !offline() ? p : null;
  };
  if (core) {
    let retry = 1000;
    const open = () => {
      const ws = new WebSocket(core.ws);
      ws.onopen = () => { retry = 1000; connected = true; everConnected = true; sock = ws; ws.send(JSON.stringify({ type: 'subscribe', paths: PATHS })); };
      ws.onmessage = (ev) => {
        let m;
        try { m = JSON.parse(ev.data); } catch { return; }
        if (m.type === 'mobResult') { wsWaiters.get(m.body?.id)?.(m.body); return; }
        try { apply(m); } catch { /* ignorato */ }
      };
      ws.onclose = () => { connected = false; if (sock === ws) sock = null; setTimeout(open, retry); retry = Math.min(retry * 2, 10000); render(); };
    };
    open();
  }
  const started = mono();
  const offline = () => core && (!connected || ageOf(lastMsg, lastMsgWall) > STALE_MS) && (everConnected || mono() - started > 8000);

  // ---------- Allarmi ----------
  const silenced = {}, lastSound = {}, seen = {};
  const arrivalSeen = new Set();   // avvisi di arrivo chiusi su questo schermo
  // Elimina: l'allarme sparisce da questo schermo per ACK_MS; se la causa c'è ancora torna e suona
  // (scelta di Gianni, 5 dic 2026: prima restava via finché la causa non finiva).
  const ACK_MS = 2 * 60 * 1000;
  const acked = new Map();         // id → fino a quando è "eliminato" su questo schermo
  const isAcked = (id) => (acked.get(id) || 0) > Date.now();
  const visto = new Set();         // "Visto": fuori dalla barra, restano nella pagina Allarmi
  const standby = {};              // id → fino a quando (poi tornano nella barra)
  // Tacita, Visto, Standby ed Elimina restano anche cambiando pagina (stesso schermo): si
  // salvano nel browser e si dimenticano solo quando il core dice che l'allarme è finito.
  let uiSaved = '';
  try {
    const u = JSON.parse(localStorage.getItem(UI_KEY) || '{}');
    Object.assign(silenced, u.silenced || {}); Object.assign(standby, u.standby || {});
    if (u.acked && !Array.isArray(u.acked)) for (const [id, t] of Object.entries(u.acked)) acked.set(id, t);
    for (const id of u.visto || []) visto.add(id);
    uiSaved = JSON.stringify(u);
  } catch { /* niente di salvato */ }
  function saveUi() {
    const now = Date.now();
    const sil = Object.fromEntries(Object.entries(silenced).filter(([, t]) => t > now));
    const txt = JSON.stringify({ silenced: sil, standby, acked: Object.fromEntries(acked), visto: [...visto] });
    if (txt === uiSaved) return;
    uiSaved = txt;
    try { localStorage.setItem(UI_KEY, txt); } catch { /* il browser non salva: vale solo per questa pagina */ }
  }
  let ready = false;               // arrivato lo stato completo dal core
  const NO_ACK = /^(mob|offline$|sound$)/;
  let lastList = [];

  function active() {
    const out = [];
    const mob = vals['alarm.mob'];
    // Stato sconosciuto e MOB in corso sono due cose separate: si chiudono separatamente.
    if (mob?.unknown) {
      const n = (mob.damaged || []).length;
      out.push({ id: 'mob-unknown', sound: 'mob', level: 'mob', title: 'STATO MOB SCONOSCIUTO',
        text: `${mob.readError ? 'il core non riesce a leggere il registro dell\'uomo a mare' : `${n} ${n === 1 ? 'riga' : 'righe'} del registro dell'uomo a mare non ${n === 1 ? 'vale' : 'valgono'} (rovinate o mancanti)`}: controlla a bordo che non ci sia nessuno in acqua, poi conferma`,
        btns: [['mute', 'Silenzia'], ['mob-unknown-clear', 'Confermato: nessuno in acqua']] });
    }
    if (mob && Array.isArray(mob.persons) && mob.persons.length) {
      const p = boatPos();
      const many = mob.persons.length > 1 || mob.pending > 0;
      const closing = new Set(mob.closing || []);
      const linking = new Set(mob.linking || []);
      const reopening = new Set(mob.reopening || []);
      const prudent = new Set(mob.prudentReopen || []);
      const prudentText = ' · <b>RIAPERTO PER PRUDENZA</b>: era stato chiuso, ma una riga del registro di quell\'avvio del core è rovinata o mancante; controlla a bordo e, se la persona è a bordo, chiudi di nuovo';
      const personOf = (id) => mob.persons.find((x) => (x.ids || []).includes(id));
      // La scelta davvero in attesa: "altra persona" o "stessa persona" (di quale).
      const saving = (id) => {
        const to = mob.linkingTo?.[id];
        const what = !to ? 'scelta' : to === 'other' ? 'scelta "altra persona"' : `scelta "stessa persona${personOf(to) ? ` della persona ${personOf(to).n}` : ''}"`;
        return ` · <b>${what} in salvataggio</b>: vale quando il core l'ha salvata su disco; fino ad allora conta come persona possibile`;
      };
      const reopenText = ' · <b>chiusura fermata, riapertura in salvataggio</b>: se il core si riavvia prima che sia salvata, questa pressione potrebbe risultare chiusa: in caso di dubbio premi di nuovo MOB';
      const where = (lat, lon) => {
        if (!Number.isFinite(lat)) return null;
        const d = p ? distBrg(p, { lat, lon }) : null;
        return d ? `<b>${fmtDist(d.m)}</b> · rotta <b>${String(Math.round(d.brg) % 360).padStart(3, '0')}°</b>` : 'distanza e rotta non disponibili (posizione barca non aggiornata)';
      };
      const src = (s) => (s === 'core' ? 'del core' : s === 'schermo' ? 'dello schermo' : 'nota');
      // Posizione, distanza e rotta di un punto (persona o pressione), con la seconda posizione.
      const pointText = (x) => {
        let t = '';
        if (!Number.isFinite(x.lat)) t += ' · <b>POSIZIONE NON DISPONIBILE</b>: annota l\'ora e non perdere di vista la persona';
        else {
          t += ` · ${where(x.lat, x.lon)}`;
          if (x.fixAgeMs > 10000) t += ` · <b>posizione ${src(x.src)} di ${fmtAge(x.fixAgeMs)} prima della pressione</b>`;
        }
        if (Number.isFinite(x.altLat)) {
          t += ` · <b>altra posizione ${src(x.altSrc)}</b>${Number.isFinite(x.altAgeMs) ? ` (di ${fmtAge(x.altAgeMs)} prima)` : ''}: ${where(x.altLat, x.altLon)}`;
        }
        if (x.uncertain) t += ' · <b>ora, età o posizione non verificate</b>: non impostato come destinazione, guarda entrambi i punti sulla carta';
        else if (x.delayMs > 5000) t += ` · inviato ${fmtAge(x.delayMs)} dopo la pressione, con la posizione del momento della pressione`;
        return t;
      };
      mob.persons.forEach((x, i) => {
        const hasPt = Number.isFinite(x.lat);
        const min = Math.max(0, Math.floor((Date.now() - x.t) / 60000));
        let text = `premuto alle ${hms(x.t)} (${min} min fa)`;
        if (i === 0 && mob.noDisk) text = `<b>IL CORE NON HA UNA CARTELLA DATI: niente è salvato, si perde se il core si riavvia</b> · ${text}`;
        else if (i === 0 && mob.unsaved) text = `<b>NON ANCORA SALVATO SU DISCO: si perde se il core si riavvia</b> · ${text}`;
        if (i === 0 && !mob.noDisk && (mob.diskStalled || mob.writeError)) {
          text = `<b>IL DISCO DEL CORE ${mob.diskStalled ? 'NON RISPONDE' : 'DÀ ERRORE'}: scelte e chiusure non si salvano, l'allarme resta</b> · ${text}`;
        }
        if (x.sim) text = `<b>POSIZIONE SIMULATA O DUBBIA (prova al tavolo o simulatore): non usarla senza conferma</b> · ${text}`;
        text += pointText(x);
        if (x.ids.length > 1) text += ` · ${x.ids.length} pressioni per questa persona`;
        if (x.ids.some((id) => reopening.has(id))) text += reopenText;
        if (x.ids.some((id) => prudent.has(id))) text += prudentText;
        const isClosing = x.ids.every((id) => closing.has(id));
        if (isClosing) text += ' · <b>chiusura in corso</b> (non ancora salvata: l\'allarme resta finché non lo è)';
        // L'id della riga contiene quello della persona: se una persona sparisce, la riga (e i suoi
        // pulsanti) non passa a un'altra.
        out.push({ id: `mobx-${x.id}`, pid: x.id, sound: 'mob', level: 'mob',
          title: many ? `UOMO A MARE · PERSONA ${x.n}` : 'UOMO A MARE', text, person: x,
          btns: [hasPt ? ['show', 'Mostra'] : null, ['mute', 'Silenzia'], i > 0 ? ['mob-same', 'Era la stessa persona'] : null,
            isClosing ? null : ['mob-clear', many ? 'Persona a bordo' : 'Chiudi MOB']].filter(Boolean) });
      });
      // Pressioni successive: ognuna è già registrata nel core (non si perde). Da decidere, o
      // segnate come stessa persona (si può correggere).
      for (const o of mob.others || []) {
        // La posizione si mostra sempre, anche da decidere o con una scelta in salvataggio.
        const hasPt = Number.isFinite(o.lat);
        if (o.person === 'pending') {
          let text = `alle ${hms(o.t)}${pointText(o)}`;
          text += linking.has(o.id) ? saving(o.id)
            : lang === 'en' ? ' · is there <b>another person</b> in the water? Until you decide it counts as a possible person and the MOB cannot be closed'
              : ' · è <b>un\'altra persona</b> in acqua? Finché non lo decidi conta come possibile persona e il MOB non si può chiudere';
          if (reopening.has(o.id)) text += reopenText;
          if (prudent.has(o.id)) text += prudentText;
          out.push({ id: `mobq-${o.id}`, pid: o.id, point: o, sound: 'mob', level: 'mob', title: 'PRESSIONE MOB DA DECIDERE', text,
            btns: [hasPt ? ['show', 'Mostra'] : null, ['mob-other', 'Altra persona'], ['mob-same', 'Stessa persona'], ['mute', 'Silenzia']].filter(Boolean) });
        } else if (o.person === 'same' && reopening.has(o.id)) {
          // Una persona per volta: le pressioni in più sono della stessa persona e non hanno una
          // riga loro (restano sulla carta); la riga compare solo durante una riapertura.
          const of = personOf(o.same);
          out.push({ id: `mobs-${o.id}`, pid: o.id, point: o, level: 'info', title: 'PRESSIONE MOB',
            text: `alle ${hms(o.t)} · stessa persona${of ? ` della persona ${of.n}` : ''}${pointText(o)}${reopenText}`,
            btns: [hasPt ? ['show', 'Mostra'] : null].filter(Boolean) });
        }
      }
    }
    const an = vals['alarm.anchor'];
    if (an) {
      out.push({
        id: 'anchor', level: 'bad', title: 'ANCORA',
        text: an.reason === 'gps' ? 'posizione GPS persa: il core non può controllare l\'ancora'
          : an.reason === 'unknown' ? 'il core non riesce a leggere lo stato dell\'ancora salvato: cala o salpa di nuovo'
          : `la barca è a <b>${Math.round(an.distance)} m</b> dall'ancora (raggio ${Math.round(an.radius)} m)`,
        btns: [['anchor', 'Apri Ancora'], ['mute', 'Silenzia']],
      });
    }
    const col = vals['lora.alarm'];
    if (col) {
      // Barche LoRa (amici sempre vicini, regate): si può tacitare quella barca fino al riavvio del core,
      // per tutti gli schermi, anche se poi si riavvicina da un'altra direzione. Le navi AIS no.
      const lq = (vals['ais.targets'] || []).filter((x) => x.alarm && x.src === 'lora');
      out.push({ id: 'collision', level: 'bad', title: 'RISCHIO COLLISIONE', text: keepText(col),
        btns: [['mute', 'Silenzia'], lq.length ? ['lora-quiet', lq.length === 1 ? 'Tacita questa barca LoRa' : 'Tacita queste barche LoRa'] : null].filter(Boolean) });
    }
    // Fondale, batterie, GPS, arrivo: li decide il core (core/src/alarms.rs, soglie in Setup → Allarmi).
    const num = (v, d = 1) => Number(v).toLocaleString(LOCALE, { minimumFractionDigits: d, maximumFractionDigits: d });
    const old = (a) => (a?.stale ? ' · <b>dato non più aggiornato</b>' : '');
    const dp = vals['alarm.depth'];
    if (dp) {
      out.push({ id: 'depth', level: 'bad', title: 'FONDALE BASSO',
        text: `${Number.isFinite(dp.depth) ? `<b>${num(dp.depth)} m</b>` : 'profondità non nota'} (soglia ${num(dp.min)} m)${old(dp)}`, btns: [['mute', 'Silenzia']] });
    }
    const bt = vals['alarm.battery'];
    if (bt && Array.isArray(bt.list) && bt.list.length) {
      out.push({ id: 'battery', level: 'bad', title: bt.list.length > 1 ? 'BATTERIE SCARICHE' : 'BATTERIA SCARICA',
        text: bt.list.map((b) => `${esc(b.name)} <b>${Number.isFinite(b.v) ? `${num(b.v, 2)} V` : '?'}</b> (soglia ${num(b.min)} V)`).join(' · ') + old(bt),
        btns: [['mute', 'Silenzia']] });
    }
    const gp = vals['alarm.gps'];
    if (gp) {
      const est = vals['nav.position']?.est === true && ageMs('nav.position') <= STALE_MS ? vals['nav.position'] : null;
      const errTxt = est && Number.isFinite(est.errM) ? ` (±${est.errM >= 1000 ? `${num(est.errM / 1852, 1)} NM` : `${Math.round(est.errM)} m`})` : '';
      out.push({ id: 'gps', level: 'bad', title: 'GPS PERSO',
        text: est
          ? `nessun fix ${Number.isFinite(gp.ageS) ? `da <b>${fmtAge(gp.ageS * 1000)}</b>` : ''}: la barca sulla carta è <b>STIMATA</b> da prua e velocità${errTxt}, il cerchio arancione cresce col tempo; controlla il ricevitore, l'ancora non è controllata`
          : `nessuna posizione ${Number.isFinite(gp.ageS) ? `da <b>${fmtAge(gp.ageS * 1000)}</b>` : 'dal GPS'}: controlla il ricevitore; carta, rotta, ancora e collisioni non sono aggiornate`,
        btns: [['mute', 'Silenzia']] });
    }
    const xt = vals['alarm.xte'];
    if (xt) {
      out.push({ id: 'xte', level: 'bad', title: 'FUORI ROTTA',
        text: `${Number.isFinite(xt.xte) ? `<b>${Math.abs(Math.round(xt.xte))} m</b> ${xt.xte > 0 ? 'a dritta' : 'a sinistra'} della tratta` : 'scarto non noto'}${xt.route ? ` di <b>${esc(xt.route)}</b>` : ''} (soglia ${Math.round(xt.maxM)} m)${old(xt)}`,
        btns: [['mute', 'Silenzia']] });
    }
    const KN = 1.943844;
    const wd = vals['alarm.wind'];
    if (wd) {
      out.push({ id: 'wind', level: 'bad', title: 'VENTO FORTE',
        text: `${Number.isFinite(wd.speed) ? `<b>${Math.round(wd.speed * KN)} nodi</b> ${wd.kind === 'apparent' ? 'apparenti' : 'reali'}` : 'vento non noto'}${Number.isFinite(wd.gust) ? ` · raffica ${Math.round(wd.gust * KN)} nodi (10 min)` : ''} (soglia ${Math.round(wd.maxKn)} nodi)${old(wd)}`,
        btns: [['mute', 'Silenzia']] });
    }
    const en = vals['alarm.engine'];
    if (en) {
      out.push({ id: 'engine', level: 'bad', title: 'MOTORE CALDO',
        text: `${Number.isFinite(en.temp) ? `acqua del motore <b>${Math.round(en.temp)} °C</b> (soglia ${Math.round(en.max)} °C)` : 'temperatura non nota'}${en.overTemp ? ' · <b>il motore segnala temperatura alta</b>' : ''}: rallenta o ferma il motore e controlla il raffreddamento${old(en)}`,
        btns: [['mute', 'Silenzia']] });
    }
    const ins = vals['alarm.inputs'];
    if (ins && Array.isArray(ins.list) && ins.list.length) {
      const what = (x) => (x.pump === 'run' ? ` accesa da <b>${fmtAge((x.runS || 0) * 1000)}</b>`
        : x.pump === 'starts' ? ` partita <b>${x.starts} volte</b> nell'ultima ora` : '');
      const stale = (x) => (x.stale ? ' (scheda non risponde)' : '');
      const alarms = ins.list.filter((x) => x.level !== 'warn'), warns = ins.list.filter((x) => x.level === 'warn');
      if (alarms.length) {
        out.push({ id: 'inputs', level: 'bad', title: alarms.length > 1 ? 'ALLARMI' : esc(alarms[0].name).toUpperCase(),
          text: alarms.map((x) => `${alarms.length > 1 ? `<b>${esc(x.name)}</b>` : ''}${what(x)}${alarms.length > 1 ? ' · ' : ''}dalle ${hms(x.since)}${stale(x)}`).join(' · '),
          btns: [['mute', 'Silenzia']] });
      }
      if (warns.length) {
        out.push({ id: 'inputsWarn', level: 'info', title: 'AVVISO',
          text: warns.map((x) => `<b>${esc(x.name)}</b>${what(x)} · dalle ${hms(x.since)}${stale(x)}`).join(' · '),
          btns: [['mute', 'Silenzia']] });
      }
    }
    // Allarmi di prova (Setup → Allarmi → Prova)
    for (const a of out) {
      const v = { depth: dp, battery: bt, gps: gp, xte: xt, wind: wd, engine: en, inputs: ins }[a.id];
      if (v?.test) { a.title = `PROVA · ${a.title}`; a.text += ' · <b>è solo una prova</b> (finisce da sola in 30 secondi)'; }
    }
    const ar = vals['alarm.arrival'];
    if (ar && !arrivalSeen.has(`${ar.name}|${ar.since}`)) {
      out.push({ id: 'arrival', level: 'info', title: 'ARRIVO AL WAYPOINT',
        text: `<b>${esc(ar.name)}</b>${ar.next ? ` · ora verso <b>${esc(ar.next)}</b>` : ' · ultimo waypoint'}`, key: `${ar.name}|${ar.since}`,
        btns: [['arrival-ok', 'OK']] });
    }
    // Simulazione di rotta accesa: su ogni schermo, finché il core la pubblica.
    const sr = vals['sim.route'];
    // Anche dalla sola posizione segnata dalla prova (lo stato può arrivare un attimo dopo).
    const posSimNow = vals['nav.position']?.sim === true && ageMs('nav.position') < 5000;
    if ((sr?.active && ageMs('sim.route') < 5000) || posSimNow) {
      out.push({ id: 'routesim', level: 'info', title: 'SIMULAZIONE DI ROTTA',
        text: `posizione <b>inventata</b> per le prove al tavolo: non usarla per navigare, e il controllo collisioni non vale${!sr?.active ? '' : sr.note ? ` · ferma: ${esc(sr.note)}` : sr.arrived ? ' · arrivata all\'ultimo waypoint' : sr.paused ? ' · in pausa' : ` · ${sr.speedKn} nodi${sr.timeScale > 1 ? `, ${sr.timeScale}× più veloce` : ''}`}`,
        btns: [['routesim-stop', 'Ferma simulazione']] });
    } else if (sr && !sr.active && sr.stopped && ageMs('sim.route') < 60000) {
      // Fermata da sola (barca in movimento, MOB, ancora): il motivo per un minuto.
      out.push({ id: 'routesim-stopped', level: 'info', title: 'PROVA DI ROTTA FERMATA', text: esc(sr.stopped), btns: [] });
    }
    return out;
  }

  // ---------- Pressioni MOB non ancora salvate dal core ----------
  // Ogni pressione parte subito verso il core e resta sullo schermo finché il core non dice di
  // averla salvata su disco (`saved`). Prima in memoria (l'allarme c'è anche se il browser non
  // salva niente), poi in localStorage, una chiave per pressione (`nc.mob.<id>`): due schede non
  // si cancellano a vicenda e i dati illeggibili restano, con un avviso.
  // Si ritentano da sole: quelle di questa pagina e quelle che il core ha già ricevuto (stesso id:
  // non creano doppioni, non riaprono MOB chiusi). Le altre (vecchie sessioni) con "Invia ora".
  const PFX = 'nc.mob.', OLD = 'nc.mobPending', ARCHIVE = 'nc.mobArchivio.';
  const local = new Map();          // id → pressioni di questa pagina
  const mine = new Map();           // id → { perf, wall } al momento della pressione
  const busy = new Set();
  const dismissed = new Set();      // avvisi chiusi a mano mentre la richiesta era in corso
  const notStored = new Set();      // id che il browser non è riuscito a salvare
  const okRec = (r) => r && typeof r.id === 'string' && r.id && Number.isFinite(r.t);
  const lsGet = (k) => { try { return localStorage.getItem(k); } catch { return null; } };
  const lsSet = (k, v) => { try { localStorage.setItem(k, v); return true; } catch { return false; } };
  const lsDel = (k) => { try { localStorage.removeItem(k); return true; } catch { return false; } };

  // Formato vecchio (un elenco unico): prima una copia dell'originale, poi ogni voce valida nella
  // sua chiave, le voci rovinate in chiavi a parte (con avviso). L'elenco si toglie solo se tutto
  // questo è riuscito; se no si legge così com'è, senza toccarlo.
  (function migrate() {
    const raw = lsGet(OLD);
    if (raw == null) return;
    if (!lsSet(`${ARCHIVE}${Date.now()}-${OLD}`, raw)) return;
    let list;
    try { const v = JSON.parse(raw); list = Array.isArray(v) ? v : [v]; } catch { list = null; }
    let ok = true;
    if (!list) ok = lsSet(`${PFX}rotto-${Date.now()}`, raw);
    else list.forEach((r, i) => { ok = (okRec(r) ? lsGet(PFX + r.id) != null || lsSet(PFX + r.id, JSON.stringify(r)) : lsSet(`${PFX}rotto-${Date.now()}-${i}`, JSON.stringify(r))) && ok; });
    if (ok) lsDel(OLD);
  })();

  function readStored() {
    const recs = new Map(), bad = [];
    let keys = [];
    try { for (let i = 0; i < localStorage.length; i++) keys.push(localStorage.key(i)); } catch { bad.push(null); }
    for (const k of keys) {
      if (k !== OLD && !k?.startsWith(PFX)) continue;
      let v;
      try { v = JSON.parse(localStorage.getItem(k)); } catch { bad.push(k); continue; }
      // Elenco vecchio non convertito: le voci valide valgono una per una.
      const list = k === OLD ? (Array.isArray(v) ? v : [v]) : [v];
      let broken = false;
      for (const r of list) if (okRec(r)) recs.set(r.id, { ...recs.get(r.id), ...r }); else broken = true;
      if (broken) bad.push(k);
    }
    return { recs, bad };
  }
  function store(full) {
    const { id, t, lat, lon, fixAgeMs, fixId, state, error } = full;
    // "posizione simulata" una volta vera resta vera (anche dopo un ricaricamento della pagina).
    const posSim = full.posSim === true || local.get(id)?.posSim === true || undefined;
    const rec = { id, t, lat, lon, fixAgeMs, fixId, posSim, state, error };
    if (local.has(id)) local.set(id, rec);
    if (lsSet(PFX + id, JSON.stringify(rec))) notStored.delete(id); else notStored.add(id);
  }
  function forget(id) {
    local.delete(id); mine.delete(id); notStored.delete(id);
    lsDel(PFX + id);
  }
  function pendings() {
    const { recs, bad } = readStored();
    for (const [id, r] of local) recs.set(id, { ...recs.get(id), ...r });
    const list = [...recs.values()].filter((x) => !dismissed.has(x.id)).sort((a, b) => a.t - b.t)
      .map((x) => ({ ...x, fromPrev: !mine.has(x.id), busy: busy.has(x.id), volatile: notStored.has(x.id) }));
    return { list, bad };
  }
  addEventListener('storage', (e) => { if (!e.key || e.key === OLD || e.key.startsWith(PFX)) render(); });

  // Si inviano da sole: le pressioni di questa pagina, quelle che il core ha già ricevuto e quelle
  // recenti di un'altra pagina o sessione (ricaricamento: ora non verificata, quindi mai
  // destinazione automatica). Quelle vecchie solo con "Invia ora".
  const RECENT_MS = 15 * 60000;
  const autoSend = (x) => x.state !== 'closed' && (!x.fromPrev || x.state === 'unsaved' || (Date.now() - x.t > -60000 && Date.now() - x.t < RECENT_MS));
  function pendingAlarm(x) {
    const at = `premuto alle ${hms(x.t)}${Number.isFinite(x.lat) ? '' : ' · posizione non disponibile alla pressione'}`;
    const keep = 'annota l\'ora, non perdere di vista la persona, usa le procedure di bordo';
    const auto = autoSend(x);
    let title, text;
    if (x.state === 'closed') {
      // Il core l'aveva già e il MOB è stato chiuso, ma non risulta salvato su disco: non si
      // rimanda da solo (riaprirebbe niente), resta solo come promemoria.
      return { id: `mobp-${x.id}`, level: 'info', title: 'MOB GIÀ CHIUSO, NON SALVATO SU DISCO',
        text: `${at} · il core l'aveva già ricevuto ed è stato chiuso, ma non risulta salvato: se il core si riavvia controlla a bordo`,
        btns: [['mob-retry', 'Ricontrolla'], ['mob-local-close', 'Chiudi avviso']] };
    }
    if (x.state === 'unsaved' && !x.error) {
      title = 'MOB RICEVUTO DAL CORE MA NON SALVATO';
      text = `${at} · il core non è riuscito a salvarlo su disco: se il core si riavvia si perde · questo schermo ne tiene una copia e riprova ogni 5 s`;
    } else {
      title = x.busy ? 'MOB IN INVIO AL CORE…' : x.fromPrev && !auto ? 'MOB NON INVIATO (altra pagina o sessione)' : 'MOB NON CONFERMATO DAL CORE';
      text = `${at}${x.fromPrev && auto ? (lang === 'en' ? ' (from another page: time not verified)' : ' (da un\'altra pagina: ora non verificata)') : ''}${x.error ? ` (${esc(x.error)})` : ''}${auto ? ' · riprovo ogni 5 s' : ''} · ${keep}`;
    }
    if (x.volatile) text = `<b>NON SALVATO NEL BROWSER: SI PERDE SE RICARICHI LA PAGINA</b> · ${text}`;
    return { id: `mobp-${x.id}`, sound: 'mob', level: 'mob', title, text,
      btns: [x.busy ? null : ['mob-retry', x.fromPrev ? 'Invia ora' : 'Riprova'], ['mute', 'Silenzia'], ['mob-local-close', 'Chiudi avviso']].filter(Boolean) };
  }

  function render() {
    const now = Date.now();
    const off = offline();
    // Anche a core scollegato si ricalcola: distanza e rotta spariscono (posizione non aggiornata).
    const shown = active();
    const list = [...shown];
    const { list: pend, bad } = pendings();
    for (const x of pend.reverse()) list.unshift(pendingAlarm(x));
    if (bad.length) {
      list.unshift({ id: 'mob-bad', sound: 'mob', level: 'mob', title: 'DATI MOB ILLEGGIBILI IN QUESTO SCHERMO',
        text: bad.includes(null) ? 'la memoria del browser non si legge: un MOB premuto prima su questo schermo potrebbe non essere arrivato al core, controlla a bordo'
          : 'un MOB premuto prima su questo schermo potrebbe non essere arrivato al core: controlla a bordo',
        btns: [['mute', 'Silenzia'], bad.includes(null) ? null : ['mob-bad-close', 'Chiudi avviso']].filter(Boolean) });
    }
    if (off) {
      list.unshift({ id: 'offline', level: 'offline', title: 'CORE SCOLLEGATO',
        text: shown.length ? 'gli allarmi qui sotto sono l\'ultimo stato noto, non aggiornato' : 'stato di MOB, ancora, collisione, fondale, batterie e GPS non aggiornato', btns: [['mute', 'Silenzia']] });
    }
    if (list.length && audioBlocked()) {
      list.push({ id: 'sound', level: 'info', title: 'SUONO BLOCCATO', text: 'tocca lo schermo per attivare il suono degli allarmi', btns: [['sound', 'Attiva suono']] });
    }
    // Allarmi normali (non MOB): nella barra solo "Visto"; nella pagina Allarmi Tacita (niente
    // suono finché dura), Standby (10 minuti, poi torna nella barra e suona) ed Elimina (fuori
    // anche dalla pagina finché la causa non finisce). Valgono su questo schermo.
    for (const id of Object.keys(standby)) if (standby[id] <= now) { delete standby[id]; delete silenced[id]; visto.delete(id); }
    for (const a of list) {
      a.ackable = !NO_ACK.test(a.id);
      if (!a.ackable) continue;
      const extra = a.btns.filter(([k]) => k !== 'mute');
      a.pageBtns = [...extra,
        silenced[a.id] === FOREVER ? ['unmute', 'Riattiva suono'] : ['tacita', 'Tacita'],
        standby[a.id] ? ['unstandby', 'Togli standby'] : ['standby', 'Standby 10 min'],
        ['ack', 'Elimina']];
      a.barBtns = [...extra.slice(0, 1), ['seen', 'Visto']];
    }
    for (const [id, t] of acked) if (t <= Date.now()) { acked.delete(id); visto.delete(id); }
    const vis = list.filter((a) => a.id !== 'sound' && !isAcked(a.id));
    lastList = vis;
    // Nella pagina una riga sola, la più urgente. MOB resta sempre; le altre finché non si tocca
    // "Visto" (o sono tacitate o in standby).
    const inBar = (a) => a.id !== 'sound' && !isAcked(a.id) && (a.level === 'mob' || (!visto.has(a.id) && !(silenced[a.id] > now)));
    const top = list.find(inBar);
    const n = vis.length;
    const more = n > 1 ? ` <span class="alarm-muted">· altri ${n - 1} nella pagina Allarmi</span>` : '';
    const barList = top ? [{ ...top, bar: true, text: `${top.text}${more}`,
      btns: top.barBtns || [...top.btns.slice(0, 3), ['open', n > 1 ? `Allarmi (${n})` : 'Apri']] }] : [];
    bar.hidden = !barList.length;
    paint(bar, barList, now, off);
    // Campanella accanto a MOB: rossa se un allarme suona, gialla se tutti tacitati o in
    // standby, grigia se non c'è niente.
    const ringing = vis.some((a) => a.level !== 'info' && !(silenced[a.id] > now));
    bell.className = `alarm-bell${n ? (ringing ? ' ring' : ' quiet') : ''}`;
    bell.querySelector('.ab-n').textContent = n ? String(n) : '';
    bell.setAttribute('aria-label', n ? `Allarmi: ${n}` : 'Allarmi: nessuno');
    if (!panel.hidden) {
      panel.querySelector('.ap-empty').hidden = n > 0;
      panel.querySelector('[data-alarm="mute-all"]').hidden = !vis.some((a) => SOUNDS[a.sound || a.id] && !(silenced[a.id] > now));
      const sound = list.find((a) => a.id === 'sound');
      paint(panel.querySelector('.ap-list'), [...vis.map((a) => ({ ...a, btns: a.pageBtns || a.btns })), ...(sound ? [sound] : [])], now, off);
    }
    document.body.classList.toggle('mob-active', list.some((a) => a.id.startsWith('mobx-')));
    for (const a of list) {
      const s = SOUNDS[a.sound || a.id];
      if (!s || isAcked(a.id)) continue;
      if (!seen[a.id]) { seen[a.id] = true; lastSound[a.id] = 0; }
      if (silenced[a.id] > now || now - (lastSound[a.id] || 0) < s.every) continue;
      lastSound[a.id] = now;
      try { tones(s.seq); } catch { /* il suono non deve fermare il resto */ }
    }
    // Allarmi finiti: si dimentica cosa si era scelto, ma solo con lo stato vero dal core
    // (appena aperta la pagina gli allarmi non sono ancora arrivati).
    const known = ready && !off;
    for (const id of Object.keys(seen)) if (!list.some((a) => a.id === id)) { delete seen[id]; if (known) delete silenced[id]; }
    if (known) for (const id of Object.keys(silenced)) if (!list.some((a) => a.id === id)) delete silenced[id];
    if (known) {
      for (const id of visto) if (!list.some((a) => a.id === id)) visto.delete(id);
      for (const id of acked.keys()) if (!list.some((a) => a.id === id)) acked.delete(id);
      for (const id of Object.keys(standby)) if (!list.some((a) => a.id === id)) delete standby[id];
    }
    saveUi();
  }

  // Righe aggiornate al loro posto, senza ricrearle: un pulsante che si sta toccando resta lo
  // stesso elemento (il tocco non si perde) e lo scorrimento non salta.
  function paint(box, list, now, off) {
    const rows = new Map([...box.children].map((el) => [el.dataset.id, el]));
    const keep = new Set(list.map((a) => a.id));
    for (const [id, el] of rows) if (!keep.has(id)) { el.remove(); rows.delete(id); }
    let prev = null;
    for (const a of list) {
      const muted = silenced[a.id] > now;
      const stale = off && a.id !== 'offline' && a.id !== 'sound' && !a.id.startsWith('mobp-') && a.id !== 'mob-bad';
      const cls = `alarm alarm-${a.level}${stale ? ' alarm-stale' : ''}${a.bar ? ' alarm-one' : ''}${muted && a.level !== 'mob' ? ' alarm-silenced' : ''}`;
      const text = `<span class="alarm-title">${a.title}</span> ${a.text}${stale ? ' <span class="alarm-muted">· non aggiornato</span>' : ''}${standby[a.id] ? ` <span class="alarm-muted">· in standby fino alle ${hms(standby[a.id]).slice(0, 5)}</span>` : silenced[a.id] === FOREVER ? ' <span class="alarm-muted">· tacitato</span>' : muted ? ' <span class="alarm-muted">· suono silenziato</span>' : ''}`;
      const btns = a.btns.filter(([k]) => !(k === 'mute' && muted)).map(([k, l]) => `<button class="set-btn" data-alarm="${k}">${l}</button>`).join('');
      let el = rows.get(a.id);
      rows.delete(a.id);
      if (!el) {
        el = document.createElement('div');
        el.dataset.id = a.id;
        el.innerHTML = '<div class="alarm-text"></div><div class="alarm-btns"></div>';
      }
      if (el.className !== cls) el.className = cls;
      if ((el.dataset.pid || '') !== (a.pid || '')) el.dataset.pid = a.pid || '';
      if (el._text !== text) { el.firstElementChild.innerHTML = text; el._text = text; }
      if (el._btns !== btns) { el.lastElementChild.innerHTML = btns; el._btns = btns; }
      const want = prev ? prev.nextElementSibling : box.firstElementChild;
      if (want !== el) box.insertBefore(el, want);
      prev = el;
    }
  }
  const safeRender = () => { try { render(); } catch (e) { console.error(e); } };

  // ---------- Telecamera verso l'allarme (alarm.camera, dal core) ----------
  // Il core ha girato una telecamera verso l'allarme: riquadro col video e "Tacita" (per tutti gli
  // schermi: la telecamera torna dov'era). L'allarme vero resta nella barra, col suo suono.
  // Finestrella come quella del pilota: si sposta dalla testata (js/drag.js) e si chiude con la ✕.
  // Chiusa, resta chiusa su questo schermo per quell'allarme; la telecamera resta girata finché
  // l'allarme non finisce (o qualcuno la gira a mano). "Telecamere" apre la pagina grande.
  let pop = null, popKey = '';
  const popClosed = new Set();
  function camSub(a) {
    const side = (b) => (b == null ? '' : b < 5 || b > 355 ? 'a prua' : b < 175 ? 'a dritta' : b <= 185 ? 'a poppa' : 'a sinistra');
    const b = a.bearing == null ? null : ((Math.round(a.bearing) % 360) + 360) % 360;
    return `${a.cam.name}: ${b == null ? 'direzione non nota (manca prua o posizione)'
      : !a.cam.reachable ? `${String(b).padStart(3, '0')}° ${side(b)}, fuori campo della telecamera`
      : !a.cam.auto ? 'girata a mano' : `girata a ${String(b).padStart(3, '0')}° ${side(b)}`}`;
  }
  function camPop() {
    const a = vals['alarm.camera'];
    const show = a && a.cam && a.key && !offline() && !popClosed.has(a.key);
    // Nella plancia l'allarme va nella finestrella telecamera (js/campip.js): una sola finestra.
    if (opts.camAlarm) { opts.camAlarm(show ? { key: a.key, cam: a.cam, title: `${a.title}${a.text ? ` · ${a.text}` : ''}`, sub: camSub(a), raw: a } : null); return; }
    if (!show) { if (pop) { pop.querySelector('img').src = ''; pop._demo?.(); pop.remove(); pop = null; popKey = ''; } return; }
    if (!pop) {
      pop = document.createElement('div');
      pop.className = 'cam-alarm-pop';
      pop.setAttribute('role', 'alertdialog');
      pop.innerHTML = `<div class="cap-head"><span class="pil-grip" aria-hidden="true"></span><div class="cap-txt"><b class="cap-title"></b><span class="cap-sub"></span></div>
          <button class="pil-open cap-x" type="button" data-cap="close" aria-label="Chiudi"><svg viewBox="0 0 24 24" class="ic"><path d="M6 6l12 12M18 6L6 18"/></svg></button></div>
        <div class="cap-video"><img alt=""></div>
        <div class="cap-btns"><button class="set-btn" data-cap="open">Telecamere</button></div>`;
      document.body.appendChild(pop);
      makeDraggable(pop, pop.querySelector('.cap-head'), 'nc.camPopWin').place();
      pop.addEventListener('click', (e) => {
        const b = e.target.closest('[data-cap]'); if (!b) return;
        if (b.dataset.cap === 'open') { opts.openApp?.('cameras'); return; }
        if (b.dataset.cap === 'close') {
          const cur = vals['alarm.camera']; if (cur?.key) popClosed.add(cur.key);
          if (String(cur?.key).startsWith('look:')) fetch(`${core ? core.http : ''}/api/v1/camalarm/silence`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ key: cur.key }) }).catch(() => {});
          camPop();
        }
      });
      if (!opts.openApp) pop.querySelector('.cap-btns').remove();
    }
    pop.querySelector('.cap-title').textContent = `${a.title}${a.text ? ` · ${a.text}` : ''}`;
    pop.querySelector('.cap-sub').textContent = camSub(a);
    if (popKey !== `${a.key}|${a.cam.id}`) {
      popKey = `${a.key}|${a.cam.id}`;
      const img = pop.querySelector('img');
      pop._demo?.(); pop._demo = null;
      // Dimostrazione: la telecamera è finta, si disegna qui (js/democam.js).
      if (a.cam.demo) { img.src = ''; img.hidden = true; pop._demo = startDemoCam(pop.querySelector('.cap-video'), () => vals['alarm.camera']); }
      else { img.hidden = false; img.src = `${core ? core.http : ''}/api/v1/cameras/${encodeURIComponent(a.cam.id)}/live`; }
    }
  }

  // Le azioni che chiedono conferma partono una volta sola: altri tocchi mentre la domanda è
  // aperta non aprono altre finestre una sopra l'altra.
  const ASKS = new Set(['lora-quiet', 'mob-clear', 'mob-unknown-clear', 'mob-other', 'mob-same', 'mob-bad-close', 'mob-retry', 'mob-local-close']);
  let asking = false;
  const onClick = async (e) => {
    const b = e.target.closest('[data-alarm]');
    if (!b) return;
    const k = b.dataset.alarm;
    if (ASKS.has(k)) {
      if (asking) return;
      asking = true;
      try { await act(b, k); } finally { asking = false; }
      return;
    }
    await act(b, k);
  };
  const act = async (b, k) => {
    if (k === 'close') { openPanel(false); return; }
    if (k === 'mute-all') { for (const a of lastList) { if (a.ackable) { silenced[a.id] = FOREVER; delete standby[a.id]; visto.add(a.id); } else silenced[a.id] = Date.now() + SILENCE_MS; } render(); return; }
    if (k === 'open') { openPanel(true); return; }
    const id = b.closest('[data-id]').dataset.id;
    if (k === 'ack') { acked.set(id, Date.now() + ACK_MS); visto.add(id); delete standby[id]; delete silenced[id]; lastSound[id] = 0; render(); return; }
    if (k === 'seen') { visto.add(id); openPanel(true); return; }
    if (k === 'tacita') { silenced[id] = FOREVER; delete standby[id]; visto.add(id); render(); return; }
    if (k === 'unmute') { delete silenced[id]; render(); return; }
    if (k === 'standby') { standby[id] = Date.now() + STANDBY_MS; silenced[id] = standby[id]; visto.add(id); render(); return; }
    if (k === 'unstandby') { delete standby[id]; delete silenced[id]; render(); return; }
    if (k === 'lora-quiet') {
      const lq = (vals['ais.targets'] || []).filter((x) => x.alarm && x.src === 'lora');
      if (!lq.length || !core) return;
      const names = lq.map((x) => x.name || `LoRa ${x.mmsi}`).join(', ');
      const ask = lang === 'en'
        ? [`Silence the collision alarm for ${names} until Navigate restarts? It applies to all screens, even if the boat comes back from another direction. Re-enable it from Boats and chat.`, 'Silence']
        : [`Tacitare l'allarme collisione di ${names} fino al riavvio di Navigate? Vale su tutti gli schermi, anche se si riavvicina da un'altra direzione. Si riattiva da Barche e chat.`, 'Tacita'];
      if (!await confirmBox(...ask)) return;
      await Promise.all(lq.map((x) => loraQuiet(core.http, x.mmsi, true)));
      render();
      return;
    }
    if (k === 'mute') silenced[id] = Date.now() + SILENCE_MS;
    if (k === 'sound') audio();
    if (k === 'arrival-ok') { const ar = vals['alarm.arrival']; if (ar) arrivalSeen.add(`${ar.name}|${ar.since}`); render(); return; }
    if (k === 'routesim-stop' && core) {
      await fetch(`${core.http}/api/v1/sim/route`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{"action":"stop"}', signal: AbortSignal.timeout(5000) }).catch(() => {});
    }
    const mob = vals['alarm.mob'];
    // La pressione della riga: quella mostrata quando la riga è stata disegnata (non "la prima
    // persona di adesso", che dopo una chiusura può essere un'altra).
    const pid = b.closest('[data-id]').dataset.pid || null;
    const person = pid ? mob?.persons?.find((x) => x.id === pid) : null;
    const point = person || (mob?.others || []).find((o) => o.id === pid);
    if (k === 'show' || k === 'anchor') panel.hidden = true;
    if (k === 'show') { if (opts.showMob) opts.showMob(point || mob); else location.href = 'nav.html#mob'; }
    if (k === 'anchor') { if (opts.openApp) opts.openApp('anchor'); else location.href = 'nav.html?app=anchor'; }
    if (k === 'mob-clear' && person) await clearMob(person);
    if (k === 'mob-unknown-clear') await clearUnknown();
    if (pid && (k === 'mob-other' || k === 'mob-same')) await linkPress(pid, k === 'mob-same');
    if (k === 'mob-bad-close' && await confirmBox('Chiudere l\'avviso? I dati illeggibili restano conservati in questo browser, ma nessun MOB verrà inviato.', 'Chiudi avviso')) {
      for (const key of pendings().bad) {
        if (key && lsSet(`${ARCHIVE}${Date.now()}-${key}`, lsGet(key))) lsDel(key);
      }
    }
    const which = id.startsWith('mobp-') ? pendings().list.find((x) => `mobp-${x.id}` === id) : null;
    if (which && k === 'mob-retry' && !which.busy) {
      if (!which.fromPrev || which.state === 'unsaved' || which.state === 'closed' || await confirmBox(`Inviare al core il MOB premuto alle ${hms(which.t)}? L'ora sarà segnata come non verificata (premuto in un'altra pagina o sessione).`, 'Invia MOB')) {
        await sendMob(which);
      }
    }
    if (which && k === 'mob-local-close' && await confirmBox('Chiudere l\'avviso? Questo MOB NON risulta salvato nel core. Se il core lo conferma più tardi, l\'allarme MOB comparirà comunque.', 'Chiudi avviso')) {
      if (busy.has(which.id)) dismissed.add(which.id);
      forget(which.id);
    }
    safeRender();
  };
  bar.addEventListener('click', onClick);
  panel.addEventListener('click', onClick);
  setInterval(safeRender, 1000);

  // Con un limite di attesa: se scade l'esito non si sa (non "fallito"), lo dice lo stato del core.
  async function postCore(path, body) {
    const ctl = new AbortController();
    const timer = setTimeout(() => ctl.abort(), 6000);
    try {
      const r = await fetch(`${core.http}${path}`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body), signal: ctl.signal });
      const j = await r.json().catch(() => ({}));
      if (!r.ok || !j.ok) throw Object.assign(new Error(j.error || `errore ${r.status}`), { changed: !!j.changed, pending: !!j.pending, cancelled: !!j.cancelled, reason: j.reason });
      return j;
    } catch (err) {
      if (err.name === 'AbortError') err.timeout = true;
      throw err;
    } finally { clearTimeout(timer); }
  }
  const errText = (err) => esc(err.timeout ? 'il core non ha risposto in tempo: guarda l\'allarme per sapere com\'è andata' : err.message === 'Failed to fetch' ? 'il core non risponde' : err.message);

  // Una richiesta con il suo id di operazione: se la risposta si perde si ripete una volta con lo
  // stesso id (il core dà lo stesso esito, non lo rifà). Se anche così non risponde: esito non noto.
  async function postOnce(path, body) {
    try { return await postCore(path, body); } catch (err) {
      if (!err.timeout && err.message !== 'Failed to fetch') throw err;
      return postCore(path, body);
    }
  }
  const unknownOutcome = (what) => notice('ESITO SCONOSCIUTO', `Il core non ha risposto: non si sa se ${what}. Guarda la barra degli allarmi: mostra lo stato vero del core.`, 'dlg-alarm');
  const lost = (err) => err.timeout || err.message === 'Failed to fetch';

  // "Stessa persona": si sceglie di quale persona (se ce n'è più d'una). "Altra persona": subito.
  async function linkPress(id, same) {
    const mob = vals['alarm.mob'];
    if (!mob) return;
    let target = null;
    if (same) {
      const cands = (mob.persons || []).filter((x) => x.id !== id && !(x.ids || []).includes(id));
      if (!cands.length) { notice('NESSUNA PERSONA', 'Non c\'è un\'altra persona a cui collegare questa pressione.', 'dlg-alarm'); return; }
      const label = (x) => `Persona ${x.n}: premuto alle ${hms(x.t)}`;
      const info = 'La pressione resta registrata (si può correggere), ma non conta come un\'altra persona in acqua.';
      if (cands.length === 1) {
        if (!(await confirmBox(`Stessa persona della ${label(cands[0]).toLowerCase()}? ${info}`, 'Stessa persona'))) return;
        target = cands[0].id;
      } else {
        target = await choose(`Di quale persona era questa pressione? ${info}`, cands.map((x) => [x.id, label(x)]));
        if (!target) return;
      }
    }
    const body = { id, rev: mob.rev, op: newId(), ...(same ? { same: target } : { other: true }) };
    try {
      const j = await postOnce('/api/v1/mob/link', body);
      if (j.reopening) notice('CHIUSURA FERMATA', 'La chiusura era già in scrittura sul disco: l\'allarme resta e il core la riapre appena possibile. Finché la riapertura non è salvata, se il core si riavvia questa persona potrebbe risultare chiusa: in caso di dubbio premi di nuovo MOB.', 'dlg-alarm');
    } catch (err) {
      if (lost(err)) { unknownOutcome('la scelta sia stata registrata'); return; }
      notice('SCELTA NON REGISTRATA', err.changed ? 'Nel frattempo il MOB è cambiato (nuova pressione o scelta): ricontrolla e scegli di nuovo.' : `${errText(err)}. La pressione resta com'era.`, 'dlg-alarm');
    }
  }

  // Si chiude una persona intera (tutte le sue pressioni) del MOB visto sullo schermo: se nel
  // frattempo è cambiato qualcosa (nuova pressione o scelta) il core rifiuta e l'allarme resta.
  // Con pressioni da decidere o scelte in salvataggio non si chiude niente.
  async function clearMob(person) {
    const mob = vals['alarm.mob'];
    if (!mob || !Array.isArray(mob.persons)) return;
    if (mob.pending > 0 || (mob.linking || []).length) { notice('PRIMA DECIDI', 'C\'è una pressione MOB da decidere (stessa persona o un\'altra?) o una scelta non ancora salvata. Decidi e aspetta il salvataggio prima di chiudere.', 'dlg-alarm'); return; }
    const n = mob.persons.length;
    const list = mob.persons.map((x) => `persona ${x.n}: premuto alle ${hms(x.t)}`).join(', ');
    const msg = n > 1
      ? `Persone in acqua: ${list}. Confermi che la PERSONA ${person.n} (premuto alle ${hms(person.t)}) è a bordo? Le altre restano in allarme.`
      : `Chiudere l'allarme uomo a mare (premuto alle ${hms(person.t)})? I punti MOB vengono tolti dalla carta. Fallo solo quando la persona è a bordo o la situazione è risolta.`;
    if (!(await confirmBox(msg, n > 1 ? `Persona ${person.n} a bordo` : 'Chiudi MOB'))) return;
    try {
      const j = await postOnce('/api/v1/mob/clear', { ids: person.ids, rev: mob.rev, op: newId() });
      if (j.memoryOnly) notice('MOB CHIUSO SOLO IN MEMORIA', 'Il core non ha una cartella dati: la chiusura non è salvata e si perde se il core si riavvia.', 'dlg-alarm');
    } catch (err) {
      if (lost(err)) { unknownOutcome('la chiusura sia stata registrata'); return; }
      notice(err.pending ? 'CHIUSURA IN CORSO' : err.cancelled ? 'CHIUSURA ANNULLATA' : 'MOB NON CHIUSO',
        err.pending ? 'Il core non è ancora riuscito a salvare la chiusura su disco: l\'allarme resta finché non ci riesce.'
        : err.cancelled ? 'Nel frattempo è stata fatta una scelta su questa persona: la chiusura è stata annullata e l\'allarme resta. Controlla e chiudi di nuovo.'
        : err.changed ? 'Nel frattempo il MOB è cambiato (nuova pressione o scelta). L\'allarme resta attivo: controlla e chiudi di nuovo.'
        : `${errText(err)}. L'allarme resta attivo.`, 'dlg-alarm');
    }
  }

  async function clearUnknown() {
    const mob = vals['alarm.mob'];
    if (!(await confirmBox('Confermare che non c\'è nessuno in acqua? L\'avviso di stato sconosciuto si chiude; un MOB in corso resta attivo.', 'Confermo'))) return;
    try {
      const j = await postCore('/api/v1/mob/clear', { unknown: true, lines: mob?.damaged || [], readError: !!mob?.readError });
      if (j.unknown) notice('STATO MOB', 'Restano righe da controllare (trovate nel frattempo o non ancora salvate): controlla e conferma di nuovo.', 'dlg-alarm');
    } catch (err) {
      notice(lost(err) ? 'ESITO SCONOSCIUTO' : 'NON CONFERMATO', `${errText(err)}.`, 'dlg-alarm');
    }
  }

  // ---------- Pulsante MOB ----------
  // Ogni pressione ha un id: se la rete cade e si riprova, il core non crea un punto in più.
  const justPressed = new Set();
  const newId = () => (crypto.randomUUID ? crypto.randomUUID() : `${Date.now()}-${Math.random().toString(36).slice(2, 12)}`);
  async function sendMob(rec) {
    if (busy.has(rec.id)) return;
    busy.add(rec.id);
    const ctl = new AbortController();
    const timer = setTimeout(() => ctl.abort(), 4000);
    // Quanto prima dell'invio è stata premuta: orologio monotono della pagina. Se non concorda
    // con l'ora di sistema (schermo sospeso, timer fermo, ora cambiata) o la pressione è di
    // un'altra pagina, il core la segna come non verificata. La posizione è quella della pressione.
    const own = mine.get(rec.id);
    const dp = own ? mono() - own.perf : null, dw = Date.now() - (own ? own.wall : rec.t);
    const unverified = !own || Math.abs(dw - dp) > 2000;
    const body = {
      id: rec.id, name: `MOB ${new Date(rec.t).toLocaleTimeString(LOCALE, { hour: '2-digit', minute: '2-digit' })}`,
      pressedAgoMs: Math.round(unverified ? Math.max(dw, dp ?? 0) : dp), clockUnverified: unverified,
      lat: rec.lat ?? null, lon: rec.lon ?? null, fixAgeMs: rec.fixAgeMs ?? null, fixId: rec.fixId ?? null,
      posSim: rec.posSim === true,
    };
    // Per due strade insieme (stesso id: il core non fa doppioni): vale la prima risposta.
    const viaWs = new Promise((resolve, reject) => {
      if (!sock || sock.readyState !== WebSocket.OPEN) { reject(new Error('collegamento non aperto')); return; }
      const t = setTimeout(() => { wsWaiters.delete(rec.id); reject(Object.assign(new Error('timeout'), { name: 'AbortError' })); }, 4000);
      wsWaiters.set(rec.id, (j) => { clearTimeout(t); wsWaiters.delete(rec.id); j?.ok ? resolve(j) : reject(new Error(j?.error || 'errore')); });
      try { sock.send(JSON.stringify({ type: 'mob', body })); } catch (e) { clearTimeout(t); wsWaiters.delete(rec.id); reject(e); }
    });
    const viaHttp = (async () => {
      const r = await fetch(`${core.http}/api/v1/mob`, {
        method: 'POST', headers: { 'Content-Type': 'application/json' }, signal: ctl.signal, keepalive: true,
        body: JSON.stringify(body),
      });
      const j = await r.json().catch(() => ({}));
      if (!r.ok || !j.ok) throw new Error(j.error || `errore ${r.status}`);
      return j;
    })();
    try {
      let j;
      try { j = await Promise.any([viaWs, viaHttp]); } catch (agg) { throw agg.errors?.find((e) => e.name !== 'AbortError' && e.message !== 'collegamento non aperto') || agg.errors?.[0] || agg; }
      ctl.abort();
      // Il core ha sostituito un id non valido: si continua con il suo.
      const id = typeof j.id === 'string' && j.id ? j.id : rec.id;
      const wasClosed = rec.state === 'closed';
      if (j.saved === true) { forget(rec.id); if (id !== rec.id) forget(id); }
      else if (!dismissed.has(rec.id)) {
        if (id !== rec.id) { const own2 = mine.get(rec.id); forget(rec.id); if (own2) { mine.set(id, own2); local.set(id, {}); } }
        store({ ...rec, id, state: j.closed ? 'closed' : 'unsaved', error: null });
      }
      // Una volta sola: una pressione già chiusa non si rimanda da sola.
      if (j.closed && !wasClosed) notice('MOB già chiuso', `Il MOB premuto alle ${hms(rec.t)} era già registrato ed è stato chiuso: non è stato riaperto.`);
      // Dalle altre pagine si va alla plancia solo con la pressione già salvata (o comunque
      // salvata nel browser, dove la plancia la ritrova e la ritenta).
      // Solo dopo un tocco su MOB in questa pagina e una volta sola per pressione:
      // mai per i tentativi automatici o le pressioni di un'altra pagina.
      const fresh = justPressed.has(rec.id);
      if (fresh && j.first && (j.saved === true || !notStored.has(id))) {
        if (opts.showMob) { if (Number.isFinite(j.mob?.lat)) opts.showMob(j.mob); } else location.href = 'nav.html#mob';
      }
    } catch (err) {
      if (!dismissed.has(rec.id)) store({ ...rec, error: err.name === 'AbortError' ? 'il core non risponde' : err.message === 'Failed to fetch' ? 'core non raggiungibile' : err.message });
    } finally {
      clearTimeout(timer);
      justPressed.delete(rec.id);
      busy.delete(rec.id);
      dismissed.delete(rec.id);
      safeRender();
    }
  }
  // Nuovi tentativi automatici: pressioni di questa pagina e pressioni che il core ha già ricevuto.
  setInterval(() => {
    for (const x of pendings().list) if (autoSend(x) && !x.busy) sendMob(x);
  }, 5000);

  btn.addEventListener('click', () => {
    // Ora e posizione del momento della pressione, poi subito l'invio; suono e disegno dopo.
    const t = Date.now(), perf = mono();
    const rec = { id: newId(), t };
    // La posizione mostrata, con il suo id del core (nav.fix) se c'è: il core ne ricava l'età vera.
    const key = Number.isFinite(vals['nav.fix']?.lat) && ageMs('nav.fix') <= ageMs('nav.position') + 1000 ? 'nav.fix' : 'nav.position';
    const p = vals[key];
    if (p && Number.isFinite(p.lat) && key in at) {
      rec.lat = p.lat; rec.lon = p.lon; rec.fixAgeMs = Math.max(0, Math.round(ageMs(key)));
      if (key === 'nav.fix') rec.fixId = p.id;
      // posizione inventata (prova di rotta o simulatore): il core la segna come simulata
      if (p.sim) rec.posSim = true;
    }
    if (!core) { notice('MOB non disponibile', 'Questo schermo non è collegato al core di bordo.', 'dlg-alarm'); return; }
    mine.set(rec.id, { perf, wall: t });
    local.set(rec.id, rec);
    justPressed.add(rec.id);
    sendMob(rec);
    store(rec);
    try { audio(); tones(SOUNDS.mob.seq); } catch { /* il suono non deve fermare il MOB */ }
    safeRender();
  });

  safeRender();
  // Motivo per non ricaricare la pagina adesso (cambio lingua), o '' se si può.
  // Un MOB non ancora confermato e salvato dal core vive in questa pagina: non si ricarica.
  function reloadBlock() {
    if (!core) return '';
    if (offline()) return 'Il core non risponde: ricaricando la pagina potresti perdere il pulsante MOB e gli allarmi. Riprova quando il core è collegato.';
    if (pendings().list.length) return 'C\'è un MOB non ancora confermato o salvato dal core: aspetta che sia salvato prima di cambiare lingua.';
    const mob = vals['alarm.mob'];
    if (mob && (mob.pending > 0 || (mob.linking || []).length)) return 'C\'è una pressione MOB da decidere: decidi prima di cambiare lingua.';
    return '';
  }
  return { values: vals, reloadBlock };
}
