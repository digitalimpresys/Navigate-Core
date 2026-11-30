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
    // Stato sconosciuto e MOB attivo sono due cose separate: si chiudono separatamente.
    if (mob?.unknown) {
      out.push({ id: 'mob-unknown', sound: 'mob', level: 'mob', title: 'STATO MOB SCONOSCIUTO',
        text: 'il core non riesce a leggere lo stato dell\'uomo a mare salvato prima: controlla a bordo che non ci sia nessuno in acqua, poi chiudi questo avviso',
        btns: [['mute', 'Silenzia'], ['mob-unknown-clear', 'Chiudi stato sconosciuto']] });
    }
    if (mob && Number.isFinite(mob.t) && Array.isArray(mob.ids)) {
      const p = boatPos();
      const hasPt = Number.isFinite(mob.lat);
      const d = hasPt && p ? distBrg(p, mob) : null;
      const min = Math.max(0, Math.floor((Date.now() - mob.t) / 60000));
      let text = `premuto alle ${hms(mob.t)} (${min} min fa)`;
      if (mob.unsaved) text = `<b>NON SALVATO SU DISCO: si perde se il core si riavvia</b> · ${text}`;
      if (mob.sim) text = `<b>DATI SIMULATI: posizione inventata</b> · ${text}`;
      if (Number.isFinite(mob.altLat)) text += ' · <b>posizioni dello schermo e del core diverse</b>: verifica, non impostato come destinazione';
      else if (mob.uncertain) text += ' · <b>ora o posizione incerte</b>: non impostato come destinazione';
      else if (mob.delayMs > 5000) text += ` · inviato ${fmtAge(mob.delayMs)} dopo la pressione, con la posizione del momento della pressione`;
      if (!hasPt) text += ' · <b>POSIZIONE NON DISPONIBILE</b>: annota l\'ora e non perdere di vista la persona';
      else if (d) text += ` · <b>${fmtDist(d.m)}</b> · rotta <b>${String(Math.round(d.brg) % 360).padStart(3, '0')}°</b>`;
      else text += ' · <b>POSIZIONE BARCA NON AGGIORNATA</b>: distanza e rotta non disponibili';
      if (hasPt && mob.fixAgeMs > 120000) text += ` · <b>ultima posizione nota, di ${fmtAge(mob.fixAgeMs)} prima</b>: non è il punto della caduta, non impostata come destinazione`;
      else if (hasPt && mob.fixAgeMs > 10000) text += ` · <b>posizione di ${fmtAge(mob.fixAgeMs)} prima</b>: può non essere il punto della caduta`;
      if (mob.presses > 1) text += ` · <b>${mob.presses} persone segnalate</b>`;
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

  // ---------- MOB premuti ma non ancora salvati dal core ----------
  // Ogni pressione resta sullo schermo finché il core non dice di averla salvata su disco
  // (`saved`). Prima di tutto in memoria (l'allarme c'è anche se il browser non salva niente),
  // poi in localStorage, una chiave per MOB (`nc.mob.<id>`): due schede non si cancellano a
  // vicenda e un dato illeggibile resta lì, con un avviso. Quelli di questa pagina si ritentano
  // da soli ogni 5 s; quelli di altre pagine o sessioni si inviano solo con conferma.
  const PFX = 'nc.mob.', OLD = 'nc.mobPending', ARCHIVE = 'nc.mobArchivio.';
  const local = new Map();          // id → MOB premuti in questa pagina
  const mine = new Map();           // id → { perf, wall } al momento della pressione
  const busy = new Set();
  const notStored = new Set();      // id che il browser non è riuscito a salvare
  const okRec = (r) => r && typeof r.id === 'string' && Number.isFinite(r.t);
  function readStored() {
    const recs = new Map(), bad = [];
    let keys = [];
    try { for (let i = 0; i < localStorage.length; i++) keys.push(localStorage.key(i)); } catch { keys = []; }
    for (const k of keys) {
      if (k !== OLD && !k?.startsWith(PFX)) continue;
      try {
        const v = JSON.parse(localStorage.getItem(k));
        const list = k === OLD ? (Array.isArray(v) ? v : [v]) : [v];   // OLD = formato vecchio (un elenco)
        if (!list.every(okRec)) throw new Error();
        for (const r of list) recs.set(r.id, { ...recs.get(r.id), ...r });
      } catch { bad.push(k); }
    }
    return { recs, bad };
  }
  function store(full) {
    const { id, t, lat, lon, fixAgeMs, ask, state, error } = full;
    const rec = { id, t, lat, lon, fixAgeMs, ask, state, error };
    if (local.has(id)) local.set(id, rec);
    try { localStorage.setItem(PFX + rec.id, JSON.stringify(rec)); notStored.delete(rec.id); } catch { notStored.add(rec.id); }
  }
  function forget(id) {
    local.delete(id); mine.delete(id); notStored.delete(id);
    try { localStorage.removeItem(PFX + id); } catch { /* resta: si ripulisce alla prossima conferma */ }
    // Formato vecchio: si toglie l'elenco solo quando non contiene più niente da inviare.
    try {
      const v = JSON.parse(localStorage.getItem(OLD));
      const rest = (Array.isArray(v) ? v : [v]).filter((r) => okRec(r) && r.id !== id);
      if (rest.length) localStorage.setItem(OLD, JSON.stringify(rest)); else localStorage.removeItem(OLD);
    } catch { /* illeggibile o assente: resta com'è */ }
  }
  function pendings() {
    const { recs, bad } = readStored();
    for (const [id, r] of local) recs.set(id, { ...recs.get(id), ...r });
    const list = [...recs.values()].sort((a, b) => a.t - b.t)
      .map((x) => ({ ...x, fromPrev: !mine.has(x.id), busy: busy.has(x.id), volatile: notStored.has(x.id) }));
    return { list, bad };
  }
  addEventListener('storage', (e) => { if (!e.key || e.key === OLD || e.key.startsWith(PFX)) render(); });

  function pendingAlarm(x) {
    const at = `premuto alle ${hms(x.t)}${Number.isFinite(x.lat) ? '' : ' · posizione non disponibile alla pressione'}`;
    const keep = 'annota l\'ora, non perdere di vista la persona, usa le procedure di bordo';
    let a;
    if (x.ask) {
      a = { title: 'NUOVA PRESSIONE MOB', text: `${at} · c'è già un MOB: è <b>un'altra persona</b> in acqua?`,
        btns: [['mob-other', 'Altra persona'], ['mob-same', 'Stessa persona'], ['mute', 'Silenzia']] };
    } else if (x.state === 'unsaved' && !x.error) {
      a = { title: 'MOB NEL CORE, NON SALVATO SU DISCO', text: `${at} · l'allarme è attivo, ma il core non è riuscito a salvarlo: questo schermo ne tiene una copia e riprova`,
        btns: [['mute', 'Silenzia']] };
    } else {
      a = { title: x.fromPrev ? 'MOB NON CONFERMATO (altra pagina o sessione)' : x.busy ? 'MOB IN INVIO AL CORE…' : 'MOB NON CONFERMATO DAL CORE',
        text: `${at}${x.error ? ` (${esc(x.error)})` : ''}${x.fromPrev ? '' : ' · riprovo ogni 5 s'} · ${keep}`,
        btns: [x.busy ? null : ['mob-retry', x.fromPrev ? 'Invia ora' : 'Riprova'], ['mute', 'Silenzia'], ['mob-local-close', 'Chiudi avviso']].filter(Boolean) };
    }
    if (x.volatile) a.text = `<b>NON SALVATO NEL BROWSER: SI PERDE SE RICARICHI LA PAGINA</b> · ${a.text}`;
    return { id: `mobp-${x.id}`, sound: 'mob', level: 'mob', ...a };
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
        text: 'un MOB premuto prima su questo schermo potrebbe non essere arrivato al core: controlla a bordo', btns: [['mute', 'Silenzia'], ['mob-bad-close', 'Chiudi avviso']] });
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
    if (k === 'mob-unknown-clear') await clearUnknown();
    if (k === 'mob-bad-close' && await confirmBox('Chiudere l\'avviso? I dati illeggibili restano conservati in questo browser, ma nessun MOB verrà inviato.', 'Chiudi avviso')) {
      for (const key of pendings().bad) {
        try { localStorage.setItem(`${ARCHIVE}${Date.now()}-${key}`, localStorage.getItem(key)); localStorage.removeItem(key); } catch { /* resta l'avviso */ }
      }
    }
    const which = id.startsWith('mobp-') ? pendings().list.find((x) => `mobp-${x.id}` === id) : null;
    if (which && k === 'mob-retry' && !which.busy) {
      if (!which.fromPrev || await confirmBox(`Inviare al core il MOB premuto alle ${hms(which.t)}? L'ora sarà segnata come incerta (premuto in un'altra pagina o sessione).`, 'Invia MOB')) {
        await sendMob(which);
      }
    }
    if (which && k === 'mob-other') { const r = { ...which, ask: false }; store(r); await sendMob(r); }
    if (which && k === 'mob-same' && await confirmBox('Stessa persona? Questa pressione si scarta e resta il primo punto MOB.', 'Stessa persona')) forget(which.id);
    if (which && k === 'mob-local-close' && await confirmBox('Chiudere l\'avviso? Questo MOB NON è registrato nel core.', 'Chiudi avviso')) forget(which.id);
    render();
  });
  setInterval(render, 1000);

  async function postCore(path, body) {
    const r = await fetch(`${core.http}${path}`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
    const j = await r.json().catch(() => ({}));
    if (!r.ok || !j.ok) throw Object.assign(new Error(j.error || `errore ${r.status}`), { changed: !!j.changed });
    return j;
  }
  const errText = (err) => esc(err.message === 'Failed to fetch' ? 'il core non risponde' : err.message);

  // Si chiude solo il MOB visto sullo schermo (le sue pressioni): se nel frattempo è arrivata
  // un'altra persona, il core rifiuta e l'allarme resta.
  async function clearMob() {
    const mob = vals['alarm.mob'];
    if (!mob || !Array.isArray(mob.ids)) return;
    const n = mob.presses || 1;
    if (!(await confirmBox(`Chiudere l'allarme uomo a mare${n > 1 ? ` (${n} persone segnalate)` : ''}? I punti MOB vengono tolti. Fallo solo quando ${n > 1 ? 'tutte le persone sono' : 'la persona è'} a bordo o la situazione è risolta.`, 'Chiudi MOB'))) return;
    try {
      const j = await postCore('/api/v1/mob/clear', { ids: mob.ids });
      if (j.waypointError) notice('MOB chiuso', `L'allarme è chiuso, ma il waypoint MOB non è stato tolto (${esc(j.waypointError)}). Toglilo da Rotte.`);
    } catch (err) {
      notice('MOB NON CHIUSO', err.changed ? 'Nel frattempo è stata segnalata un\'altra persona in acqua. L\'allarme resta attivo: controlla e chiudi di nuovo.'
        : `Il core non ha chiuso l'allarme: ${errText(err)}. L'allarme resta attivo.`, 'dlg-alarm');
    }
  }

  async function clearUnknown() {
    if (!(await confirmBox('Chiudere lo stato MOB sconosciuto? Fallo solo dopo aver controllato che non ci sia nessuno in acqua. Un MOB attivo resta attivo.', 'Chiudi'))) return;
    try { await postCore('/api/v1/mob/clear', { unknown: true }); } catch (err) {
      notice('NON CHIUSO', `Il core non ha chiuso lo stato sconosciuto: ${errText(err)}.`, 'dlg-alarm');
    }
  }

  // ---------- Pulsante MOB ----------
  // Ogni pressione ha un id: se la rete cade e si riprova, il core non crea un punto in più.
  const newId = () => (crypto.randomUUID ? crypto.randomUUID() : `${Date.now()}-${Math.random().toString(36).slice(2, 12)}`);
  async function sendMob(rec) {
    if (busy.has(rec.id)) return;
    busy.add(rec.id); render();
    const ctl = new AbortController();
    const timer = setTimeout(() => ctl.abort(), 4000);
    // Quanto prima dell'invio è stata premuta: orologio monotono della pagina. Se non concorda
    // con l'ora di sistema (schermo sospeso, timer fermo) o la pressione è di un'altra pagina,
    // l'ora è incerta. La posizione è sempre quella vista alla pressione.
    const own = mine.get(rec.id);
    const dp = own ? performance.now() - own.perf : null, dw = Date.now() - (own ? own.wall : rec.t);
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
      if (j.saved === true) forget(rec.id);
      else store({ ...rec, state: 'unsaved', error: null });
      if (j.closed) notice('MOB già chiuso', `Il MOB premuto alle ${hms(rec.t)} era già registrato ed è stato chiuso: non è stato riaperto.`);
      if (j.waypointError) notice('MOB registrato', `L'allarme è attivo, ma il punto non è stato aggiunto ai waypoint (${esc(j.waypointError)}).`, 'dlg-alarm');
      if (j.first) {
        if (opts.showMob) { if (Number.isFinite(j.mob?.lat)) opts.showMob(j.mob); } else location.href = 'nav.html#mob';
      }
    } catch (err) {
      store({ ...rec, state: null, error: err.name === 'AbortError' ? 'il core non risponde' : err.message === 'Failed to fetch' ? 'core non raggiungibile' : err.message });
    } finally {
      clearTimeout(timer);
      busy.delete(rec.id);
      render();
    }
  }
  // I MOB di questa pagina non ancora salvati dal core si ritentano da soli.
  setInterval(() => {
    for (const x of pendings().list) if (!x.fromPrev && !x.ask && !x.busy) sendMob(x);
  }, 5000);

  btn.addEventListener('click', () => {
    audio();
    // Ora e posizione del momento della pressione, prese e tenute subito (prima di ogni domanda).
    const t = Date.now(), perf = performance.now();
    const p = vals['nav.position'];
    const rec = { id: newId(), t };
    if (p && Number.isFinite(p.lat) && at['nav.position']) {
      rec.lat = p.lat; rec.lon = p.lon; rec.fixAgeMs = Math.max(0, t - at['nav.position']);
    }
    if (!core) { notice('MOB non disponibile', 'Questo schermo non è collegato al core di bordo.', 'dlg-alarm'); return; }
    // C'è già un MOB (attivo nel core o in attesa qui): si chiede se è un'altra persona. Fino
    // alla risposta la pressione resta, con il suo allarme.
    const mob = vals['alarm.mob'];
    if ((mob && Number.isFinite(mob.t)) || pendings().list.length) rec.ask = true;
    mine.set(rec.id, { perf, wall: t });
    local.set(rec.id, rec);
    store(rec);
    tones(SOUNDS.mob.seq);
    render();
    if (!rec.ask) sendMob(rec);
  });

  render();
  return { values: vals };
}
