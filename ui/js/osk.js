// Tastiera a schermo nostra (layout italiano), per uno schermo solo touch senza tastiera di
// sistema (es. il Raspberry in kiosk). Spenta di default: tablet e telefoni usano la loro.
// Si accende per questo schermo da Impostazioni → Tastiera a schermo (ricordato sullo schermo),
// oppure con ?osk=1 nell'indirizzo (?osk=0 la spegne comunque).
// Si apre toccando un campo di testo o numerico e si chiude con "Fatto".

const KEY = 'nc.osk';
export function oskEnabled() {
  const q = new URLSearchParams(location.search).get('osk');
  if (q === '1') return true;
  if (q === '0') return false;
  try { return localStorage.getItem(KEY) === 'on'; } catch { return false; }
}
export function setOskEnabled(on) {
  try { localStorage.setItem(KEY, on ? 'on' : 'off'); } catch { /* ignorato */ }
  window.dispatchEvent(new CustomEvent('nc-osk', { detail: on }));
}

const ROWS = {
  text: [
    ['1', '2', '3', '4', '5', '6', '7', '8', '9', '0', "'", 'ì'],
    ['q', 'w', 'e', 'r', 't', 'y', 'u', 'i', 'o', 'p', 'è', 'é'],
    ['a', 's', 'd', 'f', 'g', 'h', 'j', 'k', 'l', 'ò', 'à', 'ù'],
    ['⇧', 'z', 'x', 'c', 'v', 'b', 'n', 'm', ',', '.', '-', '⌫'],
    ['SYM', '/', '@', 'SPACE', '?', '!', 'FATTO'],
  ],
  // Numeri e simboli (tasto "#+=" della tastiera di testo; "abc" torna alle lettere).
  sym: [
    ['1', '2', '3', '4', '5', '6', '7', '8', '9', '0', '°', '€'],
    ['!', '"', '#', '$', '%', '&', '/', '(', ')', '=', '?', '^'],
    ['@', '*', '+', '-', '_', ':', ';', '<', '>', '[', ']', '⌫'],
    ['{', '}', '|', '\\', '~', '`', '§', '£', ',', '.', "'", '´'],
    ['ABC', '@', 'SPACE', '.', 'FATTO'],
  ],
  number: [
    ['7', '8', '9'],
    ['4', '5', '6'],
    ['1', '2', '3'],
    ['.', '0', '⌫'],
    ['FATTO'],
  ],
};

export function initOnScreenKeyboard() {
  const kb = document.createElement('div');
  kb.className = 'osk';
  kb.setAttribute('role', 'group');
  kb.setAttribute('aria-label', 'Tastiera a schermo');
  document.body.appendChild(kb);

  let target = null;
  let shift = false;
  let mode = 'text';

  function render() {
    kb.classList.toggle('osk-num', mode === 'number');
    const esc = (x) => x.replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);
    kb.innerHTML = ROWS[mode].map((row) => `<div class="osk-row">${row.map((k) => {
      const label = { SPACE: 'spazio', FATTO: 'Fatto', SYM: '#+=', ABC: 'abc' }[k] ?? (shift && k.length === 1 ? k.toUpperCase() : k);
      const cls = { SPACE: 'osk-space', FATTO: 'osk-done', '⇧': `osk-mod${shift ? ' on' : ''}`, '⌫': 'osk-mod', SYM: 'osk-mod', ABC: 'osk-mod' }[k] || '';
      return `<button type="button" class="osk-key ${cls}" data-k="${esc(k)}">${esc(label)}</button>`;
    }).join('')}</div>`).join('');
  }

  function open(el) {
    target = el;
    const m = el.type === 'number' ? 'number' : 'text';
    if (m === 'number' ? mode !== 'number' : mode === 'number' || !kb.innerHTML) { mode = m; render(); }
    kb.classList.add('open');
    document.body.classList.add('osk-open');
    setTimeout(() => el.scrollIntoView({ block: 'center', behavior: 'smooth' }), 50);
  }

  function close() {
    if (target) target.dispatchEvent(new Event('change', { bubbles: true }));
    target?.blur();
    target = null;
    kb.classList.remove('open');
    document.body.classList.remove('osk-open');
  }

  function insert(text) {
    const el = target;
    if (el.type === 'number') {
      el.value += text;
    } else {
      const s = el.selectionStart ?? el.value.length, e = el.selectionEnd ?? el.value.length;
      if (el.maxLength > 0 && el.value.length - (e - s) + text.length > el.maxLength) return;
      el.value = el.value.slice(0, s) + text + el.value.slice(e);
      el.setSelectionRange(s + text.length, s + text.length);
    }
    el.dispatchEvent(new Event('input', { bubbles: true }));
  }

  function backspace() {
    const el = target;
    if (el.type === 'number') { el.value = el.value.slice(0, -1); }
    else {
      let s = el.selectionStart ?? el.value.length; const e = el.selectionEnd ?? el.value.length;
      if (s === e && s > 0) s -= 1;
      el.value = el.value.slice(0, s) + el.value.slice(e);
      el.setSelectionRange(s, s);
    }
    el.dispatchEvent(new Event('input', { bubbles: true }));
  }

  // pointerdown + preventDefault: il campo resta attivo mentre si preme un tasto.
  kb.addEventListener('pointerdown', (ev) => {
    const key = ev.target.closest('.osk-key');
    ev.preventDefault();
    if (!key || !target) return;
    const k = key.dataset.k;
    if (k === 'FATTO') return close();
    if (k === '⌫') return backspace();
    if (k === '⇧') { shift = !shift; return render(); }
    if (k === 'SYM' || k === 'ABC') { mode = k === 'SYM' ? 'sym' : 'text'; shift = false; return render(); }
    insert(k === 'SPACE' ? ' ' : shift && mode === 'text' ? k.toUpperCase() : k);
    if (shift) { shift = false; render(); }
  });

  const isField = (el) => el instanceof HTMLInputElement && ['text', 'number', 'search', 'password', ''].includes(el.type);

  document.addEventListener('focusin', (ev) => {
    if (!isField(ev.target) || !oskEnabled()) return;
    const el = ev.target;
    // niente tastiera di sistema mentre c'è la nostra (si rimette com'era se la si spegne)
    if (!el.hasAttribute('data-osk-im')) el.setAttribute('data-osk-im', el.getAttribute('inputmode') ?? '');
    el.setAttribute('inputmode', 'none');
    open(el);
  });
  // Spenta dalle Impostazioni: si chiude e i campi tornano alla tastiera di sistema.
  window.addEventListener('nc-osk', (ev) => {
    if (ev.detail) return;
    if (target) close();
    for (const el of document.querySelectorAll('[data-osk-im]')) {
      const im = el.getAttribute('data-osk-im');
      if (im) el.setAttribute('inputmode', im); else el.removeAttribute('inputmode');
      el.removeAttribute('data-osk-im');
    }
  });
  // Toccare fuori da campo e tastiera la chiude.
  document.addEventListener('pointerdown', (ev) => {
    if (target && !ev.composedPath().includes(kb) && ev.target !== target && !isField(ev.target)) close();
  });
}
