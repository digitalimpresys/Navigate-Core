// Vista "Barche": le barche Navigate vicine (via LoRa) e la chat con loro. I messaggi li tiene il
// core (/api/messages, lo stesso formato dei nodi ESP32): qui si leggono e si scrivono.

import * as store from './store.js';
import { keep, lang, t } from './i18n.js';
import { loraQuiet } from './safety.js';
import { extAge, extName, extState, onExternal } from './external.js';

const $ = (s, el = document) => el.querySelector(s);
const esc = (t) => String(t).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);
const D2R = Math.PI / 180;
const ALL = 'ALL';
const EXT = 'EXT'; // rete esterna (Meshtastic…): una sola conversazione, di sola lettura
const STATUS = { 1: 'in invio…', 2: 'inviato', 3: 'consegnato', 4: 'letto', 5: 'nessuna conferma' };
const hex = (id) => (id >>> 0).toString(16).toUpperCase().padStart(8, '0');

function distBrg(a, b) {
  const p1 = a.lat * D2R, p2 = b.lat * D2R, dl = (b.lon - a.lon) * D2R;
  const h = Math.sin((p2 - p1) / 2) ** 2 + Math.cos(p1) * Math.cos(p2) * Math.sin(dl / 2) ** 2;
  const nm = 2 * 6371000 * Math.asin(Math.sqrt(h)) / 1852;
  const brg = (Math.atan2(Math.sin(dl) * Math.cos(p2), Math.cos(p1) * Math.sin(p2) - Math.sin(p1) * Math.cos(p2) * Math.cos(dl)) / D2R + 360) % 360;
  return { nm, brg };
}
const ago = (s) => (s < 60 ? 'ora' : s < 3600 ? `${Math.floor(s / 60)} min fa` : `${Math.floor(s / 3600)} h fa`);

export function createBoatsView(root, { coreBase, onUnread, onOpen }) {
  const list = $('#bt-list', root), chat = $('#bt-chat', root);
  let msgs = [], stamp = null, sel = ALL, error = '';

  async function load() {
    const base = coreBase();
    if (base === null) return;
    try {
      const j = await (await fetch(`${base}/api/messages`, { cache: 'no-store' })).json();
      msgs = Array.isArray(j.messages) ? j.messages : [];
      const changed = j.stamp !== stamp;
      stamp = j.stamp;
      onUnread?.(msgs.filter((m) => m.unread).length);
      notifyNew();
      if (root.classList.contains('active')) {
        if (changed) { markRead(); renderChat(); }
        renderList();
      }
    } catch { /* core non raggiungibile */ }
  }
  setInterval(load, 2000);

  // ---- Avviso dei messaggi nuovi (richiesta di Gianni, 5 dic 2026): oltre al numerino nel
  // menu, un riquadro in alto con chi scrive e il testo, un suono breve e "Rispondi" che apre la
  // chat giusta. Non compare se quella chat è già aperta. I messaggi non hanno un id: uno è
  // "già visto" se c'è lo stesso mittente e testo arrivato entro un minuto.
  const seenMsgs = [];
  let firstLoad = true, toast = null, toastTimer = 0;
  const arrived = (m) => Date.now() / 1000 - (m.age || 0);
  const wasSeen = (m) => seenMsgs.some((x) => x.c === convOf(m) && x.text === m.text && Math.abs(x.t - arrived(m)) < 60);
  function notifyNew() {
    const fresh = msgs.filter((m) => !m.mine && m.unread && !wasSeen(m));
    for (const m of fresh) seenMsgs.push({ c: convOf(m), text: m.text, t: arrived(m) });
    while (seenMsgs.length > 300) seenMsgs.shift();
    if (firstLoad) { firstLoad = false; return; } // all'apertura della pagina basta il numerino
    const show = fresh.filter((m) => !(root.classList.contains('active') && convOf(m) === sel));
    if (show.length) showToast(show[show.length - 1], show.length);
  }
  function beep() {
    try {
      const ac = new (window.AudioContext || window.webkitAudioContext)();
      [0, 0.18].forEach((d, i) => {
        const o = ac.createOscillator(), g = ac.createGain();
        o.frequency.value = i ? 1320 : 990; o.connect(g); g.connect(ac.destination);
        g.gain.setValueAtTime(0.0001, ac.currentTime + d);
        g.gain.exponentialRampToValueAtTime(0.25, ac.currentTime + d + 0.02);
        g.gain.exponentialRampToValueAtTime(0.0001, ac.currentTime + d + 0.15);
        o.start(ac.currentTime + d); o.stop(ac.currentTime + d + 0.16);
      });
      setTimeout(() => ac.close(), 600);
    } catch { /* niente suono */ }
  }
  function hideToast() { clearTimeout(toastTimer); toast?.remove(); toast = null; }
  function showToast(m, n) {
    hideToast();
    const conv = convOf(m);
    const who = m.all ? `${keep(m.name || m.peer)} → ${t('tutte le barche')}` : keep(m.name || m.peer);
    toast = document.createElement('div');
    toast.className = 'glass lora-toast';
    toast.setAttribute('role', 'status');
    toast.innerHTML = `<div class="lt-ic" aria-hidden="true"><svg viewBox="0 0 24 24" class="ic"><path d="M4 5h16v11H8l-4 4z"/></svg></div>
      <div class="lt-txt"><b class="lt-who">${t('Messaggio LoRa da')} ${who}${n > 1 ? ` <span class="lt-n">+${n - 1}</span>` : ''}</b><span class="lt-msg">${esc(m.text || '')}</span></div>
      <button class="set-btn primary lt-open" type="button">${t('Rispondi')}</button>
      <button class="pil-open lt-x" type="button" aria-label="${t('Chiudi')}"><svg viewBox="0 0 24 24" class="ic"><path d="M6 6l12 12M18 6L6 18"/></svg></button>`;
    document.body.appendChild(toast);
    toast.querySelector('.lt-x').addEventListener('click', hideToast);
    toast.querySelector('.lt-open').addEventListener('click', () => { hideToast(); sel = conv; onOpen?.(); });
    toastTimer = setTimeout(hideToast, 30000);
    beep();
  }

  const convOf = (m) => (m.all ? ALL : m.peer);
  function conversations() {
    const c = new Map([[ALL, { id: ALL, name: t('Tutte le barche'), unread: 0, last: null }]]);
    // le navi solo AIS non hanno la chat: si scrive solo alle barche LoRa
    for (const t of (store.get('ais.targets') || []).filter((x) => x.src !== 'ais')) {
      const id = hex(t.mmsi);
      c.set(id, { id, name: t.name || id, unread: 0, last: null, target: t });
    }
    for (const m of msgs) {
      const id = convOf(m);
      if (!c.has(id)) c.set(id, { id, name: m.name || id, unread: 0, last: null });
      const e = c.get(id);
      if (m.unread) e.unread++;
      if (!e.last || m.age < e.last.age) e.last = m;
      if (!m.all && m.name && !e.target) e.name = m.name;
    }
    return [...c.values()];
  }

  // ---- Rete esterna: messaggi e nodi ricevuti da Chimera. Nessun suono: il canale è pubblico.
  let extSeen = null; // messaggi già letti su questo schermo
  const extKey = (m) => `${m.da}/${m.id}`;
  function extUnread() {
    const all = extState().messages || [];
    if (extSeen === null && extState().ok) extSeen = new Set(all.map(extKey)); // all'apertura non sono novità
    return extSeen ? all.filter((m) => !extSeen.has(extKey(m))).length : 0;
  }
  function extRow() {
    const s = extState();
    if (s.network === 'none') return '';
    const n = extUnread();
    const sub = s.ok ? `${s.nodes.length} nodi · ${s.nodes.filter((x) => x.lat != null).length} con posizione` : `<span class="warn">${esc(s.error || '')}</span>`;
    return `<button class="bt-row${sel === EXT ? ' on' : ''}" data-conv="${EXT}">
        <span class="bt-name">${keep(extName())}${n ? ` <span class="bt-badge">${n}</span>` : ''}</span>
        <span class="bt-sub">${sub}</span></button>`;
  }
  function renderExt() {
    const s = extState();
    const open = $('.bt-nodes', chat)?.open, top = $('.bt-nodes div', chat)?.scrollTop || 0;
    const box0 = $('.bt-msgs', chat), stay = box0 && box0.scrollTop + box0.clientHeight < box0.scrollHeight - 40 ? box0.scrollTop : null;
    (s.messages || []).forEach((m) => (extSeen ??= new Set()).add(extKey(m)));
    const jumps = (n) => (n.mio ? t('la nostra scheda') : n.salti === 0 ? t('diretto') : n.salti == null ? '' : t(n.salti === 1 ? '1 salto' : `${n.salti} salti`));
    chat.innerHTML = `<div class="bt-top"><div class="bt-head">${keep(extName())}</div>
        <div class="muted-s">${s.ok ? t('Rete pubblica, solo ricezione. Non è un mezzo di soccorso: in emergenza usa il VHF.') : esc(s.error || '')}</div></div>
      <div class="bt-msgs">${(s.messages || []).length ? s.messages.map((m) => `<div class="bt-msg">
          <div class="bt-from">${keep(m.da_nome)}${m.a_tutti ? '' : ` · ${t('privato')}`}</div>
          <div class="bt-text">${keep(m.testo)}</div><div class="bt-meta">${extAge(m.ora)}</div></div>`).join('')
        : `<div class="rt-empty">${t('Nessun messaggio')}</div>`}</div>
      <details class="bt-nodes"${open ? ' open' : ''}><summary>${t('Nodi sentiti')} (${(s.nodes || []).length})</summary><div>${(s.nodes || []).map((n) =>
        `<p><b>${keep(n.nome)}</b> · <span class="muted-s">${[jumps(n), extAge(n.sentito), n.lat != null ? t('con posizione') : '', n.via_internet ? t('via internet') : ''].filter(Boolean).join(' · ')}</span></p>`).join('')}</div></details>`;
    const box = $('.bt-msgs', chat);
    box.scrollTop = stay ?? box.scrollHeight;
    $('.bt-nodes div', chat).scrollTop = top;
  }
  onExternal((s) => {
    if (sel === EXT && s.network === 'none') sel = ALL;
    if (!root.classList.contains('active')) return;
    renderList();
    if (sel === EXT) renderExt();
  });

  async function markRead() {
    if (!root.classList.contains('active') || !msgs.some((m) => m.unread && convOf(m) === sel)) return;
    const body = new URLSearchParams(sel === ALL ? { all: '1' } : { peer: sel });
    await fetch(`${coreBase()}/api/messages/read`, { method: 'POST', body }).catch(() => {});
  }

  function renderList() {
    const own = store.get('nav.position');
    list.innerHTML = conversations().map((c) => {
      const t = c.target;
      const d = t && own && Number.isFinite(t.lat) ? distBrg(own, t) : null;
      const sub = c.id === ALL ? 'messaggio a tutte le barche in portata'
        : t ? `${d ? `${d.nm.toFixed(2).replace('.', lang === 'en' ? '.' : ',')} NM · ${String(Math.round(d.brg) % 360).padStart(3, '0')}°` : 'posizione sconosciuta'}${t.alarm ? ' · <b class="bad">rischio collisione</b>' : ''}`
          : 'non in vista';
      return `<button class="bt-row${c.id === sel ? ' on' : ''}${t?.alarm ? ' alarm' : ''}" data-conv="${c.id}">
        <span class="bt-name">${keep(c.name)}${c.unread ? ` <span class="bt-badge">${c.unread}</span>` : ''}</span>
        <span class="bt-sub">${sub}</span></button>`;
    }).join('') + extRow();
  }

  function renderChat() {
    if (sel === EXT) { renderExt(); return; }
    const old = $('.bt-send input', chat);
    const draft = old?.value || '', focused = old && document.activeElement === old;
    const c = conversations().find((x) => x.id === sel) || { id: sel, name: sel };
    const rows = msgs.filter((m) => convOf(m) === sel).sort((a, b) => b.age - a.age);
    chat.innerHTML = `<div class="bt-top"><div class="bt-head">${keep(c.name)}</div><div class="bt-quiet"></div></div>
      <div class="bt-msgs">${rows.length ? rows.map((m) => `<div class="bt-msg ${m.mine ? 'mine' : ''}">
          ${!m.mine && m.all ? `<div class="bt-from">${keep(m.name || m.peer)}</div>` : ''}
          <div class="bt-text">${keep(m.text)}</div>
          <div class="bt-meta">${ago(m.age)}${m.mine ? ` · ${STATUS[m.status] || ''}` : ''}</div></div>`).join('')
        : '<div class="rt-empty">Nessun messaggio</div>'}</div>
      ${error ? `<div class="rt-error">${esc(error)}</div>` : ''}
      <form class="bt-send"><input class="set-input" name="text" maxlength="63" placeholder="Scrivi un messaggio…" autocomplete="off">
        <button class="set-btn primary">Invia</button></form>`;
    renderQuiet();
    const box = $('.bt-msgs', chat);
    box.scrollTop = box.scrollHeight;
    $('.bt-send', chat).addEventListener('submit', send);
    const inp = $('.bt-send input', chat);
    inp.value = draft;
    if (focused) inp.focus();
  }

  // Allarme collisione di questa barca LoRa tacitato fino al riavvio del core (per tutti gli schermi).
  let quietWant = null;            // scelta appena fatta, finché il core non la conferma
  function renderQuiet() {
    const el = $('.bt-quiet', chat);
    if (!el) return;
    const tg = (store.get('ais.targets') || []).find((x) => x.src === 'lora' && hex(x.mmsi) === sel);
    if (!tg) { el.innerHTML = ''; return; }
    if (quietWant && quietWant.id === sel && quietWant.on === !!tg.quiet) quietWant = null;
    const q = quietWant && quietWant.id === sel ? quietWant.on : !!tg.quiet;
    el.innerHTML = q
      ? `<span class="muted-s">${t('Allarme collisione tacitato fino al riavvio')}</span><button class="set-btn" data-quiet="0">${t('Riattiva allarme')}</button>`
      : `<span class="muted-s">${t('Amico sempre vicino o in regata?')}</span><button class="set-btn" data-quiet="1">${t('Tacita allarme di questa barca')}</button>`;
  }
  chat.addEventListener('click', async (e) => {
    const b = e.target.closest('[data-quiet]'); if (!b) return;
    const tg = (store.get('ais.targets') || []).find((x) => x.src === 'lora' && hex(x.mmsi) === sel);
    if (!tg) return;
    quietWant = { id: sel, on: b.dataset.quiet === '1' };
    renderQuiet();
    await loraQuiet(coreBase(), tg.mmsi, quietWant.on);
  });

  async function send(e) {
    e.preventDefault();
    const inp = e.target.elements.text;
    const text = inp.value.trim();
    if (!text) return;
    const c = conversations().find((x) => x.id === sel);
    const body = new URLSearchParams({ to: sel === ALL ? '0' : sel, name: sel === ALL ? '' : (c?.name || ''), text });
    try {
      const r = await fetch(`${coreBase()}/api/messages`, { method: 'POST', body });
      if (!r.ok) throw new Error();
      inp.value = ''; error = '';
    } catch { error = 'Messaggio non inviato: il core non risponde.'; }
    stamp = null;
    await load();
    renderChat();
  }

  list.addEventListener('click', (e) => {
    const b = e.target.closest('[data-conv]');
    if (!b) return;
    sel = b.dataset.conv; error = '';
    renderList(); renderChat(); markRead();
  });

  // Distanze e barche vicine cambiano: si aggiorna l'elenco ogni 2 s, non la chat (si sta scrivendo).
  let last = 0;
  store.onUpdate(() => {
    if (!root.classList.contains('active') || Date.now() - last < 2000) return;
    last = Date.now(); renderList(); renderQuiet();
  });

  load();
  return { select: (id) => { sel = id; error = ''; if (root.classList.contains('active')) { renderList(); renderChat(); markRead(); } }, show: () => { renderList(); renderChat(); markRead(); load(); if (toast && root.classList.contains('active')) hideToast(); } };
}
