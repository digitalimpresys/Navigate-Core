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
  b.style.cssText = 'position:fixed;top:50px;left:50%;transform:translateX(-50%);z-index:2147483000;'
    + 'pointer-events:none;padding:2px 14px;border-radius:999px;background:#e0a100;color:#000;'
    + 'font:800 15px/1.4 system-ui,sans-serif;letter-spacing:.2em;box-shadow:0 1px 6px rgba(0,0,0,.4)';
  (document.body || document.documentElement).appendChild(b);
}

/** Da chiamare (e aspettare) prima di avviare le parti che possono simulare. */
export function initDemo() {
  if (started) return started;
  started = (async () => {
    if (!LOCAL) {
      // All'avvio si aspetta il core al massimo ~8 s: senza risposta si parte senza simulazioni.
      for (let i = 0; i < 2; i++) {
        const v = await read();
        if (v !== null) { on = v; break; }
      }
      setInterval(async () => {
        const v = await read();
        if (v !== null && v !== on) location.reload();
      }, 5000);
    }
    if (document.body) badge(); else addEventListener('DOMContentLoaded', badge);
    return on;
  })();
  return started;
}
