// Sicurezza su ogni pagina (plancia, pagina iniziale, pannello): pulsante MOB sempre visibile e
// barra degli allarmi con suono. Ha un suo collegamento al core, separato dal resto della pagina,
// così funziona ovunque. Gli allarmi li decide il core (alarm.mob, alarm.anchor, lora.alarm).
//
// - Se il core non risponde più, l'ultimo stato resta sullo schermo con "CORE SCOLLEGATO" e un
//   suono: un allarme non sparisce solo perché manca il collegamento.
// - "Silenzia" toglie il suono per due minuti su questo schermo; l'allarme resta.
// - Se il browser blocca il suono (nessun tocco dopo l'avvio) lo si dice.

import { confirmBox, notice } from './dialogs.js';

const D2R = Math.PI / 180;
const SILENCE_MS = 120000;
const STALE_MS = 5000;       // senza notizie dal core per più di così: scollegato
const esc = (t) => String(t).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);
const PATHS = ['alarm.*', 'lora.alarm', 'nav.position', 'anchor.state'];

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
  offline: { every: 6000, seq: [[600, 0.4], [0, 0.2], [450, 0.6]] },
};

function distBrg(a, b) {
  const p1 = a.lat * D2R, p2 = b.lat * D2R, dl = (b.lon - a.lon) * D2R;
  const h = Math.sin((p2 - p1) / 2) ** 2 + Math.cos(p1) * Math.cos(p2) * Math.sin(dl / 2) ** 2;
  const m = 2 * 6371000 * Math.asin(Math.sqrt(h));
  const brg = (Math.atan2(Math.sin(dl) * Math.cos(p2), Math.cos(p1) * Math.sin(p2) - Math.sin(p1) * Math.cos(p2) * Math.cos(dl)) / D2R + 360) % 360;
  return { m, brg };
}
const fmtDist = (m) => (m < 1000 ? `${Math.round(m)} m` : `${(m / 1852).toFixed(2).replace('.', ',')} NM`);
const fmtAge = (ms) => (ms < 60000 ? `${Math.round(ms / 1000)} s` : `${Math.round(ms / 60000)} min`);
const hms = (t) => new Date(t).toLocaleTimeString('it-IT');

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
  let bar = document.getElementById('alarm-bar');
  if (!bar) {
    bar = document.createElement('div');
    bar.id = 'alarm-bar'; bar.className = 'alarm-bar'; bar.hidden = true;
    header.after(bar);
  }

  // ---------- Stato dal core ----------
  const vals = {}, at = {};
  let lastMsg = 0, connected = false, everConnected = false;
  function apply(msg) {
    if (msg.type === 'snapshot') for (const k of Object.keys(vals)) delete vals[k];
    const now = Date.now();
    for (const [k, v] of Object.entries(msg.values || {})) { vals[k] = v; at[k] = now; }
    lastMsg = now;
    render();
  }
  // Posizione della barca solo se aggiornata (e con il core collegato).
  const boatPos = () => {
    const p = vals['nav.position'];
    return p && Number.isFinite(p.lat) && Date.now() - (at['nav.position'] || 0) <= STALE_MS && !offline() ? p : null;
  };
  if (core) {
    let retry = 1000;
    const open = () => {
      const ws = new WebSocket(core.ws);
      ws.onopen = () => { retry = 1000; connected = true; everConnected = true; ws.send(JSON.stringify({ type: 'subscribe', paths: PATHS })); };
      ws.onmessage = (ev) => { try { apply(JSON.parse(ev.data)); } catch { /* ignorato */ } };
      ws.onclose = () => { connected = false; setTimeout(open, retry); retry = Math.min(retry * 2, 10000); render(); };
    };
    open();
  }
  const started = Date.now();
  const offline = () => core && (!connected || Date.now() - lastMsg > STALE_MS) && (everConnected || Date.now() - started > 8000);

  // ---------- Allarmi ----------
  const silenced = {}, lastSound = {}, seen = {};

  function active() {
    const out = [];
    const mob = vals['alarm.mob'];
    if (mob?.unknown) {
      out.push({ id: 'mob', level: 'mob', title: 'STATO MOB SCONOSCIUTO',
        text: 'il core non riesce a leggere lo stato dell\'uomo a mare salvato: controlla a bordo, poi chiudi', btns: [['mute', 'Silenzia'], ['mob-clear', 'Chiudi MOB']] });
    } else if (mob) {
      const p = boatPos();
      const hasPt = Number.isFinite(mob.lat);
      const d = hasPt && p ? distBrg(p, mob) : null;
      const min = Math.max(0, Math.floor((Date.now() - mob.t) / 60000));
      let text = `premuto alle ${hms(mob.t)} (${min} min fa)`;
      if (mob.unsaved) text = `<b>NON SALVATO SU DISCO: si perde se il core si riavvia</b> · ${text}`;
      if (mob.uncertain) text += ' · <b>ora e posizione incerte</b> (richiesta arrivata molto in ritardo)';
      else if (mob.delayMs > 5000) text += ` · registrato ${fmtAge(mob.delayMs)} dopo la pressione, con la posizione del momento della pressione`;
      if (!hasPt) text += ' · <b>POSIZIONE NON DISPONIBILE</b>: annota l\'ora e non perdere di vista la persona';
      else if (d) text += ` · <b>${fmtDist(d.m)}</b> · rotta <b>${String(Math.round(d.brg) % 360).padStart(3, '0')}°</b>`;
      else text += ' · <b>POSIZIONE BARCA NON AGGIORNATA</b>: distanza e rotta non disponibili';
      if (hasPt && mob.fixAgeMs > 120000) text += ` · <b>ultima posizione nota, di ${fmtAge(mob.fixAgeMs)} prima</b>: non è il punto della caduta, non impostata come destinazione`;
      else if (hasPt && mob.fixAgeMs > 10000) text += ` · <b>posizione di ${fmtAge(mob.fixAgeMs)} prima</b>: può non essere il punto della caduta`;
      if (mob.presses > 1) text += ` · ${mob.presses - 1} punt${mob.presses > 2 ? 'i' : 'o'} in più`;
      out.push({ id: 'mob', level: 'mob', title: 'UOMO A MARE', text, btns: [hasPt ? ['show', 'Mostra'] : null, ['mute', 'Silenzia'], ['mob-clear', 'Chiudi MOB']].filter(Boolean) });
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
    if (col) out.push({ id: 'collision', level: 'bad', title: 'RISCHIO COLLISIONE', text: esc(col), btns: [['mute', 'Silenzia']] });
    return out;
  }

  // MOB premuti ma non confermati dal core: TUTTI conservati (localStorage, elenco condiviso
  // fra pagine e schede), ognuno tolto solo quando il core conferma quel MOB o quando chi è a
  // bordo chiude il suo avviso. Quelli di questa pagina si ritentano col tasto MOB; quelli di
  // altre pagine o sessioni si inviano solo con conferma (l'ora non è verificabile).
  const KEY = 'nc.mobPending';
  const mine = new Map();   // id → { perf } : pressioni fatte in questa pagina
  const readStore = () => { try { const v = JSON.parse(localStorage.getItem(KEY) || '[]'); return Array.isArray(v) ? v : v ? [v] : []; } catch { return []; } };
  const writeStore = (list) => { try { if (list.length) localStorage.setItem(KEY, JSON.stringify(list)); else localStorage.removeItem(KEY); } catch { /* ignorato */ } };
  const addPending = (req) => { const l = readStore().filter((x) => x.id !== req.id); l.push(req); writeStore(l); };
  const updatePending = (req) => { const l = readStore(); const i = l.findIndex((x) => x.id === req.id); if (i >= 0) { l[i] = { ...l[i], error: req.error }; writeStore(l); } };
  const dropPending = (id) => writeStore(readStore().filter((x) => x.id !== id));
  const busy = new Set();
  const pendings = () => readStore().map((x) => ({ ...x, fromPrev: !mine.has(x.id), busy: busy.has(x.id) }));
  addEventListener('storage', (e) => { if (e.key === KEY) render(); });

  function render() {
    const now = Date.now();
    const off = offline();
    // Anche a core scollegato si ricalcola: distanza e rotta spariscono (posizione non aggiornata).
    const shown = active();
    const list = [...shown];
    for (const pending of pendings().reverse()) {
      const title = pending.fromPrev ? 'MOB NON CONFERMATO (altra pagina o sessione)' : pending.busy && !pending.error ? 'MOB IN INVIO AL CORE…' : 'MOB NON CONFERMATO DAL CORE';
      list.unshift({ id: `mobp-${pending.id}`, sound: 'mob', level: 'mob', title,
        text: `premuto alle ${hms(pending.t)}${pending.error ? ` (${esc(pending.error)})` : ''}${Number.isFinite(pending.lat) ? '' : ' · posizione non disponibile alla pressione'} · annota l'ora, non perdere di vista la persona, usa le procedure di bordo`,
        btns: [pending.busy ? null : ['mob-retry', pending.fromPrev ? 'Invia ora' : 'Riprova'], ['mute', 'Silenzia'], ['mob-local-close', 'Chiudi avviso']].filter(Boolean) });
    }
    if (off) {
      list.unshift({ id: 'offline', level: 'offline', title: 'CORE SCOLLEGATO',
        text: shown.length ? 'gli allarmi qui sotto sono l\'ultimo stato noto, non aggiornato' : 'stato di MOB, ancora e collisione non aggiornato', btns: [['mute', 'Silenzia']] });
    }
    if (list.length && audioBlocked()) {
      list.push({ id: 'sound', level: 'info', title: 'SUONO BLOCCATO', text: 'tocca lo schermo per attivare il suono degli allarmi', btns: [['sound', 'Attiva suono']] });
    }
    bar.hidden = !list.length;
    bar.innerHTML = list.map((a) => {
      const muted = silenced[a.id] > now;
      const stale = off && a.id !== 'offline' && a.id !== 'sound';
      return `<div class="alarm alarm-${a.level}${stale ? ' alarm-stale' : ''}" data-id="${a.id}">
        <div class="alarm-text"><span class="alarm-title">${a.title}</span> ${a.text}${stale ? ' <span class="alarm-muted">· non aggiornato</span>' : ''}${muted ? ' <span class="alarm-muted">· suono silenziato</span>' : ''}</div>
        <div class="alarm-btns">${a.btns.filter(([k]) => !(k === 'mute' && muted)).map(([k, l]) => `<button class="set-btn" data-alarm="${k}">${l}</button>`).join('')}</div>
      </div>`;
    }).join('');
    document.body.classList.toggle('mob-active', list.some((a) => a.id === 'mob'));
    for (const a of list) {
      const s = SOUNDS[a.sound || a.id];
      if (!s) continue;
      if (!seen[a.id]) { seen[a.id] = true; lastSound[a.id] = 0; }
      if (silenced[a.id] > now || now - (lastSound[a.id] || 0) < s.every) continue;
      lastSound[a.id] = now;
      tones(s.seq);
    }
    for (const id of Object.keys(seen)) if (!list.some((a) => a.id === id)) { delete seen[id]; delete silenced[id]; }
  }

  bar.addEventListener('click', async (e) => {
    const b = e.target.closest('[data-alarm]');
    if (!b) return;
    const id = b.closest('[data-id]').dataset.id;
    const k = b.dataset.alarm;
    if (k === 'mute') silenced[id] = Date.now() + SILENCE_MS;
    if (k === 'sound') audio();
    if (k === 'show') { if (opts.showMob) opts.showMob(vals['alarm.mob']); else location.href = 'nav.html#mob'; }
    if (k === 'anchor') { if (opts.openApp) opts.openApp('anchor'); else location.href = 'nav.html?app=anchor'; }
    if (k === 'mob-clear') await clearMob();
    const which = id.startsWith('mobp-') ? pendings().find((x) => `mobp-${x.id}` === id) : null;
    if (k === 'mob-retry' && which && !which.busy) {
      if (!which.fromPrev || await confirmBox(`Inviare al core il MOB premuto alle ${hms(which.t)}? Ora e posizione saranno segnate come incerte (premuto in un'altra pagina o sessione).`, 'Invia MOB')) {
        await sendMob(which);
      }
    }
    if (k === 'mob-local-close' && which && await confirmBox('Chiudere l\'avviso? Questo MOB NON è registrato nel core.', 'Chiudi avviso')) dropPending(which.id);
    render();
  });
  setInterval(render, 1000);

  async function clearMob() {
    if (!(await confirmBox('Chiudere l\'allarme uomo a mare? Il punto MOB viene tolto. Fallo solo quando la persona è a bordo o la situazione è risolta.', 'Chiudi MOB'))) return;
    try {
      const r = await fetch(`${core.http}/api/v1/mob/clear`, { method: 'POST' });
      const j = await r.json().catch(() => ({}));
      if (!r.ok || !j.ok) throw new Error(j.error || `errore ${r.status}`);
      if (j.waypointError) notice('MOB chiuso', `L'allarme è chiuso, ma il waypoint MOB non è stato tolto (${esc(j.waypointError)}). Toglilo da Rotte.`);
    } catch (err) {
      notice('MOB NON CHIUSO', `Il core non ha chiuso l'allarme: ${esc(err.message === 'Failed to fetch' ? 'non risponde' : err.message)}. L'allarme resta attivo.`, 'dlg-alarm');
    }
  }

  // ---------- Pulsante MOB ----------
  // Ogni pressione ha un id: se la rete cade e si riprova, il core non crea un punto in più.
  const newId = () => (crypto.randomUUID ? crypto.randomUUID() : `${Date.now()}-${Math.random().toString(36).slice(2)}`);
  async function sendMob(req) {
    busy.add(req.id); render();
    const ctl = new AbortController();
    const timer = setTimeout(() => ctl.abort(), 4000);
    const own = mine.get(req.id);
    try {
      const r = await fetch(`${core.http}/api/v1/mob`, {
        method: 'POST', headers: { 'Content-Type': 'application/json' }, signal: ctl.signal,
        // Ciò che si sapeva al momento della pressione: un nuovo tentativo non cambia il punto.
        // Nella stessa pagina il ritardo si misura con l'orologio monotono; altrimenti è incerto.
        body: JSON.stringify({
          id: req.id, name: `MOB ${new Date(req.t).toLocaleTimeString('it-IT', { hour: '2-digit', minute: '2-digit' })}`,
          pressedAgoMs: Math.round(own ? performance.now() - own.perf : Date.now() - req.t), clockUnverified: !own,
          lat: req.lat ?? null, lon: req.lon ?? null, fixAgeMs: req.fixAgeMs ?? null,
        }),
      });
      const j = await r.json().catch(() => ({}));
      if (!r.ok || !j.ok) throw new Error(j.error || `errore ${r.status}`);
      dropPending(req.id);
      if (j.closed) notice('MOB già chiuso', `Il MOB premuto alle ${hms(req.t)} era già registrato ed è stato chiuso: non è stato riaperto.`);
      if (j.waypointError) notice('MOB registrato', `L'allarme è attivo, ma il punto non è stato aggiunto ai waypoint (${esc(j.waypointError)}).`, 'dlg-alarm');
      if (j.first) {
        if (opts.showMob) { if (Number.isFinite(j.mob?.lat)) opts.showMob(j.mob); } else location.href = 'nav.html#mob';
      }
    } catch (err) {
      req.error = err.name === 'AbortError' ? 'il core non risponde' : err.message === 'Failed to fetch' ? 'core non raggiungibile' : err.message;
      updatePending(req);
    } finally {
      clearTimeout(timer);
      busy.delete(req.id);
      render();
    }
  }

  btn.addEventListener('click', async () => {
    audio();
    // Ora e posizione del momento della pressione, prese subito (prima di ogni finestra).
    const t = Date.now(), perf = performance.now();
    const p = vals['nav.position'];
    const req = { id: newId(), t };
    if (p && Number.isFinite(p.lat) && at['nav.position']) {
      req.lat = p.lat; req.lon = p.lon; req.fixAgeMs = Math.max(0, t - at['nav.position']);
    }
    if (!core) { notice('MOB non disponibile', 'Questo schermo non è collegato al core di bordo.', 'dlg-alarm'); return; }
    // Già un MOB di questa pagina in attesa: si ritenta quello (stesso id, stessi dati).
    const waiting = pendings().find((x) => !x.fromPrev);
    if (waiting) { if (!waiting.busy) await sendMob(waiting); return; }
    if (vals['alarm.mob'] && !vals['alarm.mob'].unknown && !offline()
      && !(await confirmBox('MOB già attivo. Segnalare un\'ALTRA persona in acqua? Il primo punto resta quello da raggiungere.', 'Altra persona'))) return;
    mine.set(req.id, { perf });
    addPending(req);
    tones(SOUNDS.mob.seq);
    await sendMob(req);
  });

  render();
  return { values: vals };
}
