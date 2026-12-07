// Tipo di barca scelto in Setup → Barca ('sail' a vela, 'motor' a motore). Per ora cambia
// solo il disegno. Si ricorda sullo schermo (nc.boatKind) per non cambiare disegno all'apertura,
// poi si verifica col core (/api/v1/info) e si ricontrolla ogni minuto.
const KEY = 'nc.boatKind';
let kind = 'sail';
try { if (localStorage.getItem(KEY) === 'motor') kind = 'motor'; } catch { /* storage non disponibile */ }

export const boatKind = () => kind;

/** Chiama cb(kind) subito e a ogni cambio. ?barca=motore|vela per provare senza core. */
export function watchBoatKind(cb) {
  const forced = new URLSearchParams(location.search).get('barca');
  if (forced) { kind = /^mot/.test(forced) ? 'motor' : 'sail'; cb(kind); return; }
  cb(kind);
  const check = async () => {
    try {
      const r = await fetch('/api/v1/info', { cache: 'no-store' });
      if (!r.ok) return;
      const k = (await r.json())?.boatKind === 'motor' ? 'motor' : 'sail';
      if (k === kind) return;
      kind = k;
      try { localStorage.setItem(KEY, k); } catch { /* niente */ }
      cb(k);
    } catch { /* core non raggiungibile: resta l'ultimo */ }
  };
  if (location.protocol.startsWith('http')) { check(); setInterval(check, 60000); }
}
