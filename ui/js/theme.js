// Tema condiviso fra le pagine: giorno, notte, notte rossa.

export const THEMES = [['night', 'Notte'], ['day', 'Giorno'], ['red', 'Notte rossa']];
const listeners = new Set();

export function setTheme(t) {
  document.documentElement.dataset.theme = t;
  const label = document.querySelector('#theme-label');
  if (label) label.textContent = THEMES.find(([k]) => k === t)[1];
  document.querySelectorAll('#theme-seg button').forEach((b) => b.classList.toggle('on', b.dataset.theme === t));
  try { localStorage.setItem('nc.theme', t); } catch { /* storage non disponibile */ }
  for (const fn of listeners) fn(t);
}

export function onTheme(fn) { listeners.add(fn); }

export function initTheme() {
  document.querySelector('#theme-btn')?.addEventListener('click', () => {
    const i = THEMES.findIndex(([k]) => k === document.documentElement.dataset.theme);
    setTheme(THEMES[(i + 1) % THEMES.length][0]);
  });
  document.querySelectorAll('#theme-seg button').forEach((b) => b.addEventListener('click', () => setTheme(b.dataset.theme)));
  let saved = null;
  try { saved = localStorage.getItem('nc.theme'); } catch { /* ignorato */ }
  setTheme(new URLSearchParams(location.search).get('theme') || saved || 'night');
}
