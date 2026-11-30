// Geografia inventata per la simulazione: coordinate locali in miglia nautiche
// (x = est, y = nord) attorno a un'origine. Nessuna carta reale viene usata.

export const ORIGIN = { lat: 42.75, lon: 10.3 };

const COS_LAT0 = Math.cos(ORIGIN.lat * Math.PI / 180);
export const toLatLon = (x, y) => ({ lat: ORIGIN.lat + y / 60, lon: ORIGIN.lon + x / (60 * COS_LAT0) });
export const toXY = (lat, lon) => ({ x: (lon - ORIGIN.lon) * 60 * COS_LAT0, y: (lat - ORIGIN.lat) * 60 });

// Isole: contorno "organico" generato in modo deterministico.
function blob(cx, cy, r, seed, n = 72) {
  const pts = [];
  for (let i = 0; i < n; i++) {
    const t = (i / n) * Math.PI * 2;
    const k = 1 + 0.18 * Math.sin(3 * t + seed) + 0.09 * Math.sin(7 * t + seed * 2.1) + 0.05 * Math.sin(13 * t + seed * 0.7);
    pts.push([cx + Math.cos(t) * r * k * 1.15, cy + Math.sin(t) * r * k * 0.85]);
  }
  return pts;
}

function coast(offset = 0) {
  const pts = [];
  for (let y = -14; y <= 24; y += 0.25) {
    const bay = 1.1 * Math.exp(-((y - 7) ** 2) / 1.6);
    const x = 10.2 + 0.6 * Math.sin(y * 0.9) + 0.3 * Math.sin(y * 2.3 + 1) + bay - offset;
    pts.push([x, y]);
  }
  pts.push([60, 24], [60, -14]);
  return pts;
}

function grow(poly, cx, cy, f) {
  return poly.map(([x, y]) => [cx + (x - cx) * f, cy + (y - cy) * f]);
}

const island = blob(3, 4.6, 1.15, 0.6);
const islet = blob(-3.2, -2.6, 0.45, 2.2, 40);

export const LAND = [
  { name: 'Isola Grande', poly: island, label: [3, 4.6] },
  { name: 'Scoglio Corvo', poly: islet, label: [-3.2, -3.4] },
  { name: 'Costa di Levante', poly: coast(0), label: [12.4, 2] },
];

export const SHALLOW = [grow(island, 3, 4.6, 1.45), grow(islet, -3.2, -2.6, 1.9), coast(0.9)];
export const CONTOURS = [grow(island, 3, 4.6, 1.9), grow(islet, -3.2, -2.6, 2.8), coast(1.8), coast(3.2)];
export const SHOALS = [{ x: 6.4, y: 1.0, r: 0.6 }];

export const PLACES = [{ name: 'Porto Lume', x: 11.6, y: 7.1 }];

export const ROUTE = {
  name: 'Giro dell’Isola Grande',
  waypoints: [
    { name: 'Partenza', x: 0, y: 0 },
    { name: 'Punta Nera', x: -1.5, y: 4.5 },
    { name: 'Cala Azzurra', x: 2.5, y: 8.5 },
    { name: 'Porto Lume', x: 8.6, y: 7.0 },
    { name: 'Secca del Faro', x: 6.0, y: 1.8 },
  ],
};

// Distanza (nm) dal punto alla terra più vicina, approssimata sui vertici.
export function distToLand(x, y) {
  let best = Infinity;
  for (const l of LAND) for (const [px, py] of l.poly) best = Math.min(best, Math.hypot(px - x, py - y));
  return best;
}
