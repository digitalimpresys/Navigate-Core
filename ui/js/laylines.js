// Laylines verso il waypoint: le due linee, una per bordo, su cui la barca arriva al waypoint
// senza altre virate (o strambate). Angoli migliori dalla polare della barca (core, Setup → Barca),
// direzione del vento reale mediata su circa 20 secondi perché le linee non ballino.
// Senza polare: 45° di bolina e 150° di poppa, valori tipici da crociera.

import * as store from './store.js';
import { fetchCorePolar, bestAngles } from './polar.js';

const TAU_S = 20;
const MIN_TWS = 4 * 1852 / 3600; // sotto i 4 nodi di vento le laylines non dicono nulla
let polar = null;
let sx = null, sy = null, tws = null, last = 0;

function loadPolar() { fetchCorePolar().then((p) => { polar = p ? p.polar : null; }); }
loadPolar();
setInterval(loadPolar, 5 * 60 * 1000);

store.onUpdate(() => {
  const d = store.get('wind.twd'), s = store.get('wind.tws'), now = Date.now();
  if (!Number.isFinite(d) || !Number.isFinite(s)) { sx = sy = tws = null; return; }
  if (sx === null || now - last > 10000) { sx = Math.sin(d); sy = Math.cos(d); tws = s; last = now; return; }
  const k = 1 - Math.exp(-(now - last) / 1000 / TAU_S);
  last = now;
  sx += (Math.sin(d) - sx) * k; sy += (Math.cos(d) - sy) * k; tws += (s - tws) * k;
});

/** { twd (gradi, da dove viene), up, down (gradi dal vento), polar: bool } oppure null. */
export function laylineInfo() {
  if (sx === null || tws < MIN_TWS || Math.hypot(sx, sy) < 0.3) return null;
  const twd = (Math.atan2(sx, sy) * 180 / Math.PI + 360) % 360;
  const b = polar ? bestAngles(polar, tws * 3600 / 1852) : { up: 45, down: 150 };
  return { twd, up: b.up, down: b.down, polar: !!polar };
}

/**
 * Laylines per un waypoint visto dalla barca: rotte di uscita dal waypoint (gradi) per i due
 * bordi e se il tratto è di bolina. Dritta = vento da dritta (prua = vento − angolo).
 */
export function laylinesFor(info, btw) {
  const diff = Math.abs((((btw - info.twd) % 360) + 540) % 360 - 180);
  const upwind = diff < 90;
  const a = upwind ? info.up : info.down;
  return { upwind, starboard: (info.twd - a + 180 + 360) % 360, port: (info.twd + a + 180) % 360 };
}
