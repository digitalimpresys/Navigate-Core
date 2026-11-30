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
  // Tempi con l'orologio monotono della pagina: un cambio dell'ora di sistema non li falsa.
  const mono = () => performance.now();
  const vals = {}, at = {};
  let lastMsg = 0, connected = false, everConnected = false;
  function apply(msg) {
    if (msg.type === 'snapshot') for (const k of Object.keys(vals)) delete vals[k];
    const now = mono();
    for (const [k, v] of Object.entries(msg.values || {})) { vals[k] = v; at[k] = now; }
    lastMsg = now;
    render();
  }
  // Posizione della barca solo se aggiornata (e con il core collegato).
  const boatPos = () => {
    const p = vals['nav.position'];
    return p && Number.isFinite(p.lat) && mono() - (at['nav.position'] ?? -Infinity) <= STALE_MS && !offline() ? p : null;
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
  const started = mono();
  const offline = () => core && (!connected || mono() - lastMsg > STALE_MS) && (everConnected || mono() - started > 8000);

  // ---------- Allarmi ----------
  const silenced = {}, lastSound = {}, seen = {};

  function active() {
    const out = [];
    const mob = vals['alarm.mob'];
    // Stato sconosciuto e MOB in corso sono due cose separate: si chiudono separatamente.
    if (mob?.unknown) {
      out.push({ id: 'mob-unknown', sound: 'mob', level: 'mob', title: 'STATO MOB SCONOSCIUTO',
        text: 'il core non riesce a leggere una parte del registro dell\'uomo a mare: controlla a bordo che non ci sia nessuno in acqua, poi conferma',
        btns: [['mute', 'Silenzia'], ['mob-unknown-clear', 'Confermato: nessuno in acqua']] });
    }
    if (mob && Number.isFinite(mob.t) && Array.isArray(mob.ids)) {
      const p = boatPos();
      const hasPt = Number.isFinite(mob.lat);
      const d = hasPt && p ? distBrg(p, mob) : null;
      const min = Math.max(0, Math.floor((Date.now() - mob.t) / 60000));
      let text = `premuto alle ${hms(mob.t)} (${min} min fa)`;
      if (mob.unsaved) text = `<b>NON SALVATO SU DISCO: si perde se il core si riavvia</b> · ${text}`;
      if (mob.sim) text = `<b>DATI SIMULATI: posizione inventata</b> · ${text}`;
      if (mob.uncertain) text += ` · <b>ora, età o posizione non verificate</b>${Number.isFinite(mob.altLat) ? ' (posizioni di schermo e core diverse, tenute entrambe)' : ''}: non impostato come destinazione`;
      else if (mob.delayMs > 5000) text += ` · inviato ${fmtAge(mob.delayMs)} dopo la pressione, con la posizione del momento della pressione`;
      if (!hasPt) text += ' · <b>POSIZIONE NON DISPONIBILE</b>: annota l\'ora e non perdere di vista la persona';
      else if (d) text += ` · <b>${fmtDist(d.m)}</b> · rotta <b>${String(Math.round(d.brg) % 360).padStart(3, '0')}°</b>`;
      else text += ' · <b>POSIZIONE BARCA NON AGGIORNATA</b>: distanza e rotta non disponibili';
      if (hasPt && mob.fixAgeMs > 120000) text += ` · <b>ultima posizione nota, di ${fmtAge(mob.fixAgeMs)} prima</b>: non è il punto della caduta`;
      else if (hasPt && mob.fixAgeMs > 10000) text += ` · <b>posizione di ${fmtAge(mob.fixAgeMs)} prima</b>: può non essere il punto della caduta`;
      if (mob.persons > 1) text += ` · <b>${mob.persons} persone in acqua</b>`;
      out.push({ id: 'mob', level: 'mob', title: 'UOMO A MARE', text, btns: [hasPt ? ['show', 'Mostra'] : null, ['mute', 'Silenzia'], ['mob-clear', 'Chiudi MOB']].filter(Boolean) });
      // Pressioni successive da decidere: ognuna è già registrata nel core (non si perde).
      for (const o of mob.others || []) {
        if (o.person !== 'pending') continue;
        out.push({ id: `mobq-${o.id}`, sound: 'mob', level: 'mob', title: 'NUOVA PRESSIONE MOB',
          text: `alle ${hms(o.t)} · è <b>un'altra persona</b> in acqua? (la pressione resta registrata in ogni caso)`,
          btns: [['mob-other', 'Altra persona'], ['mob-same', 'Stessa persona'], ['mute', 'Silenzia']] });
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
    if (col) out.push({ id: 'collision', level: 'bad', title: 'RISCHIO COLLISIONE', text: esc(col), btns: [['mute', 'Silenzia']] });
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
    const { id, t, lat, lon, fixAgeMs, state, error } = full;
    const rec = { id, t, lat, lon, fixAgeMs, state, error };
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

  function pendingAlarm(x) {
    const at = `premuto alle ${hms(x.t)}${Number.isFinite(x.lat) ? '' : ' · posizione non disponibile alla pressione'}`;
    const keep = 'annota l\'ora, non perdere di vista la persona, usa le procedure di bordo';
    const auto = !x.fromPrev || x.state === 'unsaved';
    let title, text;
    if (x.state === 'unsaved' && !x.error) {
      title = 'MOB RICEVUTO DAL CORE MA NON SALVATO';
      text = `${at} · il core non è riuscito a salvarlo su disco: se il core si riavvia si perde · questo schermo ne tiene una copia e riprova ogni 5 s`;
    } else {
      title = x.busy ? 'MOB IN INVIO AL CORE…' : x.fromPrev && !auto ? 'MOB NON INVIATO (altra pagina o sessione)' : 'MOB NON CONFERMATO DAL CORE';
      text = `${at}${x.error ? ` (${esc(x.error)})` : ''}${auto ? ' · riprovo ogni 5 s' : ''} · ${keep}`;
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
        text: shown.length ? 'gli allarmi qui sotto sono l\'ultimo stato noto, non aggiornato' : 'stato di MOB, ancora e collisione non aggiornato', btns: [['mute', 'Silenzia']] });
    }
    if (list.length && audioBlocked()) {
      list.push({ id: 'sound', level: 'info', title: 'SUONO BLOCCATO', text: 'tocca lo schermo per attivare il suono degli allarmi', btns: [['sound', 'Attiva suono']] });
    }
    bar.hidden = !list.length;
    bar.innerHTML = list.map((a) => {
      const muted = silenced[a.id] > now;
      const stale = off && a.id !== 'offline' && a.id !== 'sound' && !a.id.startsWith('mobp-') && a.id !== 'mob-bad';
      return `<div class="alarm alarm-${a.level}${stale ? ' alarm-stale' : ''}" data-id="${esc(a.id)}">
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
      try { tones(s.seq); } catch { /* il suono non deve fermare il resto */ }
    }
    for (const id of Object.keys(seen)) if (!list.some((a) => a.id === id)) { delete seen[id]; delete silenced[id]; }
  }
  const safeRender = () => { try { render(); } catch (e) { console.error(e); } };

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
    if (k === 'mob-unknown-clear') await clearUnknown();
    if (id.startsWith('mobq-') && (k === 'mob-other' || k === 'mob-same')) await linkPress(id.slice(5), k === 'mob-same');
    if (k === 'mob-bad-close' && await confirmBox('Chiudere l\'avviso? I dati illeggibili restano conservati in questo browser, ma nessun MOB verrà inviato.', 'Chiudi avviso')) {
      for (const key of pendings().bad) {
        if (key && lsSet(`${ARCHIVE}${Date.now()}-${key}`, lsGet(key))) lsDel(key);
      }
    }
    const which = id.startsWith('mobp-') ? pendings().list.find((x) => `mobp-${x.id}` === id) : null;
    if (which && k === 'mob-retry' && !which.busy) {
      if (!which.fromPrev || which.state === 'unsaved' || await confirmBox(`Inviare al core il MOB premuto alle ${hms(which.t)}? L'ora sarà segnata come non verificata (premuto in un'altra pagina o sessione).`, 'Invia MOB')) {
        await sendMob(which);
      }
    }
    if (which && k === 'mob-local-close' && await confirmBox('Chiudere l\'avviso? Questo MOB NON risulta salvato nel core. Se il core lo conferma più tardi, l\'allarme MOB comparirà comunque.', 'Chiudi avviso')) {
      if (busy.has(which.id)) dismissed.add(which.id);
      forget(which.id);
    }
    safeRender();
  });
  setInterval(safeRender, 1000);

  async function postCore(path, body) {
    const r = await fetch(`${core.http}${path}`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
    const j = await r.json().catch(() => ({}));
    if (!r.ok || !j.ok) throw Object.assign(new Error(j.error || `errore ${r.status}`), { changed: !!j.changed });
    return j;
  }
  const errText = (err) => esc(err.message === 'Failed to fetch' ? 'il core non risponde' : err.message);

  async function linkPress(id, same) {
    const mob = vals['alarm.mob'];
    if (!mob) return;
    if (same && !(await confirmBox('Stessa persona? La pressione resta registrata, ma non conta come un\'altra persona in acqua.', 'Stessa persona'))) return;
    try { await postCore('/api/v1/mob/link', same ? { id, same: mob.id } : { id, other: true }); } catch (err) {
      notice('NON REGISTRATO', `Il core non ha registrato la scelta: ${errText(err)}. La pressione resta da decidere.`, 'dlg-alarm');
    }
  }

  // Si chiude solo il MOB visto sullo schermo (tutte le sue pressioni): se nel frattempo ne è
  // arrivata un'altra, il core rifiuta e l'allarme resta.
  async function clearMob() {
    const mob = vals['alarm.mob'];
    if (!mob || !Array.isArray(mob.ids)) return;
    const n = mob.persons || 1;
    if (!(await confirmBox(`Chiudere l'allarme uomo a mare${n > 1 ? ` (${n} persone)` : ''}? I punti MOB vengono tolti dalla carta. Fallo solo quando ${n > 1 ? 'tutte le persone sono' : 'la persona è'} a bordo o la situazione è risolta.`, 'Chiudi MOB'))) return;
    try {
      const j = await postCore('/api/v1/mob/clear', { ids: mob.ids });
      if (j.waypointError) notice('MOB chiuso', `L'allarme è chiuso, ma il waypoint MOB non è stato tolto (${esc(j.waypointError)}). Toglilo da Rotte.`);
    } catch (err) {
      notice('MOB NON CHIUSO', err.changed ? 'Nel frattempo è stata segnalata un\'altra pressione MOB. L\'allarme resta attivo: controlla e chiudi di nuovo.'
        : `Il core non ha chiuso l'allarme: ${errText(err)}. L'allarme resta attivo.`, 'dlg-alarm');
    }
  }

  async function clearUnknown() {
    if (!(await confirmBox('Confermare che non c\'è nessuno in acqua? L\'avviso di stato sconosciuto si chiude; un MOB in corso resta attivo.', 'Confermo'))) return;
    try {
      const j = await postCore('/api/v1/mob/clear', { unknown: true });
      if (j.unknown) notice('STATO MOB', 'Il core ha riletto il registro e ha trovato altre righe illeggibili: controlla e conferma di nuovo.', 'dlg-alarm');
    } catch (err) {
      notice('NON CONFERMATO', `Il core non ha registrato la conferma: ${errText(err)}.`, 'dlg-alarm');
    }
  }

  // ---------- Pulsante MOB ----------
  // Ogni pressione ha un id: se la rete cade e si riprova, il core non crea un punto in più.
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
    try {
      const r = await fetch(`${core.http}/api/v1/mob`, {
        method: 'POST', headers: { 'Content-Type': 'application/json' }, signal: ctl.signal, keepalive: true,
        body: JSON.stringify({
          id: rec.id, name: `MOB ${new Date(rec.t).toLocaleTimeString('it-IT', { hour: '2-digit', minute: '2-digit' })}`,
          pressedAgoMs: Math.round(unverified ? Math.max(dw, dp ?? 0) : dp), clockUnverified: unverified,
          lat: rec.lat ?? null, lon: rec.lon ?? null, fixAgeMs: rec.fixAgeMs ?? null,
        }),
      });
      const j = await r.json().catch(() => ({}));
      if (!r.ok || !j.ok) throw new Error(j.error || `errore ${r.status}`);
      // Il core ha sostituito un id non valido: si continua con il suo.
      const id = typeof j.id === 'string' && j.id ? j.id : rec.id;
      if (j.saved === true) { forget(rec.id); if (id !== rec.id) forget(id); }
      else if (!dismissed.has(rec.id)) {
        if (id !== rec.id) { const own2 = mine.get(rec.id); forget(rec.id); if (own2) { mine.set(id, own2); local.set(id, {}); } }
        store({ ...rec, id, state: 'unsaved', error: null });
      }
      if (j.closed) notice('MOB già chiuso', `Il MOB premuto alle ${hms(rec.t)} era già registrato ed è stato chiuso: non è stato riaperto.`);
      if (j.waypointError) notice('MOB registrato', `L'allarme è attivo, ma il punto non è stato aggiunto ai waypoint (${esc(j.waypointError)}).`, 'dlg-alarm');
      // Dalle altre pagine si va alla plancia solo con la pressione già salvata (o comunque
      // salvata nel browser, dove la plancia la ritrova e la ritenta).
      if (j.first && (j.saved === true || !notStored.has(id))) {
        if (opts.showMob) { if (Number.isFinite(j.mob?.lat)) opts.showMob(j.mob); } else location.href = 'nav.html#mob';
      }
    } catch (err) {
      if (!dismissed.has(rec.id)) store({ ...rec, error: err.name === 'AbortError' ? 'il core non risponde' : err.message === 'Failed to fetch' ? 'core non raggiungibile' : err.message });
    } finally {
      clearTimeout(timer);
      busy.delete(rec.id);
      dismissed.delete(rec.id);
      safeRender();
    }
  }
  // Nuovi tentativi automatici: pressioni di questa pagina e pressioni che il core ha già ricevuto.
  setInterval(() => {
    for (const x of pendings().list) if ((!x.fromPrev || x.state === 'unsaved') && !x.busy) sendMob(x);
  }, 5000);

  btn.addEventListener('click', () => {
    // Ora e posizione del momento della pressione, poi subito l'invio; suono e disegno dopo.
    const t = Date.now(), perf = mono();
    const p = vals['nav.position'];
    const rec = { id: newId(), t };
    if (p && Number.isFinite(p.lat) && Number.isFinite(at['nav.position'])) {
      rec.lat = p.lat; rec.lon = p.lon; rec.fixAgeMs = Math.max(0, Math.round(perf - at['nav.position']));
    }
    if (!core) { notice('MOB non disponibile', 'Questo schermo non è collegato al core di bordo.', 'dlg-alarm'); return; }
    mine.set(rec.id, { perf, wall: t });
    local.set(rec.id, rec);
    sendMob(rec);
    store(rec);
    try { audio(); tones(SOUNDS.mob.seq); } catch { /* il suono non deve fermare il MOB */ }
    safeRender();
  });

  safeRender();
  return { values: vals };
}
