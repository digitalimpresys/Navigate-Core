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

const listeners = new Set();

/** Chiama fn quando il core conferma che la dimostrazione è accesa (subito, se lo è già). */
export function onDemo(fn) { if (on) fn(); else listeners.add(fn); }

/** Da chiamare prima di avviare le parti che possono simulare. Non fa aspettare la pagina: si
 *  parte sempre fuori dalla dimostrazione e la si accende solo quando il core dice che è accesa.
 *  Niente ultimo stato ricordato nel browser: col sistema in sola lettura il profilo di Chromium
 *  torna com'era a ogni accensione, e un vecchio "acceso" faceva comparire la demo a ogni avvio.
 *  Se poi cambia, la pagina si ricarica. Con `onChange` (il Setup, che non simula niente) la
 *  pagina non si ricarica: si chiama onChange(acceso) e si aggiorna solo la scritta DEMO. */
export function initDemo({ onChange } = {}) {
  if (started) return started;
  if (!LOCAL) {
    try { localStorage.removeItem('nc.demo'); } catch { /* ignorato */ }
    let known = false;   // il core ha già risposto almeno una volta
    const check = async () => {
      const v = await read();
      if (v !== null) {
        const first = !known;
        known = true;
        if (v !== on) {
          if (!first && !onChange) { location.reload(); return; }
          on = v; badge(); onChange?.(v);
          if (v) { listeners.forEach((fn) => fn()); listeners.clear(); }
        }
      }
      // Finché il core non risponde si riprova presto: la scritta DEMO non deve tardare.
      setTimeout(check, known ? 5000 : 1000);
    };
    check();
  }
  if (document.body) badge(); else addEventListener('DOMContentLoaded', badge);
  started = Promise.resolve(on);
  return started;
}
