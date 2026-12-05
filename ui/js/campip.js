// Finestrella telecamera: dalla pagina Telecamere (tasto "Finestrella") una telecamera resta
// aperta piccola sopra tutte le pagine, spostabile col dito (js/drag.js) e, se ha il brandeggio,
// con le frecce piccole da tenere premute. Nella pagina Telecamere si nasconde (lì c'è già) e il
// video si ferma, così il Raspberry non lavora due volte. Si ricorda per schermo (nc.camPip).

import { t } from './i18n.js';
import { makeDraggable } from './drag.js';

const KEY = 'nc.camPip';
const esc = (x) => String(x ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);
const ARROWS = [['up', 0, 1, '▲'], ['left', -1, 0, '◀'], ['right', 1, 0, '▶'], ['down', 0, -1, '▼']];

export function createCamPip({ openCameras, hiddenOn } = {}) {
  let cam = null;
  try { cam = JSON.parse(localStorage.getItem(KEY) || 'null'); } catch { cam = null; }
  const el = document.createElement('div');
  el.className = 'glass cam-pip';
  el.hidden = true;
  el.innerHTML = `<div class="pil-head cpp-head"><span class="pil-grip" aria-hidden="true"></span><b class="cpp-name"></b>
      <span class="pil-tools"><button class="pil-open" type="button" data-pip="big" aria-label="${esc(t('Apri a tutto schermo'))}"><svg viewBox="0 0 24 24" class="ic"><path d="M14 4h6v6M10 20H4v-6M20 4l-7 7M4 20l7-7"/></svg></button>
      <button class="pil-open" type="button" data-pip="close" aria-label="${esc(t('Chiudi'))}"><svg viewBox="0 0 24 24" class="ic"><path d="M6 6l12 12M18 6L6 18"/></svg></button></span></div>
    <div class="cpp-video"><img alt=""><span class="cpp-msg"></span>
      <div class="cpp-ptz" hidden>${ARROWS.map(([k, , , ic]) => `<button class="ptz-btn ptz-${k}" data-ptz="${k}">${ic}</button>`).join('')}
        <button class="ptz-btn ptz-home" data-pip="home" title="${esc(t('Torna al centro'))}">●</button></div></div>`;
  document.body.appendChild(el);
  const $ = (s) => el.querySelector(s);
  const drag = makeDraggable(el, $('.cpp-head'), 'nc.camPipWin');
  const img = $('img');
  let src = '';

  function msg(text) { const m = $('.cpp-msg'); m.textContent = text; clearTimeout(m._t); if (text) m._t = setTimeout(() => { m.textContent = ''; }, 5000); }
  function refresh() {
    const hide = !cam || !!hiddenOn?.();
    const was = el.hidden;
    el.hidden = hide;
    const want = hide ? '' : `/api/v1/cameras/${encodeURIComponent(cam.id)}/live`;
    if (want !== src) { src = want; img.src = want; } // vuoto = connessione chiusa, ffmpeg si ferma
    if (hide) return;
    $('.cpp-name').textContent = cam.name || cam.id;
    $('.cpp-ptz').hidden = !cam.ptz;
    if (was) drag.place();
  }
  img.addEventListener('error', () => { if (src) msg(t('non risponde')); });

  async function ptz(o) {
    try {
      const r = await fetch(`/api/v1/cameras/${encodeURIComponent(cam.id)}/ptz`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(o) });
      if (!r.ok) { const j = await r.json().catch(() => ({})); msg(j.error || `${t('errore')} ${r.status}`); }
    } catch { msg(t('Raspberry non raggiungibile')); }
  }
  let hold = null;
  const stop = () => { if (!hold) return; clearInterval(hold); hold = null; ptz({ act: 'stop' }); };
  el.addEventListener('pointerdown', (e) => {
    const b = e.target.closest('[data-ptz]'); if (!b || !cam) return;
    e.preventDefault();
    const [, x, y] = ARROWS.find((a) => a[0] === b.dataset.ptz);
    stop();
    try { b.setPointerCapture(e.pointerId); } catch { /* niente */ }
    const go = () => ptz({ act: 'move', x: x * 0.5, y: y * 0.5 });
    hold = setInterval(go, 600); // la telecamera si ferma da sola dopo 1 s
    go();
  });
  for (const ev of ['pointerup', 'pointercancel', 'lostpointercapture']) el.addEventListener(ev, (e) => { if (hold && e.target.closest?.('[data-ptz]')) stop(); });
  el.addEventListener('contextmenu', (e) => { if (e.target.closest('.cpp-ptz')) e.preventDefault(); });
  el.addEventListener('click', (e) => {
    const b = e.target.closest('[data-pip]'); if (!b) return;
    const k = b.dataset.pip;
    if (k === 'close') { cam = null; try { localStorage.removeItem(KEY); } catch { /* niente */ } refresh(); }
    if (k === 'big') openCameras?.(cam?.id);
    if (k === 'home') ptz({ act: 'home' });
  });
  refresh();
  return {
    open(c) {
      cam = { id: c.id, name: c.name, ptz: !!c.ptz };
      try { localStorage.setItem(KEY, JSON.stringify(cam)); } catch { /* niente */ }
      refresh();
    },
    refresh,
    current: () => cam?.id || null,
  };
}
