// Polare della barca: tabella, interpolazione, angoli migliori per la VMG e disegno. Usata dalla pagina
// Pianifica (meteo.js), dal Setup → Barca (setup-polar.js) e dalle laylines sulla carta. Stessi calcoli del
// core (core/src/polar.rs), che tiene la polare unica della barca e la dà a tutti gli schermi su /api/v1/polar.

import { lang } from './i18n.js';

const D2R = Math.PI / 180;
const L = (it, en) => (lang === 'en' ? en : it);
const num = (s) => parseFloat(String(s).replace(',', '.'));

// Tabella velocità della barca (nodi) per angolo al vento reale (righe) e velocità del vento (colonne), il
// formato .pol/.csv: prima riga "TWA\TWS" e le velocità del vento, poi una riga per angolo.
const RATIO = { tws: [6, 8, 10, 12, 14, 16, 20, 25], twa: [40, 52, 60, 75, 90, 110, 120, 135, 150, 165, 180], r: [
  [.45, .55, .63, .68, .71, .72, .72, .70], [.55, .66, .75, .80, .83, .84, .84, .82], [.58, .70, .79, .85, .88, .89, .90, .89],
  [.62, .73, .83, .89, .93, .95, .97, .97], [.63, .75, .85, .91, .95, .98, 1.00, 1.01], [.62, .75, .85, .92, .97, 1.00, 1.04, 1.07],
  [.60, .73, .84, .91, .96, 1.00, 1.05, 1.09], [.54, .67, .79, .88, .94, .98, 1.04, 1.10], [.46, .59, .71, .81, .89, .95, 1.01, 1.07],
  [.40, .52, .63, .74, .83, .90, .97, 1.03], [.37, .49, .60, .71, .80, .87, .95, 1.01]] };
export const KINDS = { light: 1.08, cruiser: 1, heavy: 0.9 };
// Polare tipica da crociera scalata sulla velocità di carena (2,43 × radice della lunghezza al galleggiamento in m)
export function genPolar(lwl, kind) {
  const vh = 2.43 * Math.sqrt(lwl) * (KINDS[kind] || 1);
  return { tws: RATIO.tws.slice(), twa: RATIO.twa.slice(), v: RATIO.r.map((row) => row.map((x) => Math.round(x * vh * 10) / 10)) };
}
export function parsePolar(text) {
  const rows = String(text || '').split(/\r?\n/).map((l) => l.trim()).filter((l) => l && !/^[#!]/.test(l)).map((l) => {
    const sep = /[;\t]/.test(l) ? /[;\t]/ : /[\s,]+/;
    return l.split(sep).map((x) => x.trim()).filter((x) => x !== '');
  });
  if (rows.length < 3) throw new Error(L('servono almeno due righe di angoli', 'at least two angle rows are needed'));
  const head = rows[0], tws = head.slice(1).map(num);
  if (tws.length < 2 || tws.some(isNaN)) throw new Error(L('la prima riga deve avere le velocità del vento', 'the first row must hold the wind speeds'));
  const twa = [], v = [];
  for (const r of rows.slice(1)) {
    const a = num(r[0]), sp = r.slice(1, tws.length + 1).map(num);
    if (isNaN(a)) continue;
    if (sp.length !== tws.length || sp.some(isNaN)) throw new Error(L('riga ', 'row ') + r[0] + L(': numero di valori sbagliato', ': wrong number of values'));
    if (a <= 0 || sp.every((x) => x === 0)) continue;
    twa.push(a); v.push(sp);
  }
  if (twa.length < 2) throw new Error(L('servono almeno due righe di angoli', 'at least two angle rows are needed'));
  for (let i = 1; i < twa.length; i++) if (twa[i] <= twa[i - 1]) throw new Error(L('gli angoli devono crescere', 'angles must go up'));
  for (let i = 1; i < tws.length; i++) if (tws[i] <= tws[i - 1]) throw new Error(L('le velocità del vento devono crescere', 'wind speeds must go up'));
  return { tws, twa, v };
}
export const formatPolar = (p) => 'TWA\\TWS;' + p.tws.join(';') + '\n' + p.twa.map((a, i) => a + ';' + p.v[i].map((x) => x.toFixed(1)).join(';')).join('\n');
function seek(arr, x) {
  if (x <= arr[0]) return [0, 0];
  for (let i = 1; i < arr.length; i++) if (x <= arr[i]) return [i - 1, (x - arr[i - 1]) / (arr[i] - arr[i - 1])];
  return [arr.length - 2, 1];
}
export function polarSpeed(p, twa, tws) {
  if (twa < p.twa[0] - 15 || tws <= 0) return 0;
  const lowA = twa < p.twa[0] ? (twa - (p.twa[0] - 15)) / 15 : 1; // si spegne entrando nell'angolo morto
  const lowW = tws < p.tws[0] ? tws / p.tws[0] : 1;               // sotto il vento più leggero della tabella
  const [i, fa] = seek(p.twa, twa), [j, fw] = seek(p.tws, tws);
  const at = (a, b) => p.v[a][b];
  const v = (at(i, j) * (1 - fw) + at(i, j + 1) * fw) * (1 - fa) + (at(i + 1, j) * (1 - fw) + at(i + 1, j + 1) * fw) * fa;
  return v * lowA * lowW;
}
export const angleMemo = new Map();
// Angoli migliori per la VMG, di bolina e di poppa, per una velocità del vento (per nodo intero)
export function bestAngles(p, tws) {
  const key = p.key + ':' + Math.round(tws);
  if (angleMemo.has(key)) return angleMemo.get(key);
  let up = 45, bu = -1, down = 160, bd = -1;
  for (let a = 25; a <= 90; a++) { const m = polarSpeed(p, a, tws) * Math.cos(a * D2R); if (m > bu) { bu = m; up = a; } }
  for (let a = 100; a <= 180; a++) { const m = -polarSpeed(p, a, tws) * Math.cos(a * D2R); if (m > bd) { bd = m; down = a; } }
  const r = { up, down };
  angleMemo.set(key, r);
  return r;
}
export function drawPolar(cv, p) {
  const c = cv.getContext('2d'), dpr = window.devicePixelRatio || 1, w = cv.clientWidth, h = cv.clientHeight;
  if (!w || !h) return;
  cv.width = w * dpr; cv.height = h * dpr; c.setTransform(dpr, 0, 0, dpr, 0, 0);
  const ox = 18, oy = h / 2, R = Math.min(w - 60, h / 2 - 14);
  let vmax = 0; p.v.forEach((r) => r.forEach((x) => { vmax = Math.max(vmax, x); }));
  vmax = Math.ceil(vmax);
  const ink = getComputedStyle(document.documentElement).getPropertyValue('--text-2').trim() || '#9db0c9';
  c.clearRect(0, 0, w, h); c.font = '11px system-ui, sans-serif'; c.fillStyle = ink; c.strokeStyle = 'rgba(128,150,180,.35)'; c.lineWidth = 1;
  for (let k = 2; k <= vmax; k += 2) { c.beginPath(); c.arc(ox, oy, R * k / vmax, -Math.PI / 2, Math.PI / 2); c.stroke(); c.fillText(k + '', ox + 2, oy - R * k / vmax - 2); }
  for (let a = 0; a <= 180; a += 30) { const r = a * D2R; c.beginPath(); c.moveTo(ox, oy); c.lineTo(ox + R * Math.sin(r), oy - R * Math.cos(r)); c.stroke(); if (a && a < 180) c.fillText(a + '°', ox + (R + 4) * Math.sin(r) - 8, oy - (R + 4) * Math.cos(r) + 4); }
  const cols = ['#4dd0e1', '#29b6f6', '#66bb6a', '#d4e157', '#ffca28', '#ffa726', '#ef5350', '#ab47bc', '#ec407a', '#8d6e63'];
  p.tws.forEach((tw, j) => {
    const col = cols[j % cols.length];
    c.strokeStyle = col; c.lineWidth = 2; c.beginPath();
    for (let a = p.twa[0]; a <= Math.min(180, p.twa[p.twa.length - 1]); a += 2) {
      const v = polarSpeed(p, a, tw), x = ox + R * v / vmax * Math.sin(a * D2R), y = oy - R * v / vmax * Math.cos(a * D2R);
      a === p.twa[0] ? c.moveTo(x, y) : c.lineTo(x, y);
    }
    c.stroke();
    const b = bestAngles(p, tw);
    [b.up, b.down].forEach((a) => { const v = polarSpeed(p, a, tw); c.fillStyle = col; c.beginPath(); c.arc(ox + R * v / vmax * Math.sin(a * D2R), oy - R * v / vmax * Math.cos(a * D2R), 3, 0, 7); c.fill(); });
    c.fillStyle = col; c.fillText(tw + ' kn', w - 44, 14 + j * 14);
  });
}


// Chiave per la memoria degli angoli migliori: cambia quando cambia la tabella.
export const keyOf = (p) => { p.key = 'p:' + p.tws.join(',') + '|' + p.twa.join(',') + '|' + p.v.map((r) => r.join(',')).join(';'); return p; };

/** Polare del core (/api/v1/polar): { polar, text, origin: 'file'|'stima', name, lwl, kind } oppure null. */
export async function fetchCorePolar() {
  try {
    const r = await fetch('/api/v1/polar', { cache: 'no-store', signal: AbortSignal.timeout(5000) });
    if (!r.ok) return null;
    const j = await r.json();
    if (!j || !j.polar) return null;
    keyOf(j.polar);
    return j;
  } catch { return null; }
}
