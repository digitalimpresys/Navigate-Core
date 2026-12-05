// Pagina Telecamere: le telecamere scelte nel Setup → Telecamere, dal vivo.
// Prima scelta: video diretto (/api/v1/cameras/<id>/video.mp4), l'H.264 della telecamera così com'è
// in MP4 a frammenti, mostrato con MediaSource in un <video>: poco ritardo, Raspberry quasi fermo.
// Se il browser non lo regge (o la telecamera manda H.265) si passa alle immagini in sequenza
// (MJPEG, /api/v1/cameras/<id>/live) in un <img>, come prima.
// Il video si apre solo quando la pagina è visibile e si chiude quando si cambia pagina, così il
// Raspberry non lavora per niente. Tocco su una telecamera: a tutto schermo; altro tocco: griglia.
// Le telecamere con il brandeggio (Setup → Telecamere) hanno le frecce sopra l'immagine.

import { t } from './i18n.js';

const esc = (x) => String(x ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);

export function createCamerasView(root, { onPip } = {}) {
  const grid = root.querySelector('.cam-grid');
  let cams = [], big = null, on = false, timer = null;

  function stateText(c) {
    if (!c.login) return t('manca utente e password: Impostazioni → Setup → Telecamere');
    if (c.state === 'error') return c.error || t('non risponde');
    return t('collegamento…');
  }
  function render() {
    if (!cams.length) {
      grid.className = 'cam-grid cam-empty';
      grid.innerHTML = `<div class="cam"><div class="cam-noise"></div><span class="cam-name">${esc(t('Nessuna telecamera'))}</span><span class="cam-msg">${esc(t('Si aggiungono in Impostazioni → Setup → Telecamere (amministratore).'))}</span></div>`;
      return;
    }
    const shown = big ? cams.filter((c) => c.id === big) : cams;
    grid.className = `cam-grid n${Math.min(shown.length, 4)}${big ? ' cam-big' : ''}`;
    grid.innerHTML = shown.map((c) => `
      <div class="cam" data-id="${esc(c.id)}">
        <div class="cam-noise"></div>
        <img class="cam-live" alt="" hidden>
        <span class="cam-name">${esc(c.name)}</span>
        <span class="cam-msg">${esc(stateText(c))}</span>
        <span class="cam-tag">${c.quality === 'high' ? 'HD' : ''}</span>
        ${c.ptz ? ptzHtml(c) : ''}
        <div class="cam-boxes" aria-hidden="true"></div>
        <span class="cam-det"></span>
        <div class="cam-tools${c.ptz ? ' with-cone' : ''}">
          ${c.detect ? `<button class="cam-tool ${opt.boxes ? 'on' : ''}" data-tool="boxes">${esc(t('Riconoscimento'))}</button>` : ''}
          ${onPip ? `<button class="cam-tool" data-tool="pip">${esc(t('Finestrella'))}</button>` : ''}
          <button class="cam-tool ${opt.night ? 'on' : ''}" data-tool="night">${esc(t('Vista notte'))}</button>
          <button class="cam-tool rec ${c.recording ? 'on' : ''}" data-tool="rec">${esc(recText(c))}</button>
        </div>
      </div>`).join('');
    grid.classList.toggle('night-view', opt.night);
    for (const el of grid.querySelectorAll('.cam[data-id]')) play(el);
    for (const c of shown) if (c.ptz) ptzStatus(c.id);
    objPoll();
  }

  // ---- Riconoscimento (servizio navigate-vision con l'Hailo): riquadri sopra il video, rossi per
  // quello che conta in mare. Vista notte: più luce e contrasto, solo sullo schermo. Registra: un
  // fotogramma al secondo per addestrare il modello (Setup → Telecamere → Registrazioni).
  const opt = (() => { try { return { boxes: true, night: false, ...JSON.parse(localStorage.getItem('navigate.cams') || '{}') }; } catch { return { boxes: true, night: false }; } })();
  const saveOpt = () => { try { localStorage.setItem('navigate.cams', JSON.stringify(opt)); } catch { /* niente */ } };
  function recText(c) {
    if (!c.recording) return `● ${t('Registra')}`;
    const s = c.recording.frames || 0;
    return `■ ${t('Ferma')} ${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
  }
  const objs = new Map(); // id → ultima risposta
  let objTimer = null;
  function drawBoxes(el) {
    const box = el.querySelector('.cam-boxes'); if (!box) return;
    const j = objs.get(el.dataset.id);
    const media = [...el.querySelectorAll('.cam-live')].find((m) => !m.hidden);
    const nw = media?.videoWidth || media?.naturalWidth, nh = media?.videoHeight || media?.naturalHeight;
    if (!opt.boxes || !j?.objects?.length || !nw || !nh) { box.innerHTML = ''; return; }
    const W = el.clientWidth, H = el.clientHeight, k = Math.min(W / nw, H / nh);
    const ox = (W - nw * k) / 2, oy = (H - nh * k) / 2;
    box.innerHTML = j.objects.map((o) => {
      const [x0, y0, x1, y1] = o.box;
      return `<div class="cam-obj ${o.important ? 'imp' : ''}" style="left:${ox + x0 * nw * k}px;top:${oy + y0 * nh * k}px;width:${(x1 - x0) * nw * k}px;height:${(y1 - y0) * nh * k}px"><span>${esc(o.name || o.label)} ${Math.round(o.score * 100)}%</span></div>`;
    }).join('');
  }
  function detText(c, j) {
    if (!j) return '';
    if (!j.vision) return t('riconoscimento: servizio non attivo');
    if (j.error) return `${t('riconoscimento')}: ${j.error}`;
    if (!opt.boxes) return '';
    const n = j.objects?.length || 0;
    return `${n ? `${n} ${n === 1 ? t('oggetto') : t('oggetti')}` : t('nessun oggetto')}${j.model ? ` · ${j.model}` : ''}`;
  }
  async function objPoll() {
    clearTimeout(objTimer);
    if (!on) return;
    const shown = [...grid.querySelectorAll('.cam[data-id]')];
    await Promise.all(shown.map(async (el) => {
      const c = cams.find((x) => x.id === el.dataset.id);
      if (!c?.detect) return;
      try { objs.set(c.id, await (await fetch(`/api/v1/cameras/${encodeURIComponent(c.id)}/objects`, { cache: 'no-store' })).json()); } catch { objs.delete(c.id); }
      drawBoxes(el);
      const d = el.querySelector('.cam-det'); if (d) d.textContent = detText(c, objs.get(c.id));
    }));
    if (on && shown.length) objTimer = setTimeout(objPoll, 400);
  }
  addEventListener('resize', () => { for (const el of grid.querySelectorAll('.cam[data-id]')) drawBoxes(el); });
  async function tool(el, k) {
    const id = el.dataset.id, c = cams.find((x) => x.id === id);
    if (k === 'boxes' || k === 'night') {
      opt[k] = !opt[k]; saveOpt();
      for (const b of grid.querySelectorAll(`[data-tool="${k}"]`)) b.classList.toggle('on', opt[k]);
      grid.classList.toggle('night-view', opt.night);
      for (const x of grid.querySelectorAll('.cam[data-id]')) drawBoxes(x);
      return;
    }
    if (k === 'pip' && c) { onPip?.(c); return; }
    if (k === 'rec' && c) {
      try {
        const r = await fetch(`/api/v1/cameras/${encodeURIComponent(id)}/record`, ptzBody({ on: !c.recording }));
        const j = await r.json();
        if (!r.ok) { ptzMsg(id, j.error || `${t('errore')} ${r.status}`); return; }
        c.recording = j.recording;
      } catch { ptzMsg(id, t('Raspberry non raggiungibile')); return; }
      const b = el.querySelector('[data-tool="rec"]'); b.textContent = recText(c); b.classList.toggle('on', !!c.recording);
    }
  }
  // Il flusso si legge con fetch (e non con <img src>): così cambiando pagina si chiude davvero
  // la connessione e il core spegne ffmpeg. Ogni immagine del flusso multipart va nell'<img>.
  const playing = new Set();
  const MS = window.ManagedMediaSource || window.MediaSource;
  const noVideo = new Set(); // telecamere da mostrare a immagini in sequenza (fino al prossimo show)
  function play(el) {
    if (MS && !noVideo.has(el.dataset.id)) playVideo(el); else playMjpeg(el);
  }
  function playVideo(el) {
    const id = el.dataset.id, ctl = new AbortController();
    playing.add(ctl);
    const v = document.createElement('video');
    Object.assign(v, { className: 'cam-live', muted: true, autoplay: true, playsInline: true, disableRemotePlayback: true, hidden: true });
    v.setAttribute('playsinline', '');
    el.prepend(v);
    let src = null, shown = false;
    (async () => {
      try {
        const r = await fetch(`/api/v1/cameras/${encodeURIComponent(id)}/video.mp4`, { signal: ctl.signal, cache: 'no-store' });
        if (!r.ok || !r.body) throw new Error(r.status);
        const codec = r.headers.get('x-codec') || '';
        const type = `video/mp4; codecs="${codec}"`;
        if (!codec.startsWith('avc1') || !MS.isTypeSupported(type)) { noVideo.add(id); throw new Error('codec'); }
        const ms = new MS();
        src = URL.createObjectURL(ms);
        v.src = src;
        await new Promise((res) => ms.addEventListener('sourceopen', res, { once: true }));
        const sb = ms.addSourceBuffer(type);
        const done = () => new Promise((res, rej) => {
          sb.addEventListener('updateend', res, { once: true });
          sb.addEventListener('error', rej, { once: true });
        });
        const rd = r.body.getReader();
        for (;;) {
          const { value, done: end } = await rd.read();
          if (end || ctl.signal.aborted) break;
          const w = done(); sb.appendBuffer(value); await w;
          if (!sb.buffered.length) continue;
          const last = sb.buffered.end(sb.buffered.length - 1), first = sb.buffered.start(0);
          if (!shown) { shown = true; v.hidden = false; el.classList.add('live'); }
          if (v.paused) v.play().catch(() => {});
          // sempre al presente: se resta indietro più di 1,5 s si salta avanti
          if (last - v.currentTime > 1.5) v.currentTime = Math.max(first, last - 0.3);
          // il vecchio si butta, così la memoria del tablet non cresce
          if (v.currentTime - first > 30) { const w2 = done(); sb.remove(first, v.currentTime - 10); await w2; }
        }
      } catch { /* chiuso, caduto o non supportato */ }
      playing.delete(ctl);
      v.removeAttribute('src'); v.load(); v.remove();
      if (src) URL.revokeObjectURL(src);
      if (!on || ctl.signal.aborted || !el.isConnected) return;
      el.classList.remove('live');
      // mai partito: questo browser o questa telecamera vanno a immagini in sequenza
      if (!shown) { noVideo.add(id); playMjpeg(el); return; }
      setTimeout(() => { if (on && el.isConnected) play(el); }, 3000);
    })();
  }
  function playMjpeg(el) {
    const img = el.querySelector('img'), id = el.dataset.id, ctl = new AbortController();
    playing.add(ctl);
    let url = null;
    const show = (bytes) => {
      const u = URL.createObjectURL(new Blob([bytes], { type: 'image/jpeg' }));
      img.onload = () => { if (url) URL.revokeObjectURL(url); url = u; img.hidden = false; el.classList.add('live'); };
      img.src = u;
    };
    (async () => {
      try {
        const r = await fetch(`/api/v1/cameras/${encodeURIComponent(id)}/live`, { signal: ctl.signal, cache: 'no-store' });
        if (!r.ok || !r.body) throw new Error(r.status);
        const rd = r.body.getReader();
        let buf = new Uint8Array(0);
        const dec = new TextDecoder();
        for (;;) {
          const { value, done } = await rd.read();
          if (done) break;
          const nb = new Uint8Array(buf.length + value.length); nb.set(buf); nb.set(value, buf.length); buf = nb;
          for (;;) {
            // intestazione della parte: fino alla riga vuota, con Content-Length
            let h = -1;
            for (let i = 0; i + 3 < buf.length && i < 400; i++) if (buf[i] === 13 && buf[i + 1] === 10 && buf[i + 2] === 13 && buf[i + 3] === 10) { h = i; break; }
            if (h < 0) break;
            const m = /Content-Length:\s*(\d+)/i.exec(dec.decode(buf.subarray(0, h)));
            if (!m) { buf = buf.subarray(h + 4); continue; }
            const len = +m[1], start = h + 4;
            if (buf.length < start + len) break;
            show(buf.slice(start, start + len));
            buf = buf.subarray(start + len + 2);
          }
        }
      } catch { /* chiuso o caduto */ }
      playing.delete(ctl);
      if (url) URL.revokeObjectURL(url);
      if (on && !ctl.signal.aborted && el.isConnected) { el.classList.remove('live'); img.hidden = true; setTimeout(() => { if (on && el.isConnected) play(el); }, 5000); }
    })();
  }
  function stopAll() { for (const c of playing) c.abort(); playing.clear(); }
  async function load() {
    try { const r = await fetch('/api/v1/cameras', { cache: 'no-store' }); cams = (await r.json()).cameras || []; } catch { cams = []; }
  }
  // aggiorna le scritte di stato senza toccare i video
  async function poll() {
    if (!on) return;
    await load();
    for (const c of cams) {
      const el = grid.querySelector(`.cam[data-id="${CSS.escape(c.id)}"] .cam-msg`);
      if (el) el.textContent = stateText(c);
      const rb = grid.querySelector(`.cam[data-id="${CSS.escape(c.id)}"] [data-tool="rec"]`);
      if (rb) { rb.textContent = recText(c); rb.classList.toggle('on', !!c.recording); }
    }
    timer = setTimeout(poll, 5000);
  }
  // ---- Brandeggio (ONVIF, /api/v1/cameras/<id>/ptz): frecce da tenere premute, "Prua" per
  // tornare al centro, posizioni salvate nella telecamera, barchetta con il cono di vista.
  const ARROWS = [['up', 0, 1, '▲', 'Gira in su'], ['left', -1, 0, '◀', 'Gira a sinistra'], ['right', 1, 0, '▶', 'Gira a destra'], ['down', 0, -1, '▼', 'Gira in giù']];
  function ptzHtml(c) {
    return `
      <div class="cam-ptz" aria-label="${esc(t('Brandeggio'))}">
        ${ARROWS.map(([k, , , ic, lab]) => `<button class="ptz-btn ptz-${k}" data-ptz="${k}" aria-label="${esc(t(lab))}">${ic}</button>`).join('')}
        <button class="ptz-btn ptz-home" data-ptz-act="home" title="${esc(t('Torna al centro'))}">${esc(t('Centro'))}</button>
      </div>
      <svg class="cam-cone" viewBox="-50 -50 100 100" aria-hidden="true">
        <circle class="bg" r="49"/>
        <path class="cone" d="M0 0 L-17 -46 A49 49 0 0 1 17 -46 Z" transform="rotate(${c.mount || 0})"/>
        <path class="hull" d="M0 -30 C10 -18 11 4 8 26 L-8 26 C-11 4 -10 -18 0 -30 Z"/>
      </svg>
      <div class="cam-presets"></div>
      <span class="cam-ptz-msg"></span>`;
  }
  const ptzBody = (o) => ({ method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(o) });
  function ptzMsg(id, text) {
    const el = grid.querySelector(`.cam[data-id="${CSS.escape(id)}"] .cam-ptz-msg`); if (!el) return;
    el.textContent = text; clearTimeout(el._t); if (text) el._t = setTimeout(() => { el.textContent = ''; }, 6000);
  }
  async function ptzSend(id, o) {
    try {
      const r = await fetch(`/api/v1/cameras/${encodeURIComponent(id)}/ptz`, ptzBody(o));
      const j = await r.json().catch(() => ({}));
      if (!r.ok) ptzMsg(id, j.error || `${t('errore')} ${r.status}`);
      return r.ok;
    } catch { ptzMsg(id, t('Raspberry non raggiungibile')); return false; }
  }
  const presetsShown = new Map();
  async function ptzStatus(id) {
    if (!on) return;
    let j;
    try { j = await (await fetch(`/api/v1/cameras/${encodeURIComponent(id)}/ptz`, { cache: 'no-store' })).json(); } catch { return; }
    const el = grid.querySelector(`.cam[data-id="${CSS.escape(id)}"]`); if (!el) return;
    if (!j.ok) { ptzMsg(id, j.error || ''); return; }
    const cone = el.querySelector('.cam-cone .cone');
    if (cone && Number.isFinite(j.bearing)) cone.setAttribute('transform', `rotate(${j.bearing})`);
    el.querySelector('.cam-cone')?.classList.toggle('known', Number.isFinite(j.bearing));
    const key = JSON.stringify(j.presets || []);
    if (presetsShown.get(id) !== key) {
      presetsShown.set(id, key);
      el.querySelector('.cam-presets').innerHTML = (j.presets || []).slice(0, 8)
        .map((p) => `<button class="ptz-chip" data-ptz-act="preset" data-token="${esc(p.token)}">${esc(p.name)}</button>`).join('');
    }
  }
  let hold = null; // { id, timer }
  function holdStop() {
    if (!hold) return;
    const { id, timer } = hold; hold = null; clearInterval(timer);
    ptzSend(id, { act: 'stop' }).then(() => { setTimeout(() => ptzStatus(id), 700); });
  }
  grid.addEventListener('pointerdown', (e) => {
    const b = e.target.closest('[data-ptz]'); if (!b) return;
    e.preventDefault();
    const id = b.closest('.cam[data-id]').dataset.id;
    const [, x, y] = ARROWS.find((a) => a[0] === b.dataset.ptz);
    holdStop();
    try { b.setPointerCapture(e.pointerId); } catch { /* niente */ }
    const go = () => ptzSend(id, { act: 'move', x: x * 0.5, y: y * 0.5 });
    // la telecamera si ferma da sola dopo 1 s: finché il dito resta giù si ripete il comando
    hold = { id, timer: setInterval(go, 600) };
    go();
  });
  for (const ev of ['pointerup', 'pointercancel', 'lostpointercapture']) grid.addEventListener(ev, (e) => { if (hold && e.target.closest?.('[data-ptz]')) holdStop(); });
  grid.addEventListener('contextmenu', (e) => { if (e.target.closest('.cam-ptz')) e.preventDefault(); });
  grid.addEventListener('click', async (e) => {
    const a = e.target.closest('[data-ptz-act]');
    if (a) {
      const id = a.closest('.cam[data-id]').dataset.id;
      const ok = await ptzSend(id, a.dataset.ptzAct === 'preset' ? { act: 'preset', token: a.dataset.token } : { act: a.dataset.ptzAct });
      if (ok) { ptzMsg(id, ''); setTimeout(() => ptzStatus(id), 2500); setTimeout(() => ptzStatus(id), 6000); }
      return;
    }
    const tb = e.target.closest('[data-tool]');
    if (tb) { tool(tb.closest('.cam[data-id]'), tb.dataset.tool); return; }
    if (e.target.closest('.cam-ptz, .cam-presets, .cam-cone, .cam-tools')) return;
    const el = e.target.closest('.cam[data-id]'); if (!el) return;
    big = big ? null : el.dataset.id; stopAll(); render();
  });
  return {
    // apre la pagina con quella telecamera già grande (dalla finestrella)
    focus(id) { big = id || null; if (on) { stopAll(); render(); } },
    async show() { on = true; noVideo.clear(); await load(); if (on) { render(); clearTimeout(timer); timer = setTimeout(poll, 5000); } },
    hide() { on = false; holdStop(); clearTimeout(timer); clearTimeout(objTimer); stopAll(); presetsShown.clear(); objs.clear(); grid.innerHTML = ''; },
  };
}
