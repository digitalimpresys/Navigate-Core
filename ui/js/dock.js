// Menu in basso: si vedono solo le voci di ciò che c'è a bordo (Setup → Configurazione).
// Quali, lo decide il core (core/src/menu.rs, "menu" in GET /api/v1/info). Gli elementi con
// data-menu="nome" si nascondono quando il core dice false. Senza core (anteprime) si vedono tutti.

const KEY = 'nc.menu';
const params = new URLSearchParams(location.search);
const NO_CORE = (!location.protocol.startsWith('http') && !params.get('ws')) || params.get('mock') === '1';

function apply(menu, onHidden) {
  document.querySelectorAll('[data-menu]').forEach((el) => {
    el.hidden = menu?.[el.dataset.menu] === false;
    if (el.hidden) onHidden?.(el);
  });
}

/** `base()` = indirizzo del core, o null finché non c'è. `onHidden(el)` = il core dice che la voce
 *  non c'è (chiamata a ogni lettura). Restituisce la funzione che rilegge subito il menu. */
export function initDock({ base = () => '', onHidden } = {}) {
  if (NO_CORE) return () => {};
  // L'ultimo menu visto su questo schermo, così le voci non compaiono e spariscono all'apertura.
  try { apply(JSON.parse(localStorage.getItem(KEY))); } catch { /* ignorato */ }
  async function refresh() {
    const b = base();
    if (b === null || document.hidden) return;
    let menu;
    try { menu = (await (await fetch(`${b}/api/v1/info`, { cache: 'no-store', signal: AbortSignal.timeout(4000) })).json()).menu; } catch { return; }
    if (!menu) return;
    try { localStorage.setItem(KEY, JSON.stringify(menu)); } catch { /* ignorato */ }
    apply(menu, onHidden);
  }
  refresh();
  setInterval(refresh, 5000);
  document.addEventListener('visibilitychange', refresh);
  return refresh;
}
