// Tastiera a schermo per il kiosk touch (layout italiano). Si apre toccando un campo
// di testo o numerico e si chiude con "Fatto". Con ?osk=0 nell'indirizzo è disattivata
// (utile su PC con tastiera fisica).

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
  if (new URLSearchParams(location.search).get('osk') === '0') return;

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
    if (!isField(ev.target)) return;
    ev.target.setAttribute('inputmode', 'none'); // niente tastiera di sistema
    open(ev.target);
  });
  // Toccare fuori da campo e tastiera la chiude.
  document.addEventListener('pointerdown', (ev) => {
    if (target && !ev.composedPath().includes(kb) && ev.target !== target && !isField(ev.target)) close();
  });
}
