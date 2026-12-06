// Telecamera finta della dimostrazione: con un rischio di collisione nella demo il core manda
// in alarm.camera una telecamera "demo" con la nave (posizione, rotta, tipo) e la nostra barca.
// Qui si disegna cielo, mare e la sagoma della nave vista dal suo angolo vero: prua, mascone,
// traverso, giardinetto o poppa, di dritta o di sinistra, più grande man mano che si avvicina,
// con il riquadro del riconoscimento come le telecamere vere. Ogni nave della demo ha la sua
// sagoma; una nave sconosciuta prende quella del suo tipo AIS.
//
// Telecamere finte: a prua e a poppa (Setup → Sistema), ognuna gira 90° per lato; se la nave è
// fuori dal loro giro si vede solo il mare con "fuori campo".
//
// startDemoCam(contenitore, () => alarm.camera) → stop()

import { t as tr } from './i18n.js';

const D2R = Math.PI / 180;
const NM = 1852;

// Misure in metri. s lungo la nave (+ verso prua, 0 a metà), c di traverso (+ a dritta), h in
// altezza sull'acqua. box: [s0, s1, larghezza, h0, h1, colore, spostamento di traverso]; mast: [s, altezza, colore];
// sails: vele bianche (main/jib) col loro colore; hulls: scafi (catamarano: due).
const SHIPS = {
  'MOTONAVE MIRAMARE': { label: 'nave passeggeri', L: 36, B: 8, fb: 2.4, sheer: 0.8, rake: 2, hull: '#f2f4f5', band: '#1d4f91',
    box: [[-14, 9, 7.4, 2.4, 4.8, '#eef1f3'], [-13.5, 8.5, 7.5, 3.3, 4.1, '#22303d'], [-11, 5, 6.6, 4.8, 7, '#f4f6f7'], [-10.5, 4.5, 6.7, 5.6, 6.4, '#22303d'],
      [1, 5, 5, 7, 8.6, '#f4f6f7'], [-8, -5, 1.8, 7, 10.5, '#f1c232'], [-8, -5, 1.9, 9.6, 10.5, '#20262c']], mast: [[3, 12, '#cfd6dc']] },
  'FRECCIA DEL GOLFO': { label: 'catamarano veloce', L: 32, B: 10, fb: 2.6, sheer: 0.4, rake: 3, hull: '#f6f7f8', band: '#e8641b', hulls: [[-3.6, 2.6], [3.6, 2.6]],
    box: [[-13, 10, 9.6, 2.6, 6.2, '#f6f7f8'], [-12.5, 9.5, 9.7, 3.6, 5.2, '#1b2a36'], [-4, 7, 7, 6.2, 8.4, '#f6f7f8'], [-3.5, 6.5, 7.1, 6.8, 7.9, '#1b2a36'], [-11, -9, 1.2, 6.2, 7.6, '#e8641b']] },
  'ADRIATIC TRADER': { label: 'nave da carico', L: 120, B: 20, fb: 7, sheer: 2, rake: 5, hull: '#7a1f1f', band: '#3b0e0e',
    box: [[-58, -40, 19, 7, 23, '#f0f0ea'], [-57.5, -40.5, 19.2, 19, 20.5, '#2a2f35'], [-50, -46, 3, 23, 28, '#2a6aa8'],
      [-36, -22, 18, 7, 15, '#2f6db3'], [-21, -7, 18, 7, 17.5, '#c0392b'], [-6, 8, 18, 7, 15, '#2e8b57'], [9, 23, 18, 7, 17.5, '#e0a526'], [24, 38, 18, 7, 12.5, '#6c7a89'], [39, 50, 16, 7, 15, '#b5651d']],
    mast: [[55, 16, '#d8d8d0']] },
  'BALTIC SPIRIT': { label: 'cisterna', L: 150, B: 26, fb: 5, sheer: 1.5, rake: 6, hull: '#1c1d21', band: '#9b1c1c',
    box: [[-73, -55, 24, 5, 21, '#f2f2ee'], [-72.5, -55.5, 24.2, 17, 18.5, '#2a2f35'], [-70, -63, 5, 21, 30, '#1c1d21'], [-70, -63, 5.1, 25, 27, '#e0a526'],
      [-52, 66, 3, 5, 6.6, '#5f6a72'], [-20, -16, 26, 5, 8, '#5f6a72'], [20, 24, 26, 5, 8, '#5f6a72']], mast: [[68, 14, '#d8d8d0'], [-2, 11, '#d8d8d0']] },
  'SAN GIUSTO': { label: 'peschereccio', L: 18, B: 5.5, fb: 1.8, sheer: 1, rake: 1, hull: '#1f5aa6', band: '#0f2c52',
    box: [[1, 6, 4, 1.8, 4.6, '#f4f4f0'], [1.5, 5.6, 4.1, 3.3, 4.1, '#1b2630'], [-8.4, -7.9, 0.35, 1.8, 6.5, '#e0a526', -2.3], [-8.4, -7.9, 0.35, 1.8, 6.5, '#e0a526', 2.3], [-8.4, -7.9, 5, 6.1, 6.5, '#e0a526'], [-7, -4.5, 4, 1.8, 2.8, '#3d4a55']],
    mast: [[4, 9, '#e8e8e2'], [-8, 7, '#e0a526']] },
  'NUOVA SPERANZA': { label: 'peschereccio', L: 22, B: 6.2, fb: 2, sheer: 1.1, rake: 1.2, hull: '#b3261e', band: '#4a0f0c',
    box: [[-3, 3, 5, 2, 5, '#f2efe6'], [-2.5, 2.6, 5.1, 3.6, 4.4, '#1b2630'], [-3, -1, 3, 5, 6.2, '#f2efe6'], [-10, -9, 5.6, 2, 4.5, '#3d4a55']],
    mast: [[5, 11, '#e8e8e2'], [-1, 9, '#e8e8e2']] },
  GABBIANO: { label: 'peschereccio', L: 13, B: 4.2, fb: 1.3, sheer: 0.7, rake: 0.6, hull: '#2e7d4f', band: '#123a24',
    box: [[-1, 2.5, 3, 1.3, 3.4, '#f4f2ea'], [-0.6, 2.2, 3.05, 2.4, 3, '#1b2630']], mast: [[3, 6, '#dcdcd4']] },
  BORA: { label: 'barca a vela', L: 12, B: 3.9, fb: 1.2, sheer: 0.3, rake: 2, hull: '#f6f7f8', band: '#0d47a1',
    box: [[-2.5, 1.5, 2.4, 1.2, 1.8, '#f0f2f3'], [-2.2, 1.2, 2.45, 1.4, 1.65, '#22303d']], mast: [[0.8, 16, '#c9d0d6']],
    sails: [['main', 0.8, 16, 4.8, '#fbfbf7'], ['jib', 0.8, 14.5, 5.2, '#fbfbf7']] },
  SCIROCCO: { label: 'barca a vela', L: 10, B: 3.4, fb: 1.1, sheer: 0.3, rake: 1.6, hull: '#16324f', band: '#c9a227',
    box: [[-2, 1, 2.1, 1.1, 1.6, '#e9e4d6']], mast: [[0.5, 13, '#c9d0d6']],
    sails: [['main', 0.5, 13, 3.9, '#e9c58f'], ['jib', 0.5, 11.5, 4.3, '#e9c58f']] },
  RAPIDO: { label: 'motoscafo', L: 9, B: 3, fb: 1.1, sheer: 0.5, rake: 1.4, hull: '#fafafa', band: '#c62828',
    box: [[-0.6, 1.4, 2.4, 1.1, 1.9, '#9fb4c4'], [-3.5, -0.6, 2.6, 1.1, 1.5, '#f0ebe1'], [-4.4, -3.8, 0.9, 0.4, 1.4, '#30363c']] },
  'MARIA ROSA': { label: 'gozzo', L: 7.5, B: 2.6, fb: 0.9, sheer: 0.5, rake: 0.4, hull: '#ffffff', band: '#1565c0',
    box: [[-0.5, 1.6, 1.8, 0.9, 2.1, '#eaf1f6'], [-0.3, 1.4, 1.85, 1.5, 1.9, '#22303d']], mast: [[1.4, 3.2, '#bdbdb4']] },
};
// Per tipo AIS, se la nave non è una di quelle della demo.
const BY_KIND = { passeggeri: 'MOTONAVE MIRAMARE', veloce: 'FRECCIA DEL GOLFO', carico: 'ADRIATIC TRADER', cisterna: 'BALTIC SPIRIT',
  pesca: 'NUOVA SPERANZA', vela: 'BORA', diporto: 'RAPIDO' };

function profileOf(t) {
  const n = String(t?.name || '').toUpperCase();
  if (SHIPS[n]) return SHIPS[n];
  if (BY_KIND[t?.kind]) return SHIPS[BY_KIND[t.kind]];
  const st = +t?.shipType || 0;
  if (st >= 70 && st < 80) return SHIPS['ADRIATIC TRADER'];
  if (st >= 80 && st < 90) return SHIPS['BALTIC SPIRIT'];
  if (st >= 60 && st < 70) return SHIPS['MOTONAVE MIRAMARE'];
  if (st === 30) return SHIPS.GABBIANO;
  if (st === 36) return SHIPS.BORA;
  return SHIPS['MARIA ROSA'];
}

function distBrg(a, b) {
  const p1 = a.lat * D2R, p2 = b.lat * D2R, dl = (b.lon - a.lon) * D2R;
  const h = Math.sin((p2 - p1) / 2) ** 2 + Math.cos(p1) * Math.cos(p2) * Math.sin(dl / 2) ** 2;
  const d = 2 * 6371000 * Math.asin(Math.min(1, Math.sqrt(h)));
  const y = Math.sin(dl) * Math.cos(p2), x = Math.cos(p1) * Math.sin(p2) - Math.sin(p1) * Math.cos(p2) * Math.cos(dl);
  return [d, (Math.atan2(y, x) / D2R + 360) % 360];
}
const wrap = (a) => ((a + 540) % 360) - 180;

// Angolo da cui vediamo la nave: 0 = la vediamo di prua, ±180 di poppa, + = dal suo lato di dritta.
export function aspectName(theta) {
  const a = Math.abs(theta);
  const side = theta >= 0 ? 'di dritta' : 'di sinistra';
  if (a < 22.5) return 'prua';
  if (a < 67.5) return `mascone ${side}`;
  if (a < 112.5) return `traverso ${side}`;
  if (a < 157.5) return `giardinetto ${side}`;
  return 'poppa';
}

function hull2d(pts) {
  // inviluppo convesso (catena monotona)
  const p = pts.slice().sort((a, b) => a[0] - b[0] || a[1] - b[1]);
  if (p.length < 3) return p;
  const cross = (o, a, b) => (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0]);
  const lo = [], up = [];
  for (const q of p) { while (lo.length >= 2 && cross(lo[lo.length - 2], lo[lo.length - 1], q) <= 0) lo.pop(); lo.push(q); }
  for (let i = p.length - 1; i >= 0; i--) { const q = p[i]; while (up.length >= 2 && cross(up[up.length - 2], up[up.length - 1], q) <= 0) up.pop(); up.push(q); }
  return lo.slice(0, -1).concat(up.slice(0, -1));
}

// Le parti della nave come punti in metri (x a destra sullo schermo, y in su, z verso di noi),
// con la loro profondità media per disegnarle da dietro in avanti. Il contorno si fa dopo la
// prospettiva: la parte più vicina viene più grande (così mascone e giardinetto si distinguono).
function parts(P, theta) {
  const sn = Math.sin(theta * D2R), cs = Math.cos(theta * D2R);
  const X = (s, c) => s * sn - c * cs, Z = (s, c) => s * cs + c * sn;
  const out = [];
  const L2 = P.L / 2;
  for (const [c0, w] of (P.hulls || [[0, P.B]])) {
    const deck = [], wl = [], band = [];
    const sh = (s) => P.fb + Math.max(0, s / L2) ** 2 * P.sheer;
    for (const k of [-1, 1]) {
      deck.push([-L2, c0 + k * w / 2, sh(-L2)], [L2 * 0.55, c0 + k * w / 2, sh(L2 * 0.55)]);
      wl.push([-L2 * 0.96, c0 + k * w * 0.45, 0], [L2 * 0.5, c0 + k * w * 0.45, 0]);
      band.push([-L2 * 0.96, c0 + k * w * 0.46, P.fb * 0.28], [L2 * 0.5, c0 + k * w * 0.46, P.fb * 0.28]);
    }
    deck.push([L2, c0, sh(L2)]); wl.push([L2 - P.rake, c0, 0]); band.push([L2 - P.rake * 0.75, c0, P.fb * 0.28]);
    const poly = (pts) => pts.map(([s, c, h]) => [X(s, c), h, Z(s, c)]);
    const z = Z(0, c0);
    out.push({ z, fill: P.hull, poly: poly(deck.concat(wl)) });
    out.push({ z: z + 0.01, fill: P.band, poly: poly(wl.concat(band)) });
  }
  for (const [s0, s1, w, h0, h1, col, off = 0] of P.box || []) {
    const pts = [];
    for (const s of [s0, s1]) for (const c of [off - w / 2, off + w / 2]) for (const h of [h0, h1]) pts.push([X(s, c), h, Z(s, c)]);
    out.push({ z: Z((s0 + s1) / 2, off) + 0.02, fill: col, poly: pts });
  }
  for (const [s, h, col] of P.mast || []) {
    const x = X(s, 0), z = Z(s, 0), r = Math.max(0.12, P.L / 260);
    out.push({ z: z + 0.03, fill: col, poly: [[x - r, P.fb, z], [x + r, P.fb, z], [x + r, h + P.fb * 0.2, z], [x - r, h + P.fb * 0.2, z]] });
  }
  for (const [kind, s, h, foot, col] of P.sails || []) {
    const lee = 0.5; // un po' di grasso nella vela, così di prua non sparisce del tutto
    const pts = kind === 'main'
      ? [[s, 0, P.fb + 1.4], [s, 0, h], [s - foot, lee, P.fb + 1.2], [s - foot * 0.5, lee * 1.5, P.fb + h * 0.4]]
      : [[s, 0, P.fb + h * 0.9], [s + foot, 0, P.fb + 0.3], [s + foot * 0.3, lee, P.fb + 1]];
    out.push({ z: Z(s, lee) + (kind === 'jib' ? 0.04 : 0.035), fill: col, poly: pts.map(([a, c, hh]) => [X(a, c), hh, Z(a, c)]) });
  }
  return out.sort((a, b) => a.z - b.z);
}

export function startDemoCam(box, get) {
  const cv = document.createElement('canvas');
  cv.className = 'demo-cam';
  cv.style.cssText = 'position:absolute;inset:0;width:100%;height:100%;display:block';
  box.appendChild(cv);
  const c = cv.getContext('2d');
  let raf = 0, last = 0, view = null;
  const t0 = performance.now();

  function frame(now) {
    raf = requestAnimationFrame(frame);
    if (now - last < 33) return; // ~30 immagini al secondo
    last = now;
    const dpr = Math.min(2, window.devicePixelRatio || 1);
    const W = Math.round(cv.clientWidth * dpr), H = Math.round(cv.clientHeight * dpr);
    if (!W || !H) return;
    if (cv.width !== W || cv.height !== H) { cv.width = W; cv.height = H; }
    const t = (now - t0) / 1000;
    const a = get() || {};
    const tg = a.target, own = a.own;
    // dove vogliamo arrivare (distanza, angolo); si va lì piano piano, niente scatti ogni 2 s
    let want = null;
    if (tg && own && Number.isFinite(tg.lat) && Number.isFinite(own.lat)) {
      const [d, b] = distBrg(tg, own); // dalla nave verso di noi
      const hd = Number.isFinite(tg.heading) ? tg.heading / D2R : Number.isFinite(tg.cog) ? tg.cog / D2R : b;
      want = { d: Math.max(25, d), th: wrap(b - hd) };
    }
    if (want) {
      if (!view) view = { ...want };
      view.d += (want.d - view.d) * 0.05;
      view.th += wrap(want.th - view.th) * 0.05;
    }

    // cielo e mare; l'orizzonte ondeggia col rollio della nostra barca
    const roll = 1.6 * Math.sin(t * 0.8) * D2R, hy = H * (0.46 + 0.015 * Math.sin(t * 0.55));
    c.save();
    c.translate(W / 2, hy); c.rotate(roll); c.translate(-W / 2, -hy);
    let g = c.createLinearGradient(0, -H, 0, hy);
    g.addColorStop(0, '#5d8fc2'); g.addColorStop(1, '#c9dceb');
    c.fillStyle = g; c.fillRect(-W, -H, 3 * W, hy + H);
    g = c.createLinearGradient(0, hy, 0, 2 * H);
    g.addColorStop(0, '#5b7f99'); g.addColorStop(0.35, '#2f5772'); g.addColorStop(1, '#173246');
    c.fillStyle = g; c.fillRect(-W, hy, 3 * W, 2 * H);
    // onde
    c.strokeStyle = 'rgba(255,255,255,0.10)'; c.lineWidth = Math.max(1, dpr);
    for (let i = 1; i < 14; i++) {
      const y = hy + (H - hy) * (i / 14) ** 1.7, amp = 1 + i * 0.6, ph = t * (0.6 + i * 0.05) + i * 1.7;
      c.beginPath();
      for (let x = -W * 0.2; x <= W * 1.2; x += 24 * dpr) c.lineTo(x, y + amp * Math.sin(x / (40 + i * 9) + ph));
      c.stroke();
    }

    let bbox = null, zoom = 1;
    const out = a.cam && a.cam.reachable === false; // la nave è fuori dal giro di questa telecamera
    if (view && !out) {
      const P = profileOf(tg);
      const f = W / (2 * Math.tan(22 * D2R)); // obiettivo di circa 44°
      // Come una telecamera col brandeggio, zooma da sola sulla nave (fino a 8×).
      zoom = Math.min(8, Math.max(1, (W * 0.3) / (P.L * f / view.d)));
      let k = (f * zoom) / view.d; // pixel per metro
      const minPx = 10 * dpr;
      if (P.L * k < minPx) k = minPx / P.L; // lontana: almeno un puntino che si vede
      const cx = W / 2 + Math.sin(t * 0.37) * W * 0.03;
      const wy = hy + Math.max(2 * dpr, f * zoom * 3 / view.d); // più vicina = più in basso sotto l'orizzonte
      const bob = Math.sin(t * 1.1) * 0.25 * k, pitch = 2.5 * Math.sin(t * 0.9 + 1) * D2R;
      c.save();
      c.translate(cx, wy + bob); c.rotate(pitch);
      bbox = [Infinity, Infinity, -Infinity, -Infinity];
      const persp = (z) => view.d / Math.max(view.d * 0.35, view.d - z);
      for (const p of parts(P, view.th)) {
        c.beginPath();
        hull2d(p.poly.map(([x, y, z]) => [x * k * persp(z), -y * k * persp(z)])).forEach(([X, Y], i) => {
          if (i) c.lineTo(X, Y); else c.moveTo(X, Y);
          bbox[0] = Math.min(bbox[0], X); bbox[1] = Math.min(bbox[1], Y); bbox[2] = Math.max(bbox[2], X); bbox[3] = Math.max(bbox[3], Y);
        });
        c.closePath(); c.fillStyle = p.fill; c.fill();
        c.strokeStyle = 'rgba(0,0,0,0.25)'; c.lineWidth = Math.max(0.5, k * 0.03); c.stroke();
      }
      // schiuma a prua se si muove, e riflesso scuro sotto
      const sog = Number(tg.sog) || 0;
      c.fillStyle = 'rgba(10,25,35,0.35)';
      c.beginPath(); c.ellipse(0, 0.2 * k, Math.max(4, (bbox[2] - bbox[0]) / 2), Math.max(1.5, k * 0.5), 0, 0, Math.PI * 2); c.fill();
      if (sog > 0.5) {
        const sn = Math.sin(view.th * D2R);
        c.fillStyle = 'rgba(255,255,255,0.75)';
        c.beginPath(); c.ellipse(sn * (P.L / 2 - P.rake) * k, 0, Math.max(2, k * (1 + sog / 4) * (0.4 + Math.abs(sn))), Math.max(1, k * 0.4), 0, 0, Math.PI * 2); c.fill();
      }
      c.restore();
      bbox = [bbox[0] + cx, bbox[1] + wy + bob, bbox[2] + cx, bbox[3] + wy + bob];
    }
    c.restore();

    // riquadro del riconoscimento, come sulle telecamere vere
    const fs = Math.round(13 * dpr);
    c.font = `600 ${fs}px system-ui, sans-serif`;
    if (bbox) {
      const pad = 4 * dpr, [x0, y0, x1, y1] = [bbox[0] - pad, bbox[1] - pad, bbox[2] + pad, bbox[3] + pad];
      c.strokeStyle = '#ff4b4b'; c.lineWidth = 2 * dpr; c.strokeRect(x0, y0, x1 - x0, y1 - y0);
      const P = profileOf(tg);
      const lab = `${tr(P.label)} ${88 + Math.round(4 * Math.sin(t * 0.7))}%`;
      const tw = c.measureText(lab).width + 12 * dpr;
      const ly = Math.max(fs + 6 * dpr, y0); // la scritta non esce in alto
      c.fillStyle = '#ff4b4b'; c.fillRect(x0 - dpr, ly - fs - 6 * dpr, tw, fs + 6 * dpr);
      c.fillStyle = '#fff'; c.fillText(lab, x0 + 5 * dpr, ly - 5 * dpr);
    }
    // scritte: DEMO in alto, nave e angolo in basso
    c.fillStyle = 'rgba(0,0,0,0.45)'; c.fillRect(8 * dpr, 8 * dpr, c.measureText('DEMO').width + 14 * dpr, fs + 8 * dpr);
    c.fillStyle = '#ffd23c'; c.fillText('DEMO', 15 * dpr, 8 * dpr + fs);
    const info = out ? `${tg?.name || 'nave'}: fuori campo di ${a.cam.name} (gira 90° per lato)`
      : view
      ? `${tg?.name || 'nave'} · ${(view.d / NM).toFixed(2).replace('.', ',')} NM · vista: ${aspectName(view.th)}${zoom > 1.2 ? ` · zoom ${zoom.toFixed(1).replace('.', ',')}×` : ''}`
      : 'in attesa della posizione…';
    const txt = tr(info);
    const iw = c.measureText(txt).width + 14 * dpr;
    c.fillStyle = 'rgba(0,0,0,0.5)'; c.fillRect(8 * dpr, H - fs - 16 * dpr, iw, fs + 8 * dpr);
    c.fillStyle = '#fff'; c.fillText(txt, 15 * dpr, H - 12 * dpr);
  }
  raf = requestAnimationFrame(frame);
  return () => { cancelAnimationFrame(raf); cv.remove(); };
}
