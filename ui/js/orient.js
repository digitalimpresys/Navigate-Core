// Orientamento della carta e del radar, scelto con il tasto sopra lo zoom e ricordato
// sullo schermo (ogni tablet il suo):
//   'north'  nord in alto (la carta sta ferma, gira la barca)
//   'head'   prua in alto (la carta gira con la prua della barca)
//   'course' rotta in alto (la carta gira con la rotta sul fondo, COG, smorzata per non ballare)
// Carta e radar seguono la stessa scelta.

export const UP_MODES = ['north', 'head', 'course'];
const KEY = 'nc.mapUp';
const listeners = new Set();

export function getUp() {
  try { const v = localStorage.getItem(KEY); if (UP_MODES.includes(v)) return v; } catch { /* ignorato */ }
  return 'north';
}

export function setUp(mode) {
  const m = UP_MODES.includes(mode) ? mode : 'north';
  try { localStorage.setItem(KEY, m); } catch { /* ignorato */ }
  for (const fn of listeners) fn(m);
}

/** Il modo dopo questo, per il tasto che li fa girare tutti e tre. */
export const nextUp = (m) => UP_MODES[(UP_MODES.indexOf(m) + 1) % UP_MODES.length];

export function onUpChange(fn) { listeners.add(fn); return () => listeners.delete(fn); }

// Un altro schermo della stessa pagina (altra scheda del browser) che cambia orientamento.
window.addEventListener('storage', (e) => { if (e.key === KEY) for (const fn of listeners) fn(getUp()); });

const MOVING_MS = 0.5 * 0.514444; // sotto mezzo nodo il COG non dice dove va la barca
const TAU_S = 6;                  // smorzamento della rotta in alto (secondi)
const wrap = (a) => { a %= 2 * Math.PI; return a < 0 ? a + 2 * Math.PI : a; };

/**
 * Direzione della barca da mettere in alto, per prua in alto e rotta in alto.
 * Ognuno (carta, radar) ne ha una sua, perché ricorda l'ultima direzione nota.
 */
export function createDirTracker() {
  let lastHead = null, course = null, lastT = 0;
  return {
    /** Prua; senza prua il COG in movimento; altrimenti l'ultima conosciuta. */
    head(own) {
      if (own && Number.isFinite(own.heading)) lastHead = own.heading;
      else if (own && Number.isFinite(own.cog) && Number.isFinite(own.sog) && own.sog >= MOVING_MS) lastHead = own.cog;
      return lastHead ?? 0;
    },
    /**
     * Rotta sul fondo smorzata: in movimento si avvicina piano al COG; da ferma resta
     * l'ultima. Se la rotta non c'è mai stata, si usa la prua.
     */
    course(own) {
      const now = performance.now() / 1000;
      const moving = own && Number.isFinite(own.cog) && Number.isFinite(own.sog) && own.sog >= MOVING_MS;
      if (moving) {
        if (course === null) course = own.cog;
        else {
          const k = 1 - Math.exp(-Math.min(5, now - lastT) / TAU_S);
          let d = wrap(own.cog - course); if (d > Math.PI) d -= 2 * Math.PI;
          course = wrap(course + d * k);
        }
      }
      lastT = now;
      return course ?? this.head(own);
    },
    /** La direzione in alto per il modo scelto (0 = nord). */
    up(mode, own) { return mode === 'head' ? this.head(own) : mode === 'course' ? this.course(own) : 0; },
  };
}
