// Barca a vela 3D per la pagina di avvio. Stesso modello e stile della vista
// dall'alto (scafo bianco, coperta in teak, tuga bianca), costruita in codice con three.js.
// Assi: -Z = prua, +X = dritta, +Y = alto. Unità: metri (barca di ~12 m).
//
// Le luci di navigazione seguono i settori COLREG. Ogni luce è accesa o spenta in base
// allo stato ricevuto (dal pannello elettrico, in futuro via core); se è accesa si
// vede brillare solo quando l'osservatore è dentro il suo settore.

import * as THREE from 'three';
import { OrbitControls } from './../vendor/three/OrbitControls.js';
import { createSky, textSprite } from './sky.js';

const L = 12;            // lunghezza fuori tutto
const B = 1.95;          // mezza larghezza massima
const Z_STERN = 5.75;
const Z_BOW = -6.25;
const MAST_Z = -1.92;
const MAST_H = 16.2;     // altezza testa d'albero sul mare

const zAt = (s) => Z_STERN - s * L;              // s: 0 = poppa, 1 = prua
const halfBeam = (s) => {
  if (s < 0.45) return B * (0.76 + 0.24 * Math.sin((s / 0.45) * Math.PI / 2));
  const t = (s - 0.45) / 0.55;
  return B * Math.pow(Math.max(0, 1 - t * t), 0.6);
};
const deckY = (s) => 1.0 + 0.28 * s * s;
const bottomY = (s) => 0.15 - 0.75 * Math.pow(Math.sin(Math.PI * (s * 0.9 + 0.06)), 0.6);
const SAIL = { halfBeam, deckY, bottomY, zAt, Z_STERN };

// Barca a motore di ~12 m (Setup → Barca): più larga, specchio di poppa largo e dritto,
// prua alta, carena a V senza deriva.
const MB = 2.1;
const MOTOR = {
  zAt, Z_STERN,
  halfBeam: (s) => {
    if (s < 0.5) return MB * (0.93 + 0.07 * Math.sin((s / 0.5) * Math.PI / 2));
    const t = (s - 0.5) / 0.5;
    return MB * Math.pow(Math.max(0, 1 - t * t), 0.55);
  },
  deckY: (s) => 1.35 + 0.55 * s * s,
  bottomY: (s) => 0.05 - 0.55 * Math.pow(Math.sin(Math.PI * Math.min(1, s * 0.75 + 0.2)), 0.8),
};

// ---------- Definizione delle luci (COLREG, regole 21 e 25) ----------
// Settori espressi come rilevamento dell'osservatore rispetto alla prua,
// in gradi, positivo verso dritta.
export const LIGHTS = [
  { id: 'starboard', name: 'Fanale di dritta', color: 0x22ff77, css: '#2bd977', arc: '112,5°', where: 'Prua, lato dritta', from: 0, to: 112.5, pos: [0.42, 1.62, -5.55], sector: 8.5 },
  { id: 'port', name: 'Fanale di sinistra', color: 0xff2a2a, css: '#ff4040', arc: '112,5°', where: 'Prua, lato sinistra', from: -112.5, to: 0, pos: [-0.42, 1.62, -5.55], sector: 8.5 },
  { id: 'stern', name: 'Fanale di coronamento', color: 0xfff6e0, css: '#f4efe2', arc: '135°', where: 'Poppa, al centro', from: 112.5, to: 247.5, pos: [0, 1.45, 5.78], sector: 8.5 },
  { id: 'steaming', name: 'Fanale di via (motore)', color: 0xfff6e0, css: '#f4efe2', arc: '225°', where: 'Albero, mezza altezza, verso prua', from: -112.5, to: 112.5, pos: [0, 8.6, MAST_Z - 0.14], sector: 11.5 },
  { id: 'anchor', name: 'Luce di fonda', color: 0xfff6e0, css: '#f4efe2', arc: '360°', where: 'Testa d’albero', from: -180, to: 180, pos: [0, MAST_H + 0.25, MAST_Z], sector: 14 },
];

// Combinazioni previste per una barca a vela < 20 m.
export const MODES = {
  sail: ['starboard', 'port', 'stern'],
  motor: ['starboard', 'port', 'stern', 'steaming'],
  anchor: ['anchor'],
  off: [],
};

const inSector = (bearing, l) => {
  if (l.to - l.from >= 360) return true;
  let b = bearing;
  while (b < l.from) b += 360;
  while (b > l.from + 360) b -= 360;
  return b <= l.to;
};

// ---------- Geometrie ----------
function hullGeometry(H = SAIL) {
  const { halfBeam, deckY, bottomY, zAt, Z_STERN } = H;
  const N = 64, M = 14;
  const pos = [], col = [], idx = [];
  const white = new THREE.Color(0xf4f7fa), stripe = new THREE.Color(0x163a5c), anti = new THREE.Color(0x1c2733);
  for (let i = 0; i <= N; i++) {
    const s = i / N;
    const b = halfBeam(s), yd = deckY(s), yb = Math.min(bottomY(s), yd - 0.05);
    for (let j = -M; j <= M; j++) {
      const a = Math.abs(j) / M;
      const x = Math.sign(j) * b * Math.pow(Math.sin((a * Math.PI) / 2), 0.55);
      const y = yd - (yd - yb) * Math.pow(Math.cos((a * Math.PI) / 2), 1.5);
      pos.push(x, y, zAt(s));
      const c = y < 0.06 ? anti : y < 0.2 ? stripe : white;
      col.push(c.r, c.g, c.b);
    }
  }
  const W = 2 * M + 1;
  for (let i = 0; i < N; i++) for (let j = 0; j < W - 1; j++) {
    const a = i * W + j, b = a + 1, c = a + W, d = c + 1;
    idx.push(a, c, b, b, c, d);
  }
  // Specchio di poppa: ventaglio dalla sezione s = 0.
  const center = pos.length / 3;
  pos.push(0, (deckY(0) + bottomY(0)) / 2, Z_STERN);
  col.push(white.r, white.g, white.b);
  for (let j = 0; j < W - 1; j++) idx.push(center, j + 1, j);
  idx.push(center, 0, W - 1); // chiude lo specchio tra i due bordi della coperta
  const g = new THREE.BufferGeometry();
  g.setAttribute('position', new THREE.Float32BufferAttribute(pos, 3));
  g.setAttribute('color', new THREE.Float32BufferAttribute(col, 3));
  g.setIndex(idx);
  g.computeVertexNormals();
  return g;
}

function deckGeometry(inset = 0.93, lift = 0.012, H = SAIL) {
  const { halfBeam, deckY, zAt } = H;
  const N = 64, pos = [], uv = [], idx = [];
  for (let i = 0; i <= N; i++) {
    const s = i / N, b = halfBeam(s) * inset, y = deckY(s) + lift, z = zAt(s);
    pos.push(-b, y, z, b, y, z);
    uv.push(0, s * 6, 1, s * 6);
  }
  for (let i = 0; i < N; i++) { const a = i * 2; idx.push(a, a + 2, a + 1, a + 1, a + 2, a + 3); }
  const g = new THREE.BufferGeometry();
  g.setAttribute('position', new THREE.Float32BufferAttribute(pos, 3));
  g.setAttribute('uv', new THREE.Float32BufferAttribute(uv, 2));
  g.setIndex(idx);
  g.computeVertexNormals();
  return g;
}

function teakTexture() {
  const c = document.createElement('canvas');
  c.width = 256; c.height = 256;
  const x = c.getContext('2d');
  x.fillStyle = '#b9875a'; x.fillRect(0, 0, 256, 256);
  for (let i = 0; i < 16; i++) {
    x.fillStyle = `hsl(28, 42%, ${44 + Math.random() * 8}%)`;
    x.fillRect(i * 16 + 1, 0, 14, 256);
    x.fillStyle = '#3b2a1c'; x.fillRect(i * 16, 0, 1.5, 256);
  }
  const t = new THREE.CanvasTexture(c);
  t.wrapS = t.wrapT = THREE.RepeatWrapping;
  t.colorSpace = THREE.SRGBColorSpace;
  return t;
}

function roundedRect(w, l, r) {
  const s = new THREE.Shape();
  const x = -w / 2, y = -l / 2;
  s.moveTo(x + r, y); s.lineTo(x + w - r, y); s.quadraticCurveTo(x + w, y, x + w, y + r);
  s.lineTo(x + w, y + l - r); s.quadraticCurveTo(x + w, y + l, x + w - r, y + l);
  s.lineTo(x + r, y + l); s.quadraticCurveTo(x, y + l, x, y + l - r);
  s.lineTo(x, y + r); s.quadraticCurveTo(x, y, x + r, y);
  return s;
}

function slab(w, l, r, h, mat, y, z) {
  const g = new THREE.ExtrudeGeometry(roundedRect(w, l, r), { depth: h, bevelEnabled: true, bevelThickness: 0.04, bevelSize: 0.04, bevelSegments: 2, curveSegments: 10 });
  g.rotateX(-Math.PI / 2);
  const m = new THREE.Mesh(g, mat);
  m.position.set(0, y, z);
  return m;
}

// Vela come superficie a griglia: lato di inferitura (luff) e balumina (leech).
function sailGeometry(tack, head, clew, belly) {
  const U = 14, V = 8, pos = [], idx = [];
  const p = new THREE.Vector3();
  for (let i = 0; i <= U; i++) {
    const u = i / U;
    const luff = new THREE.Vector3().lerpVectors(tack, head, u);
    const leech = new THREE.Vector3().lerpVectors(clew, head, u);
    for (let j = 0; j <= V; j++) {
      const v = j / V;
      p.lerpVectors(luff, leech, v);
      p.x += belly * Math.sin(Math.PI * v) * (1 - u * 0.7);
      pos.push(p.x, p.y, p.z);
    }
  }
  for (let i = 0; i < U; i++) for (let j = 0; j < V; j++) {
    const a = i * (V + 1) + j, b = a + 1, c = a + V + 1, d = c + 1;
    idx.push(a, c, b, b, c, d);
  }
  const g = new THREE.BufferGeometry();
  g.setAttribute('position', new THREE.Float32BufferAttribute(pos, 3));
  g.setIndex(idx);
  g.computeVertexNormals();
  return g;
}

function glowTexture() {
  const c = document.createElement('canvas');
  c.width = c.height = 128;
  const x = c.getContext('2d');
  const g = x.createRadialGradient(64, 64, 0, 64, 64, 64);
  g.addColorStop(0, 'rgba(255,255,255,1)');
  g.addColorStop(0.15, 'rgba(255,255,255,0.85)');
  g.addColorStop(0.4, 'rgba(255,255,255,0.25)');
  g.addColorStop(1, 'rgba(255,255,255,0)');
  x.fillStyle = g; x.fillRect(0, 0, 128, 128);
  return new THREE.CanvasTexture(c);
}

// ---------- Scena ----------
/** Il modello della barca (scafo, coperta, tuga, armo, vele, deriva), senza luci, acqua e camera.
 *  Usato dalla schermata Home e dalla Strada della Navigazione (vista di poppa). */
export function buildSailboat() {
  const boat = new THREE.Group();

  const hullMat = new THREE.MeshStandardMaterial({ vertexColors: true, roughness: 0.35, metalness: 0.05, side: THREE.DoubleSide });
  boat.add(new THREE.Mesh(hullGeometry(), hullMat));

  const teak = teakTexture();
  teak.repeat.set(1, 1);
  const deckMat = new THREE.MeshStandardMaterial({ map: teak, roughness: 0.8 });
  boat.add(new THREE.Mesh(deckGeometry(), deckMat));

  // Falchetta (bordo bianco attorno alla coperta).
  const rail = [];
  for (let i = 0; i <= 64; i++) { const s = i / 64; rail.push(new THREE.Vector3(halfBeam(s) * 0.985, deckY(s) + 0.05, zAt(s))); }
  for (let i = 64; i >= 0; i--) { const s = i / 64; rail.push(new THREE.Vector3(-halfBeam(s) * 0.985, deckY(s) + 0.05, zAt(s))); }
  const railMat = new THREE.MeshStandardMaterial({ color: 0xe9eef3, roughness: 0.4 });
  boat.add(new THREE.Mesh(new THREE.TubeGeometry(new THREE.CatmullRomCurve3(rail, true), 200, 0.045, 6, true), railMat));

  // Tuga: base bianca, fascia di oblò scuri, tetto bianco.
  const white = new THREE.MeshStandardMaterial({ color: 0xf4f7fa, roughness: 0.35 });
  const glass = new THREE.MeshStandardMaterial({ color: 0x0c1621, roughness: 0.1, metalness: 0.6 });
  const yc = deckY(0.5);
  boat.add(slab(2.42, 4.95, 0.8, 0.22, white, yc, -0.15));
  boat.add(slab(2.32, 4.8, 0.76, 0.14, glass, yc + 0.22, -0.15));
  boat.add(slab(2.46, 5.0, 0.82, 0.1, white, yc + 0.36, -0.15));
  const hatchMat = new THREE.MeshStandardMaterial({ color: 0xa9b6c3, roughness: 0.2, metalness: 0.3 });
  boat.add(slab(1.1, 0.9, 0.12, 0.05, hatchMat, yc + 0.5, -1.4));
  boat.add(slab(0.8, 0.6, 0.1, 0.05, hatchMat, yc + 0.5, 0.75));

  // Pozzetto, panche e timone a ruota.
  const cockMat = new THREE.MeshStandardMaterial({ color: 0x8a6240, roughness: 0.85 });
  boat.add(slab(2.6, 2.5, 0.4, 0.01, cockMat, deckY(0.12) + 0.02, 4.08));
  const ped = new THREE.Mesh(new THREE.CylinderGeometry(0.07, 0.09, 0.8, 12), railMat);
  ped.position.set(0, deckY(0.1) + 0.42, 4.55);
  const wheel = new THREE.Mesh(new THREE.TorusGeometry(0.62, 0.035, 8, 40), new THREE.MeshStandardMaterial({ color: 0x404b57, metalness: 0.7, roughness: 0.3 }));
  wheel.position.set(0, deckY(0.1) + 0.85, 4.62);
  boat.add(ped, wheel);

  // Pulpito di prua e pulpito di poppa (tubolare inox).
  const steel = new THREE.MeshStandardMaterial({ color: 0xc9d2db, metalness: 0.8, roughness: 0.25 });
  const pulpit = (pts) => new THREE.Mesh(new THREE.TubeGeometry(new THREE.CatmullRomCurve3(pts.map((p) => new THREE.Vector3(...p))), 40, 0.025, 6), steel);
  boat.add(pulpit([[0.5, 1.4, -4.9], [0.42, 1.9, -5.4], [0, 1.95, -5.95], [-0.42, 1.9, -5.4], [-0.5, 1.4, -4.9]]));
  boat.add(pulpit([[1.35, 1.1, 5.0], [1.25, 1.75, 5.55], [0, 1.8, 5.75], [-1.25, 1.75, 5.55], [-1.35, 1.1, 5.0]]));

  // Albero, crocette, boma, sartiame e vele stanno in un gruppo che si può accorciare
  // in altezza a partire dalla coperta (rig.scale.y), senza cambiare lo scafo.
  const rig = new THREE.Group();
  rig.position.y = yc;
  const rigIn = new THREE.Group();
  rigIn.position.y = -yc;
  rig.add(rigIn);
  boat.add(rig);
  const mastMat = new THREE.MeshStandardMaterial({ color: 0xc3ccd6, metalness: 0.7, roughness: 0.3 });
  const mast = new THREE.Mesh(new THREE.CylinderGeometry(0.07, 0.1, MAST_H - yc, 14), mastMat);
  mast.position.set(0, (MAST_H + yc) / 2, MAST_Z);
  rigIn.add(mast);
  for (const h of [6.2, 11]) {
    const sp = new THREE.Mesh(new THREE.CylinderGeometry(0.03, 0.03, h < 8 ? 2.1 : 1.5, 6), mastMat);
    sp.rotation.z = Math.PI / 2;
    sp.position.set(0, h, MAST_Z + 0.05);
    rigIn.add(sp);
  }
  const boomY = yc + 1.85;
  const boomLen = 5.7;
  const boomPivot = new THREE.Group();
  boomPivot.position.set(0, boomY, MAST_Z);
  const boom = new THREE.Mesh(new THREE.CylinderGeometry(0.07, 0.07, boomLen, 10), mastMat);
  boom.rotation.x = Math.PI / 2;
  boom.position.z = boomLen / 2;
  boomPivot.add(boom);
  rigIn.add(boomPivot);

  // Sartiame.
  const rigMat = new THREE.LineBasicMaterial({ color: 0x8796a6, transparent: true, opacity: 0.7 });
  const line = (a, b) => rigIn.add(new THREE.Line(new THREE.BufferGeometry().setFromPoints([new THREE.Vector3(...a), new THREE.Vector3(...b)]), rigMat));
  const top = [0, MAST_H, MAST_Z];
  line(top, [0, deckY(0.985) + 0.05, -6.05]);       // strallo
  line(top, [0, deckY(0) + 0.1, Z_STERN - 0.05]);   // paterazzo
  for (const sx of [1, -1]) {
    line(top, [sx * 1.05, 11, MAST_Z + 0.05]);
    line([sx * 1.05, 11, MAST_Z + 0.05], [sx * 1.05, 6.2, MAST_Z + 0.05]);
    line([sx * 1.05, 6.2, MAST_Z + 0.05], [sx * 1.7, deckY(0.6) + 0.05, MAST_Z + 0.4]);
    line([0, 6.2, MAST_Z], [sx * 1.7, deckY(0.6) + 0.05, MAST_Z - 0.3]);
  }

  // Vele (randa e fiocco) e versioni ammainate (copriranda, fiocco avvolto).
  const sailMat = new THREE.MeshStandardMaterial({ color: 0xf7f5ef, roughness: 0.7, side: THREE.DoubleSide, transparent: true, opacity: 0.94 });
  const sails = new THREE.Group();
  const main = new THREE.Mesh(sailGeometry(new THREE.Vector3(0, 0.05, 0.1), new THREE.Vector3(0, MAST_H - 0.6 - boomY, 0.1), new THREE.Vector3(0, 0.1, boomLen - 0.15), 0.45), sailMat);
  boomPivot.add(main);
  const jibPivot = new THREE.Group();
  jibPivot.position.set(0, deckY(0.98) + 0.25, -5.95);
  const jib = new THREE.Mesh(sailGeometry(new THREE.Vector3(0, 0, 0), new THREE.Vector3(0, 12.4, 3.65), new THREE.Vector3(0, 0.65, 4.95), 0.4), sailMat);
  jibPivot.add(jib);
  sails.add(jibPivot);
  rigIn.add(sails);
  const coverMat = new THREE.MeshStandardMaterial({ color: 0x1f4f7a, roughness: 0.8 });
  const cover = new THREE.Mesh(new THREE.CapsuleGeometry(0.22, boomLen - 0.8, 4, 12), coverMat);
  cover.rotation.x = Math.PI / 2;
  cover.position.set(0, 0.25, boomLen / 2 - 0.2);
  boomPivot.add(cover);
  const furled = new THREE.Mesh(new THREE.CylinderGeometry(0.05, 0.16, 12.5, 10), coverMat);
  const fs = new THREE.Vector3(0, deckY(0.98) + 0.2, -5.95), fe = new THREE.Vector3(0, 12.8, -2.4);
  furled.position.copy(fs).lerp(fe, 0.5);
  furled.quaternion.setFromUnitVectors(new THREE.Vector3(0, 1, 0), fe.clone().sub(fs).normalize());
  rigIn.add(furled);

  // Mure a sinistra, andatura al lasco: vele a dritta.
  boomPivot.rotation.y = 0.55;
  jibPivot.rotation.y = 0.32;

  // Deriva e timone.
  const keelMat = new THREE.MeshStandardMaterial({ color: 0x1c2733, roughness: 0.6 });
  const keel = new THREE.Mesh(new THREE.BoxGeometry(0.16, 1.8, 1.3), keelMat);
  keel.position.set(0, -1.25, -0.6);
  const bulb = new THREE.Mesh(new THREE.CapsuleGeometry(0.28, 1.5, 4, 12), keelMat);
  bulb.rotation.x = Math.PI / 2;
  bulb.position.set(0, -2.15, -0.45);
  const rudder = new THREE.Mesh(new THREE.BoxGeometry(0.1, 1.4, 0.55), keelMat);
  rudder.position.set(0, -0.75, 4.3);
  boat.add(keel, bulb, rudder);

  return { boat, rig, boomPivot, jibPivot, main, jib, cover, furled };
}

/** Barca a motore (Setup → Barca): stesso stile della barca a vela. Restituisce gli stessi
 *  pezzi di buildSailboat (armo e vele vuoti), così Home e Strada la usano allo stesso modo. */
export function buildMotorboat() {
  const H = MOTOR, { halfBeam, deckY, zAt } = H;
  const boat = new THREE.Group();
  const hullMat = new THREE.MeshStandardMaterial({ vertexColors: true, roughness: 0.35, metalness: 0.05, side: THREE.DoubleSide });
  boat.add(new THREE.Mesh(hullGeometry(H), hullMat));
  const teak = teakTexture();
  const deckMat = new THREE.MeshStandardMaterial({ map: teak, roughness: 0.8 });
  boat.add(new THREE.Mesh(deckGeometry(0.93, 0.012, H), deckMat));

  const white = new THREE.MeshStandardMaterial({ color: 0xf4f7fa, roughness: 0.35 });
  const glass = new THREE.MeshStandardMaterial({ color: 0x0c1621, roughness: 0.1, metalness: 0.6 });
  const steel = new THREE.MeshStandardMaterial({ color: 0xc9d2db, metalness: 0.8, roughness: 0.25 });

  // Falchetta e battagliola inox lungo i lati.
  const rail = [], top = [];
  for (let i = 0; i <= 64; i++) { const s = i / 64; rail.push(new THREE.Vector3(halfBeam(s) * 0.985, deckY(s) + 0.05, zAt(s))); }
  for (let i = 64; i >= 0; i--) { const s = i / 64; rail.push(new THREE.Vector3(-halfBeam(s) * 0.985, deckY(s) + 0.05, zAt(s))); }
  boat.add(new THREE.Mesh(new THREE.TubeGeometry(new THREE.CatmullRomCurve3(rail, true), 200, 0.05, 6, true), white));
  for (let i = 10; i <= 62; i++) { const s = i / 64; top.push(new THREE.Vector3(halfBeam(s) * 0.93, deckY(s) + 0.62, zAt(s))); }
  for (const sx of [1, -1]) {
    const pts = top.map((p) => new THREE.Vector3(p.x * sx, p.y, p.z));
    boat.add(new THREE.Mesh(new THREE.TubeGeometry(new THREE.CatmullRomCurve3(pts), 60, 0.025, 6), steel));
  }
  const pul = [[0.55, deckY(0.93) + 0.6, zAt(0.93)], [0.3, deckY(0.99) + 0.62, -6.05], [-0.3, deckY(0.99) + 0.62, -6.05], [-0.55, deckY(0.93) + 0.6, zAt(0.93)]];
  boat.add(new THREE.Mesh(new THREE.TubeGeometry(new THREE.CatmullRomCurve3(pul.map((p) => new THREE.Vector3(...p))), 30, 0.025, 6), steel));

  // Plancetta di poppa in teak.
  const plat = slab(3.7, 0.8, 0.12, 0.08, deckMat, 0.32, Z_STERN + 0.42);
  boat.add(plat);

  // Cabina: base bianca, parabrezza scuro inclinato, finestrature laterali, tetto rigido che
  // copre anche la plancia di guida.
  const yc = deckY(0.5);
  boat.add(slab(3.2, 4.6, 0.7, 0.55, white, yc, -0.9));
  boat.add(slab(3.05, 4.1, 0.62, 0.5, glass, yc + 0.55, -0.55));
  const ws = new THREE.Mesh(new THREE.BoxGeometry(2.9, 0.9, 0.06), glass);
  ws.position.set(0, yc + 0.85, -2.75); ws.rotation.x = -0.6;
  boat.add(ws);
  boat.add(slab(3.3, 4.9, 0.6, 0.1, white, yc + 1.05, -0.2));
  // Montanti del tetto verso poppa.
  for (const sx of [1, -1]) {
    const p = new THREE.Mesh(new THREE.CylinderGeometry(0.05, 0.05, 1.05, 8), white);
    p.position.set(sx * 1.5, yc + 0.55, 2.15);
    boat.add(p);
  }
  // Prendisole a prua, oblò e verricello.
  const hatchMat = new THREE.MeshStandardMaterial({ color: 0xa9b6c3, roughness: 0.2, metalness: 0.3 });
  boat.add(slab(1.9, 1.4, 0.3, 0.12, new THREE.MeshStandardMaterial({ color: 0xe6e1d4, roughness: 0.9 }), deckY(0.68), -3.6));
  boat.add(slab(0.7, 0.6, 0.1, 0.05, hatchMat, deckY(0.8) + 0.02, -4.75));

  // Pozzetto con divanetto di poppa.
  const cockMat = new THREE.MeshStandardMaterial({ color: 0x8a6240, roughness: 0.85 });
  boat.add(slab(3.4, 3.2, 0.4, 0.01, cockMat, deckY(0.15) + 0.02, 3.6));
  boat.add(slab(3.2, 0.55, 0.2, 0.42, new THREE.MeshStandardMaterial({ color: 0xe6e1d4, roughness: 0.9 }), deckY(0.05), 4.95));

  // Alberetto delle luci con radar sul tetto.
  const mastMat = new THREE.MeshStandardMaterial({ color: 0xc3ccd6, metalness: 0.7, roughness: 0.3 });
  const mast = new THREE.Mesh(new THREE.CylinderGeometry(0.05, 0.07, 1.6, 10), mastMat);
  mast.position.set(0, yc + 1.15 + 0.8, -0.9);
  boat.add(mast);
  const dome = new THREE.Mesh(new THREE.CylinderGeometry(0.32, 0.32, 0.22, 20), white);
  dome.position.set(0, yc + 1.3, 0.3);
  boat.add(dome);

  // Timone e linea d'asse sotto la carena.
  const keelMat = new THREE.MeshStandardMaterial({ color: 0x1c2733, roughness: 0.6 });
  for (const sx of [0.55, -0.55]) {
    const r = new THREE.Mesh(new THREE.BoxGeometry(0.06, 0.5, 0.4), keelMat);
    r.position.set(sx, -0.45, 4.6);
    const prop = new THREE.Mesh(new THREE.CylinderGeometry(0.25, 0.25, 0.06, 14), steel);
    prop.rotation.x = Math.PI / 2; prop.position.set(sx, -0.5, 4.1);
    boat.add(r, prop);
  }

  const none = () => new THREE.Group();
  return { boat, rig: none(), boomPivot: none(), jibPivot: none(), main: none(), jib: none(), cover: none(), furled: none() };
}

/** Luci della barca a motore: fanali sulla prua più alta, fanale di via e fonda sull'alberetto. */
const MOTOR_LIGHTS = {
  starboard: { pos: [0.5, 2.05, -5.45] },
  port: { pos: [-0.5, 2.05, -5.45] },
  stern: { pos: [0, 1.55, 5.78] },
  steaming: { pos: [0, 3.75, -1.05], where: 'Alberetto sul tetto, verso prua' },
  anchor: { pos: [0, 4.35, -0.9], where: 'Testa dell’alberetto' },
};
/** Le luci per il tipo di barca ('sail' o 'motor'). */
export const lightsFor = (kind) => (kind === 'motor' ? LIGHTS.map((l) => ({ ...l, ...MOTOR_LIGHTS[l.id] })) : LIGHTS);

export function createBoat3D(container, { onView, viewShift = 0.16, sky: withSky = false } = {}) {
  const renderer = new THREE.WebGLRenderer({ antialias: true, alpha: true, powerPreference: 'high-performance' });
  renderer.setPixelRatio(Math.min(window.devicePixelRatio, 1.75));
  renderer.outputColorSpace = THREE.SRGBColorSpace;
  renderer.toneMapping = THREE.ACESFilmicToneMapping;
  container.appendChild(renderer.domElement);

  const scene = new THREE.Scene();
  const camera = new THREE.PerspectiveCamera(32, 1, 0.1, 400);
  camera.position.set(31, 14, -30);

  const controls = new OrbitControls(camera, renderer.domElement);
  controls.target.set(0, 6.4, 0);
  controls.enableDamping = true;
  controls.dampingFactor = 0.08;
  controls.enablePan = false;
  controls.minDistance = 16;
  controls.maxDistance = 70;
  controls.minPolarAngle = 0.15;
  controls.maxPolarAngle = Math.PI / 2 - 0.04;
  controls.autoRotate = true;
  controls.autoRotateSpeed = 0.55;

  let idleTimer;
  controls.addEventListener('start', () => { controls.autoRotate = false; clearTimeout(idleTimer); });
  controls.addEventListener('end', () => { idleTimer = setTimeout(() => { controls.autoRotate = true; }, 8000); });

  // Illuminazione d'ambiente: cambia con il tema (giorno/notte).
  const hemi = new THREE.HemisphereLight(0xdfefff, 0x1a2633, 1.1);
  const sun = new THREE.DirectionalLight(0xffffff, 1.6);
  sun.position.set(-12, 30, 14);
  scene.add(hemi, sun);

  // La barca (vela o motore) e le sue luci stanno in un contenitore che rolla e beccheggia.
  const boat = new THREE.Group();
  scene.add(boat);
  let kind = 'sail';
  let model = buildSailboat();
  boat.add(model.boat);

  // ---------- Acqua e settori luci ----------
  const water = new THREE.Mesh(
    new THREE.CircleGeometry(60, 96).rotateX(-Math.PI / 2),
    new THREE.MeshStandardMaterial({ color: 0x0d3a5c, roughness: 0.25, metalness: 0.1, transparent: true, opacity: 0.72 }),
  );
  water.position.y = 0.02;
  water.material.depthWrite = false;
  water.renderOrder = -2;            // l'acqua si disegna per prima, settori e anelli sopra
  scene.add(water);
  const ringMat = new THREE.MeshBasicMaterial({ color: 0x3fb8ff, transparent: true, opacity: 0.12 });
  for (const r of [16, 24, 34]) {
    const ring = new THREE.Mesh(new THREE.RingGeometry(r - 0.04, r + 0.04, 128).rotateX(-Math.PI / 2), ringMat);
    ring.position.y = 0.04;
    ring.renderOrder = -1;
    scene.add(ring);
  }

  const glowTex = glowTexture();
  const lights = new Map();
  for (const l of LIGHTS) {
    const [x, y, z] = l.pos;
    // Corpo del fanale: lente colorata, scura quando spento.
    const lens = new THREE.Mesh(new THREE.SphereGeometry(0.11, 16, 12), new THREE.MeshStandardMaterial({ color: l.color, emissive: l.color, emissiveIntensity: 0, roughness: 0.3 }));
    lens.position.set(x, y, z);
    const housing = new THREE.Mesh(new THREE.BoxGeometry(0.2, 0.18, 0.2), new THREE.MeshStandardMaterial({ color: 0x20262d, roughness: 0.5 }));
    housing.position.set(x, y - 0.14, z);
    // Bagliore visibile solo dentro il settore.
    const glow = new THREE.Sprite(new THREE.SpriteMaterial({ map: glowTex, color: l.color, transparent: true, blending: THREE.AdditiveBlending, depthWrite: false, opacity: 0 }));
    glow.position.set(x, y, z);
    glow.scale.setScalar(2.4);
    const point = new THREE.PointLight(l.color, 0, 5, 2);
    point.position.set(x, y, z);
    // Settore sul mare, centrato sotto la luce.
    const span = l.to - l.from;
    const thetaStart = THREE.MathUtils.degToRad(90 - l.to);
    const sectorMat = new THREE.MeshBasicMaterial({ color: l.color, transparent: true, opacity: 0, blending: THREE.AdditiveBlending, depthWrite: false, side: THREE.DoubleSide });
    const sector = new THREE.Mesh(new THREE.RingGeometry(l.sector - 1.1, l.sector, 96, 1, thetaStart, THREE.MathUtils.degToRad(span)).rotateX(-Math.PI / 2), sectorMat);
    sector.position.set(x, 0.06, z);
    sector.renderOrder = 1;
    boat.add(lens, housing, glow, point, sector);
    lights.set(l.id, { def: l, lens, housing, glow, point, sector, on: false, level: 0, visible: false });
  }

  /** Vela o motore: cambia il modello e sposta le luci dove stanno su quella barca. */
  function setKind(k) {
    k = k === 'motor' ? 'motor' : 'sail';
    if (k === kind) return;
    kind = k;
    boat.remove(model.boat);
    model = k === 'motor' ? buildMotorboat() : buildSailboat();
    boat.add(model.boat);
    for (const l of lightsFor(k)) {
      const s = lights.get(l.id); if (!s) continue;
      const [x, y, z] = l.pos;
      s.def = l;
      s.lens.position.set(x, y, z); s.housing.position.set(x, y - 0.14, z);
      s.glow.position.set(x, y, z); s.point.position.set(x, y, z);
      s.sector.position.set(x, 0.06, z);
    }
    controls.target.y = k === 'motor' ? 2.8 : 6.4;
    if (k === 'sail') setSailsUp(sailsUp);
  }
  function setSailsUp(up) {
    sailsUp = up;
    model.main.visible = model.jib.visible = up;
    model.cover.visible = model.furled.visible = !up;
  }

  let showSectors = true;
  let sailsUp = true;
  // Cielo vero attorno alla barca (Home): stelle, Sole, Luna e pianeti orientati con la prua.
  const sky = withSky ? createSky(scene) : null;
  let theme = 'night';

  // ---------- Barche vicine (AIS e LoRa) come sagome trasparenti sul mare ----------
  // Stanno sul mare, dentro la rosa dei venti, nel loro rilevamento rispetto alla prua; più sono
  // vicine, più sono vicine alla barca e grandi (scala logaritmica: 50 m – 20 km). La distanza
  // vera è scritta accanto. Solo un'indicazione, non un radar.
  // Sagoma morbida: scafo arrotondato (pianta con curve, estrusa con smusso), vele con la balumina
  // curva, albero sottile. Coordinate della pianta: x verso dritta, y verso prua.
  const ghostHull = (() => {
    const sh = new THREE.Shape();
    sh.moveTo(0, -5.4);
    sh.bezierCurveTo(1.5, -5.4, 2.05, -3.5, 2.05, -0.6);
    sh.bezierCurveTo(2.05, 2.4, 1.2, 4.6, 0, 6.2);
    sh.bezierCurveTo(-1.2, 4.6, -2.05, 2.4, -2.05, -0.6);
    sh.bezierCurveTo(-2.05, -3.5, -1.5, -5.4, 0, -5.4);
    const g = new THREE.ExtrudeGeometry(sh, { depth: 0.7, bevelEnabled: true, bevelThickness: 0.45, bevelSize: 0.35, bevelSegments: 4, curveSegments: 24 });
    g.rotateX(-Math.PI / 2); g.translate(0, 0.45, 0); g.computeVertexNormals();
    return g;
  })();
  // Vele nel piano della barca: x verso poppa, y in alto (poi ruotate lungo la chiglia).
  const ghostMain = (() => {
    const sh = new THREE.Shape();
    sh.moveTo(0, 1.9); sh.lineTo(0, 13.2);
    sh.quadraticCurveTo(3.4, 7.2, 4.6, 2.1); sh.quadraticCurveTo(2.3, 1.7, 0, 1.9);
    return new THREE.ShapeGeometry(sh, 20);
  })();
  const ghostJib = (() => {
    const sh = new THREE.Shape();
    sh.moveTo(-5.2, 1.6); sh.lineTo(-0.15, 11.6);
    sh.quadraticCurveTo(-0.4, 5.8, -1.1, 1.9); sh.quadraticCurveTo(-3.2, 1.5, -5.2, 1.6);
    return new THREE.ShapeGeometry(sh, 20);
  })();
  const ghostLight = new THREE.SphereGeometry(0.55, 12, 8);
  const ghostMast = new THREE.CylinderGeometry(0.07, 0.1, 13.4, 8).translate(0, 7.4, -0.6);
  const ghosts = new Map();
  const ghostGroup = new THREE.Group(); scene.add(ghostGroup);
  function ghostMat(col) {
    return new THREE.MeshStandardMaterial({ color: col, emissive: col, emissiveIntensity: 0.35, roughness: 0.55, transparent: true, opacity: 0.4, depthWrite: false, side: THREE.DoubleSide });
  }
  function makeGhost(t) {
    const g = new THREE.Group(), mat = ghostMat(0xcfe6ff);
    g.add(new THREE.Mesh(ghostHull, mat), new THREE.Mesh(ghostMast, mat));
    for (const geo of [ghostMain, ghostJib]) { const sail = new THREE.Mesh(geo, mat); sail.rotation.y = -Math.PI / 2; sail.position.z = -0.6; g.add(sail); }
    // luci di via: verde a dritta e rossa a sinistra verso prua, bianca più chiara a poppa
    for (const [col, x, z] of [[0x22ff66, 1.25, -3.9], [0xff2d2d, -1.25, -3.9], [0xfff8e8, 0, 5.2]]) {
      const l = new THREE.Mesh(ghostLight, new THREE.MeshBasicMaterial({ color: col }));
      l.position.set(x, 1.75, z); g.add(l);
    }
    const label = textSprite('', '#dfeeff', 0.011); label.renderOrder = 2;
    const holder = new THREE.Group(); holder.add(g, label);
    ghostGroup.add(holder);
    return { holder, body: g, mat, label, text: '' };
  }
  function relabel(gh, text, color) {
    if (gh.text === text) return;
    gh.text = text;
    const sp = textSprite(text, color, 0.011); sp.renderOrder = 2;
    gh.holder.remove(gh.label); gh.label.material.map.dispose(); gh.label.material.dispose();
    gh.label = sp; gh.label.position.set(1.2, 8.5, 0); gh.holder.add(sp);
  }
  function setGhosts(list) {
    const seen = new Set();
    for (const t of list.slice(0, 12)) {
      seen.add(t.id);
      let gh = ghosts.get(t.id); if (!gh) { gh = makeGhost(t); ghosts.set(t.id, gh); }
      const k = THREE.MathUtils.clamp(Math.log10(Math.max(50, t.dist) / 50) / Math.log10(400), 0, 1);
      const r = 38 + 16 * k, b = t.bearingRel;
      gh.body.scale.setScalar(0.6 - 0.15 * k);
      gh.holder.position.set(Math.sin(b) * r, 0, -Math.cos(b) * r);
      gh.body.rotation.y = Number.isFinite(t.courseRel) ? -t.courseRel : 0;
      const col = t.alarm ? 0xff4d4d : t.old ? 0x8a96a3 : 0xcfe6ff;
      gh.mat.color.set(col); gh.mat.emissive.set(col); gh.mat.opacity = t.old ? 0.22 : 0.4;
      const nm = t.dist / 1852, d = nm < 0.1 ? `${Math.round(t.dist)} m` : `${nm.toFixed(nm < 10 ? 2 : 1)} NM`;
      relabel(gh, `${t.name} · ${d}`, t.alarm ? '#ff8a8a' : '#dfeeff');
    }
    for (const [id, gh] of ghosts) if (!seen.has(id)) { ghostGroup.remove(gh.holder); gh.mat.dispose(); gh.label.material.map.dispose(); ghosts.delete(id); }
  }
  // Tocco sullo schermo → barca vicina più vicina al dito (sagoma o scritta), entro ~40 px.
  const _pv = new THREE.Vector3();
  function pickGhost(clientX, clientY) {
    const r = renderer.domElement.getBoundingClientRect();
    const scr = (x, y, z) => {
      _pv.set(x, y, z).project(camera);
      return _pv.z > 1 ? null : [r.left + (_pv.x + 1) / 2 * r.width, r.top + (1 - _pv.y) / 2 * r.height];
    };
    const segDist = (a, b) => {
      const vx = b[0] - a[0], vy = b[1] - a[1], l = vx * vx + vy * vy || 1;
      const k = THREE.MathUtils.clamp(((clientX - a[0]) * vx + (clientY - a[1]) * vy) / l, 0, 1);
      return Math.hypot(clientX - a[0] - k * vx, clientY - a[1] - k * vy);
    };
    let best = null, bestD = 40;
    for (const [id, gh] of ghosts) {
      const p = gh.holder.position, h = 13 * gh.body.scale.y;
      const lo = scr(p.x, 0, p.z), hi = scr(p.x, h, p.z), lb = scr(p.x + 1.2, 8.5, p.z);
      if (!lo || !hi) continue;
      let d = segDist(lo, hi);
      if (lb) d = Math.min(d, Math.hypot(clientX - lb[0], clientY - lb[1]) - 20);
      if (d < bestD) { bestD = d; best = id; }
    }
    return best;
  }

  function setSize() {
    const w = container.clientWidth, h = container.clientHeight;
    renderer.setSize(w, h, false);
    camera.aspect = w / h;
    // Su schermi stretti si allontana la camera per non tagliare l'albero.
    camera.fov = w / h < 1 ? 44 : 32;
    // Su schermo largo il pannello luci occupa la destra: si centra la barca nello spazio libero.
    if (w > 900) camera.setViewOffset(w, h, Math.round(viewShift * w), 0, w, h);
    else camera.clearViewOffset();
    camera.updateProjectionMatrix();
  }
  new ResizeObserver(setSize).observe(container);
  setSize();

  function viewerBearing() {
    const p = camera.position;
    return THREE.MathUtils.radToDeg(Math.atan2(p.x, -p.z));
  }

  // Animazione d'ingresso: la camera arriva da lontano.
  const intro = { t: 0, from: new THREE.Vector3(60, 30, -70), to: camera.position.clone() };
  camera.position.copy(intro.from);

  const clock = new THREE.Clock();
  let lastBearing = null;
  function frame() {
    const dt = Math.min(0.05, clock.getDelta());
    const time = clock.elapsedTime;
    if (intro.t < 1) {
      intro.t = Math.min(1, intro.t + dt / 2.2);
      const k = 1 - Math.pow(1 - intro.t, 3);
      camera.position.lerpVectors(intro.from, intro.to, k);
    }
    controls.update(dt);

    // Leggero rollio e beccheggio.
    boat.rotation.z = Math.sin(time * 0.7) * 0.025;
    boat.rotation.x = Math.sin(time * 0.5 + 1) * 0.012;
    boat.position.y = Math.sin(time * 0.9) * 0.05;

    const bearing = viewerBearing();
    for (const s of lights.values()) {
      const target = s.on ? 1 : 0;
      s.level += (target - s.level) * Math.min(1, dt * 8);
      s.visible = s.on && inSector(bearing, s.def);
      // Transizione morbida ai bordi del settore (~2°).
      let edge = 1;
      if (s.def.to - s.def.from < 360) {
        let b = bearing; while (b < s.def.from) b += 360; while (b > s.def.from + 360) b -= 360;
        const d = Math.min(b - s.def.from, s.def.to - b);
        edge = THREE.MathUtils.clamp(d / 2 + 0.5, 0, 1);
      }
      const flicker = 1 + Math.sin(time * 13 + s.def.pos[2]) * 0.02;
      s.lens.material.emissiveIntensity = s.level * (0.6 + 2.4 * edge);
      s.glow.material.opacity = s.level * edge * flicker;
      s.glow.scale.setScalar((s.def.id === 'anchor' || s.def.id === 'steaming' ? 3.2 : 2.4) * (0.8 + 0.2 * edge));
      s.point.intensity = s.level * 2.5;
      s.sector.material.opacity = showSectors ? s.level * 0.38 : 0;
    }
    if (onView) {
      const rounded = Math.round(bearing);
      if (rounded !== lastBearing) { lastBearing = rounded; onView(bearing, [...lights.values()].filter((s) => s.visible).map((s) => s.def.id)); }
    }

    renderer.render(scene, camera);
    requestAnimationFrame(frame);
  }
  requestAnimationFrame(frame);

  // Luci e mare: con il cielo vero seguono il Sole (giorno, crepuscolo, notte), altrimenti il tema.
  function applyLight() {
    const red = theme === 'red';
    const k = sky ? sky.day : theme === 'day' ? 1 : 0;
    hemi.intensity = red ? 0.25 : 0.75 + 0.75 * k;
    sun.intensity = red ? 0.15 : 0.9 + 1.3 * k;
    hemi.color.set(red ? 0xff6a50 : 0xdfefff);
    if (red) water.material.color.set(0x1a0403);
    else water.material.color.copy(new THREE.Color(0x0d3a5c).lerp(new THREE.Color(0x4f8fbf), k));
    ringMat.color.set(red ? 0xff3b2f : k > 0.5 ? 0x0a84ff : 0x3fb8ff);
    renderer.toneMappingExposure = k > 0.5 ? 1.0 : 1.1;
  }
  function setTheme(t) {
    theme = t;
    sky?.setRed(t === 'red');
    applyLight();
  }

  return {
    // Stato acceso/spento: arriva dal bus dati (percorsi lights.nav.*).
    setLights(state) {
      for (const [id, on] of Object.entries(state)) { const s = lights.get(id); if (s) s.on = !!on; }
    },
    setSailsUp,
    setKind,
    get kind() { return kind; },
    setSectors(on) { showSectors = on; },
    setTheme,
    /** Posizione (gradi), prua vera (radianti) e ora per il cielo. */
    setSky(state) {
      if (!sky) return;
      const before = sky.day;
      sky.update(state);
      if (Math.abs(sky.day - before) > 0.01) applyLight();
    },
    skyTimes: () => sky?.times() ?? null,
    /** Barche vicine: [{id, name, dist m, bearingRel rad, courseRel rad, alarm, old}]. */
    setGhosts,
    /** Id della barca vicina sotto il punto toccato (coordinate client), o null. */
    pickGhost,
    get skyDay() { return sky?.day ?? 0; },
    // Viste rapide: rilevamento dell'osservatore rispetto alla prua, in gradi.
    viewFrom(bearingDeg, elevation = 0.2) {
      controls.autoRotate = false;
      clearTimeout(idleTimer);
      const r = camera.position.distanceTo(controls.target);
      const b = THREE.MathUtils.degToRad(bearingDeg);
      intro.from = camera.position.clone();
      intro.to = new THREE.Vector3(Math.sin(b) * r * Math.cos(elevation), controls.target.y + Math.sin(elevation) * r, -Math.cos(b) * r * Math.cos(elevation));
      intro.t = 0;
      idleTimer = setTimeout(() => { controls.autoRotate = true; }, 12000);
    },
    get sailsUp() { return sailsUp; },
  };
}
