// Finestre di dialogo della plancia (funzionano con la tastiera a schermo).

const $ = (s, el = document) => el.querySelector(s);
const esc = (t) => String(t).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);

function dialog(html, onReady) {
  return new Promise((resolve) => {
    const d = document.createElement('div');
    d.className = 'dlg-back';
    d.innerHTML = `<div class="dlg glass">${html}</div>`;
    document.body.appendChild(d);
    const close = (v) => { d.remove(); resolve(v); };
    onReady?.(d, close);
  });
}
export function ask(title, value = '') {
  return dialog(`<div class="dlg-title">${esc(title)}</div>
    <input class="dlg-input" type="text" maxlength="20" value="${esc(value)}">
    <div class="dlg-btns"><button class="set-btn" data-v="0">Annulla</button><button class="set-btn primary" data-v="1">OK</button></div>`,
  (d, close) => {
    const inp = $('input', d);
    setTimeout(() => { inp.focus(); inp.select(); }, 50);
    d.addEventListener('click', (e) => {
      const b = e.target.closest('[data-v]');
      if (b) close(b.dataset.v === '1' ? inp.value.trim() : null);
    });
    inp.addEventListener('keydown', (e) => { if (e.key === 'Enter') close(inp.value.trim()); });
  });
}
export function confirmBox(title, ok = 'Elimina') {
  return dialog(`<div class="dlg-title">${esc(title)}</div>
    <div class="dlg-btns"><button class="set-btn" data-v="0">Annulla</button><button class="set-btn danger" data-v="1">${esc(ok)}</button></div>`,
  (d, close) => d.addEventListener('click', (e) => { const b = e.target.closest('[data-v]'); if (b) close(b.dataset.v === '1'); }));
}

export function notice(title, html, cls = '') {
  return dialog(`<div class="dlg-title">${esc(title)}</div><div class="dlg-body">${html}</div>
    <div class="dlg-btns"><button class="set-btn primary" data-v="1">OK</button></div>`,
  (d, close) => { d.firstElementChild.classList.add(...cls.split(' ').filter(Boolean)); d.addEventListener('click', (e) => { if (e.target.closest('[data-v]')) close(true); }); });
}

/** Come `notice`, con altri tasti prima di OK (`actions` = [[valore, testo], ...]): il valore del
 *  tasto premuto, o null con OK. */
export function noticeActions(title, html, actions) {
  return dialog(`<div class="dlg-title">${esc(title)}</div><div class="dlg-body">${html}</div>
    <div class="dlg-btns">${actions.map(([, l], i) => `<button class="set-btn" data-i="${i}">${esc(l)}</button>`).join('')}<button class="set-btn primary" data-v="1">OK</button></div>`,
  (d, close) => d.addEventListener('click', (e) => {
    const b = e.target.closest('[data-i],[data-v]');
    if (b) close(b.dataset.i != null ? actions[+b.dataset.i][0] : null);
  }));
}

/** Scelta fra più voci (`items` = [[valore, testo], ...]): il valore scelto, o null se annullata. */
export function choose(title, items, cancel = 'Annulla') {
  return dialog(`<div class="dlg-title">${esc(title)}</div>
    <div class="dlg-choices">${items.map(([, l], i) => `<button class="set-btn" data-i="${i}">${esc(l)}</button>`).join('')}</div>
    <div class="dlg-btns"><button class="set-btn" data-v="0">${esc(cancel)}</button></div>`,
  (d, close) => d.addEventListener('click', (e) => {
    const b = e.target.closest('[data-i],[data-v]');
    if (b) close(b.dataset.i != null ? items[+b.dataset.i][0] : null);
  }));
}
