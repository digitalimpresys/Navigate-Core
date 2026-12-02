import { LOCALE, lang } from './i18n.js';
const EN = lang === 'en';
// Conversioni e formattazione. Il core usa unità SI (vedi docs/ARCHITECTURE.md §3.3):
// velocità in m/s, angoli in radianti, distanze in metri. La UI mostra nodi, gradi, miglia.

export const MS_TO_KN = 1.943844;
export const M_PER_NM = 1852;
export const DEG = 180 / Math.PI;
export const RAD = Math.PI / 180;

export const kn = (ms) => ms * MS_TO_KN;
export const deg = (rad) => rad * DEG;
export const norm360 = (d) => ((d % 360) + 360) % 360;
export const norm180 = (d) => { const x = norm360(d); return x > 180 ? x - 360 : x; };

const ok = (v) => v !== undefined && v !== null && Number.isFinite(v);

export const fmt = {
  knots: (ms, dp = 1) => (ok(ms) ? kn(ms).toFixed(dp) : '—'),
  bearing: (rad) => (ok(rad) ? String(Math.round(norm360(deg(rad))) % 360).padStart(3, '0') + '°' : '—'),
  // Angolo relativo alla prua: "47° dritta" / "47° sinistra"
  relAngle: (rad) => {
    if (!ok(rad)) return '—';
    const d = Math.round(norm180(deg(rad)));
    if (d === 0 || Math.abs(d) === 180) return `${Math.abs(d)}°`;
    return `${Math.abs(d)}° ${d > 0 ? (EN ? 'starboard' : 'dritta') : (EN ? 'port' : 'sinistra')}`;
  },
  // Forma compatta: "47° D" (dritta) / "47° S" (sinistra)
  relShort: (rad) => {
    if (!ok(rad)) return '—';
    const d = Math.round(norm180(deg(rad)));
    return d === 0 || Math.abs(d) === 180 ? `${Math.abs(d)}°` : `${Math.abs(d)}° ${d > 0 ? (EN ? 'STBD' : 'D') : (EN ? 'PORT' : 'S')}`;
  },
  meters: (m, dp = 1) => (ok(m) ? m.toFixed(dp) : '—'),
  nm: (m) => {
    if (!ok(m)) return '—';
    const n = m / M_PER_NM;
    return n < 10 ? `${n.toFixed(2)} nm` : `${n.toFixed(1)} nm`;
  },
  xte: (m) => {
    if (!ok(m)) return '—';
    const side = m >= 0 ? (EN ? 'STBD' : 'D') : (EN ? 'PORT' : 'S');
    return `${Math.abs(m / M_PER_NM).toFixed(2)} ${side}`;
  },
  time: (ms) => {
    if (!ok(ms)) return '—';
    const d = new Date(ms);
    return d.toLocaleTimeString(LOCALE, { hour: '2-digit', minute: '2-digit' });
  },
  lat: (lat) => (ok(lat) ? dms(lat, 'N', 'S') : '—'),
  lon: (lon) => (ok(lon) ? dms(lon, 'E', lang === 'en' ? 'W' : 'O') : '—'),
  percent: (f) => (ok(f) ? Math.round(f * 100).toString() : '—'),
  celsius: (c) => (ok(c) ? `${c.toFixed(1)}°` : '—'),
  volts: (v) => (ok(v) ? `${v.toFixed(1)} V` : '—'),
};

function dms(v, pos, neg) {
  const h = v >= 0 ? pos : neg;
  const a = Math.abs(v);
  const d = Math.floor(a);
  const m = (a - d) * 60;
  return `${String(d).padStart(2, '0')}° ${m.toFixed(3).padStart(6, '0')}′ ${h}`;
}
