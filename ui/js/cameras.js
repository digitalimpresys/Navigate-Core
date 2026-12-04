// Pagina Telecamere: le telecamere scelte nel Setup → Telecamere, dal vivo. Il core legge l'RTSP
// e manda un flusso MJPEG (/api/v1/cameras/<id>/live) che il browser mostra in un <img>.
// Il video si apre solo quando la pagina è visibile e si chiude quando si cambia pagina, così il
// Raspberry non lavora per niente. Tocco su una telecamera: a tutto schermo; altro tocco: griglia.

import { t } from './i18n.js';

const esc = (x) => String(x ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);

export function createCamerasView(root) {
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
      </div>`).join('');
    for (const el of grid.querySelectorAll('.cam[data-id]')) play(el);
  }
  // Il flusso si legge con fetch (e non con <img src>): così cambiando pagina si chiude davvero
  // la connessione e il core spegne ffmpeg. Ogni immagine del flusso multipart va nell'<img>.
  const playing = new Set();
  function play(el) {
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
    }
    timer = setTimeout(poll, 5000);
  }
  grid.addEventListener('click', (e) => {
    const el = e.target.closest('.cam[data-id]'); if (!el) return;
    big = big ? null : el.dataset.id; stopAll(); render();
  });
  return {
    async show() { on = true; await load(); if (on) { render(); clearTimeout(timer); timer = setTimeout(poll, 5000); } },
    hide() { on = false; clearTimeout(timer); stopAll(); grid.innerHTML = ''; },
  };
}
