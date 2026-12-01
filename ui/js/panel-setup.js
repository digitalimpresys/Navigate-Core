// Setup del pannello elettrico: nomi, descrizioni, simboli, ruolo luci e assorbimento
// di ciascuno dei 32 canali (schede KC868-A16 A e B).

import { LOCALE, lang, setLang, t, T } from './i18n.js';
import { initKioskExit } from './kiosk.js';
import { initSafety } from './safety.js';
import { initTheme } from './theme.js';
import { initOnScreenKeyboard } from './osk.js';
import { loadCircuits, saveCircuits, resetCircuits, ICONS, ICON_NAMES, ROLES } from './circuits.js';

const $ = (s) => document.querySelector(s);
initTheme();
initKioskExit();
initSafety();
initOnScreenKeyboard();
const tick = () => { $('#sb-clock').textContent = new Date().toLocaleTimeString(LOCALE, { hour: '2-digit', minute: '2-digit' }); };
tick(); setInterval(tick, 10000);

let circuits = loadCircuits();
let board = new URLSearchParams(location.search).get('board') === 'B' ? 'B' : 'A';
const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));

function render() {
  document.querySelectorAll('#board-seg button').forEach((b) => b.classList.toggle('on', b.dataset.board === board));
  $('#setup-list').innerHTML = circuits.filter((c) => c.board === board).map((c) => `
    <div class="setup-row" data-id="${c.id}">
      <span class="ch-badge">${c.id}</span>
      <input data-k="name" value="${esc(c.name)}" placeholder="Canale ${c.id} (libero)" maxlength="32" enterkeyhint="done">
      <input data-k="sub" value="${esc(c.sub)}" placeholder="Descrizione" maxlength="48" enterkeyhint="done">
      <span class="icon-pick">
        <span class="c-icon"><svg viewBox="0 0 24 24">${ICONS[c.icon] || ICONS.power}</svg></span>
        <select data-k="icon">${Object.entries(ICON_NAMES).map(([k, n]) => `<option value="${k}"${k === c.icon ? ' selected' : ''}>${n}</option>`).join('')}</select>
      </span>
      <select data-k="role">${Object.entries(ROLES).map(([k, r]) => `<option value="${k}"${k === c.role ? ' selected' : ''}>${r.name}</option>`).join('')}</select>
      <span class="amp-in"><input data-k="amps" type="number" min="0" max="50" step="0.1" value="${c.amps}" inputmode="decimal"> A</span>
    </div>`).join('');
}

let msgTimer;
function saved() {
  saveCircuits(circuits);
  const m = $('#setup-msg');
  m.textContent = 'Salvato.';
  m.classList.add('saved');
  clearTimeout(msgTimer);
  msgTimer = setTimeout(() => { m.textContent = 'Le modifiche si salvano da sole.'; m.classList.remove('saved'); }, 1800);
}

$('#setup-list').addEventListener('change', (e) => {
  const el = e.target.closest('[data-k]');
  const row = e.target.closest('.setup-row');
  if (!el || !row) return;
  const c = circuits.find((x) => x.id === row.dataset.id);
  const k = el.dataset.k;
  c[k] = k === 'amps' ? Math.max(0, Number(el.value) || 0) : el.value.trim();
  if (k === 'icon') row.querySelector('.c-icon svg').innerHTML = ICONS[c.icon];
  saved();
});

document.querySelectorAll('#board-seg button').forEach((b) => b.addEventListener('click', () => { board = b.dataset.board; render(); }));
$('#reset-btn').addEventListener('click', () => {
  if (!confirm(t('Ripristinare nomi, simboli e ruoli predefiniti per tutti i 32 canali?'))) return;
  resetCircuits();
  circuits = loadCircuits();
  render();
  saved();
});

render();
