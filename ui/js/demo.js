// Modalità dimostrazione: si accende dal Setup → Sistema (amministratore) e accende tutte le
// simulazioni. Senza, ogni schermo mostra solo dati veri: dove manca un dato c'è "—".
// Con la dimostrazione accesa ogni schermo mostra la scritta DEMO. Quando cambia, la pagina si
// ricarica da sola, così nessun valore inventato resta sullo schermo.
// Pagina aperta da disco o con ?mock=1 (anteprime di sviluppo): sempre in dimostrazione.

const params = new URLSearchParams(location.search);
const LOCAL = !location.protocol.startsWith('http') || params.get('mock') === '1';
let on = LOCAL;
let started = null;

export const isDemo = () => on;

async function read() {
  try {
    const r = await fetch('/api/v1/info', { cache: 'no-store', signal: AbortSignal.timeout(4000) });
    if (!r.ok) return null;
    const i = await r.json();
    return i?.name === 'Navigate Core' ? i.demo === true : null;
  } catch {
    return null;
  }
}

function badge() {
  let b = document.getElementById('demo-badge');
  if (!on) { b?.remove(); return; }
  if (b) return;
  b = document.createElement('div');
  b.id = 'demo-badge';
  b.textContent = 'DEMO';
  b.title = 'Modalità dimostrazione: dati simulati';
  b.style.cssText = 'position:fixed;bottom:92px;left:12px;z-index:2147483000;'
    + 'pointer-events:none;padding:2px 14px;border-radius:999px;background:#e0a100;color:#000;'
    + 'font:800 15px/1.4 system-ui,sans-serif;letter-spacing:.2em;box-shadow:0 1px 6px rgba(0,0,0,.4)';
  (document.body || document.documentElement).appendChild(b);
}

const KEY = 'nc.demo';

/** Da chiamare prima di avviare le parti che possono simulare. Non fa aspettare la pagina: usa
 *  l'ultimo stato visto su questo schermo e lo controlla col core subito dopo; se era cambiato
 *  la pagina si ricarica da sola. Con `onChange` (il Setup, che non simula niente) la pagina non si
 *  ricarica: si chiama onChange(acceso) e si aggiorna solo la scritta DEMO. */
export function initDemo({ onChange } = {}) {
  if (started) return started;
  if (!LOCAL) {
    try { on = localStorage.getItem(KEY) === '1'; } catch { on = false; }
    const check = async () => {
      const v = await read();
      if (v === null) return;
      try { localStorage.setItem(KEY, v ? '1' : '0'); } catch { /* ignorato */ }
      if (v === on) return;
      if (!onChange) { location.reload(); return; }
      on = v; badge(); onChange(v);
    };
    check();
    setInterval(check, 5000);
  }
  if (document.body) badge(); else addEventListener('DOMContentLoaded', badge);
  started = Promise.resolve(on);
  return started;
}
