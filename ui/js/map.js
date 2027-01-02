import { t as tr, LOCALE, lang } from './i18n.js';
const L = (it, en) => (lang === 'en' ? en : it);
import { notice, noticeActions } from './dialogs.js';
import { decodeMvt, renderTile } from './vector.js';
import { laylineInfo, laylinesFor } from './laylines.js';
import { getUp, setUp, onUpChange, createDirTracker } from './orient.js';
// Carta vera: mappe a tasselli (Web Mercator) su canvas, con barca, traccia, waypoint, rotta e
// barche LoRa vicine. Mappe: "online" (OpenStreetMap, serve internet), "offline" (tasselli
// z/x/y.jpg serviti dal core in /tiles, dalla cartella dati) o "nessuna" (sfondo semplice).
// Le mappe di sfondo non sono carte nautiche: servono a orientarsi, non a navigare.

const D2R = Math.PI / 180;
const TILE = 256;
const MOVING_MS = 0.5 * 0.514444;   // sotto mezzo nodo il COG non dice dove punta la barca

export const TILE_SOURCES = [
  ['online', 'Online (OpenStreetMap, serve internet)'],
  ['vector', 'Vettoriale (mappa nel Raspberry, nitida a ogni zoom)'],
  ['offline', 'Offline (mappe a immagini nel Raspberry)'],
  ['none', 'Nessuna (sfondo semplice)'],
];

function tileUrl(src, z, x, y) {
  if (src === 'online') return `https://tile.openstreetmap.org/${z}/${x}/${y}.png`;
  if (src === 'offline') return `/tiles/${z}/${x}/${y}.jpg`;
  return null;
}

// Livelli sopra la mappa di sfondo. Profondità e linee di profondità li disegna
// deploy/raspberry-pi/scarica-livelli.py dai dati EMODnet Bathymetry (colori per acque basse, linee
// a 2-50 m) e il core li serve sempre da /layers/<id>/z/x/y.png; i segnali OpenSeaMap arrivano dal
// loro server, o dal core con la mappa "Offline". Non sono cartografia ufficiale: servono a orientarsi.
export const LAYERS = [
  { id: 'depth', name: 'Profondità a colori (EMODnet)', credit: 'EMODnet Bathymetry', alpha: 0.85, minZ: 3, maxZ: 11, online: null },
  { id: 'contours', name: 'Linee di profondità (EMODnet)', credit: 'EMODnet Bathymetry', alpha: 1, minZ: 8, maxZ: 12, online: null },
  { id: 'seamark', name: 'Segnali, boe e fari (OpenSeaMap)', credit: 'OpenSeaMap', alpha: 1, minZ: 9, maxZ: 15, online: (z, x, y) => `https://tiles.openseamap.org/seamark/${z}/${x}/${y}.png` },
];
let layersOn = { depth: false, contours: false, seamark: true };
try { Object.assign(layersOn, JSON.parse(localStorage.getItem('nc.layers') || '{}')); } catch { /* ignorato */ }
// Il Setup → Mappe decide quali livelli si possono usare a bordo (tutti, se non dice niente);
// ogni schermo poi accende e spegne quelli permessi dalla scheda Mappe di Rotte.
const layersAvail = {};
export const layerAvailable = (id) => layersAvail[id] !== false;
const isOn = (id) => layerAvailable(id) && !!layersOn[id];
fetch('/api/v1/setup', { cache: 'no-store' }).then((r) => r.json()).then((c) => {
  const l = c?.maps?.layers || {};
  for (const x of LAYERS) layersAvail[x.id] = l[x.id]?.on !== false;
  for (const m of instances) m.sourceChanged();
}).catch(() => { /* senza core: tutti disponibili */ });
export const layerOn = (id) => !!layersOn[id];
export function setLayer(id, on) {
  layersOn[id] = !!on;
  try { localStorage.setItem('nc.layers', JSON.stringify(layersOn)); } catch { /* ignorato */ }
  for (const m of instances) m.sourceChanged();
}
function layerUrl(l, z, x, y) {
  if (z < l.minZ) return null;
  return src === 'offline' || !l.online ? `/layers/${l.id}/${z}/${x}/${y}.png` : l.online(z, x, y);
}

const world = (z) => TILE * 2 ** z;
const lonToX = (lon, z) => (lon + 180) / 360 * world(z);
const latToY = (lat, z) => {
  const r = Math.max(-85.0511, Math.min(85.0511, lat)) * D2R;
  return (1 - Math.log(Math.tan(r) + 1 / Math.cos(r)) / Math.PI) / 2 * world(z);
};
const xToLon = (x, z) => x / world(z) * 360 - 180;
const yToLat = (y, z) => Math.atan(Math.sinh(Math.PI * (1 - 2 * y / world(z)))) / D2R;

// Tutte le carte aperte usano la stessa mappa di sfondo: cambiarla in una vista cambia anche le altre.
const instances = new Set();
let src = 'online';
try { src = localStorage.getItem('nc.tiles') || 'online'; } catch { /* ignorato */ }
export function setTileSource(s) {
  src = s;
  try { localStorage.setItem('nc.tiles', s); } catch { /* ignorato */ }
  for (const m of instances) m.sourceChanged();
}
export const tileSource = () => src;
/** Dati del simulatore (o non verificati): ogni carta lo scrive ben visibile. false | 'sim' | 'unknown' */
let simulated = false;
export function setSimulated(on) {
  if (on === simulated) return;
  simulated = on;
  for (const m of instances) m.redraw();
}
/** Un tassello che non arriva si richiede di nuovo dopo questo tempo. */
const RETRY_MS = 20000;
const MAX_LOADING = 3;
let loadingTiles = 0;
/** Dove manca la mappa: grigio neutro, mai l'azzurro del mare. */
const NO_MAP = '#7d8288';

// Mappa vettoriale: zoom massimo del file (oltre si ingrandiscono i vettori), tasselli MVT già
// letti (condivisi dagli zoom più alti) e tasselli disegnati per lo schermo.
let vecMaxZ = 15;
fetch('/api/v1/maps', { cache: 'no-store' }).then((r) => r.json()).then((m) => {
  if (m?.vector?.maxZoom) { vecMaxZ = m.vector.maxZoom; for (const i of instances) i.sourceChanged(); }
}).catch(() => { /* senza core: 15 */ });
const vecData = new Map();   // "sz/sx/sy" -> { layers | null, bad, t, pending }
const vecTiles = new Map();  // "z/x/y" -> canvas
function vecSource(z, x, y) {
  const sz = Math.min(z, vecMaxZ), f = 2 ** (z - sz);
  return [sz, Math.floor(x / f), Math.floor(y / f)];
}
function loadVec(sz, sx, sy) {
  const key = `${sz}/${sx}/${sy}`;
  let d = vecData.get(key);
  if (d && d.bad && Date.now() - d.t > RETRY_MS) { vecData.delete(key); d = null; }
  if (d) return d;
  if (loadingTiles >= MAX_LOADING) return null;
  loadingTiles++;
  d = { layers: null, bad: false, t: Date.now(), pending: true };
  vecData.set(key, d);
  if (vecData.size > 80) vecData.delete(vecData.keys().next().value);
  const ctl = new AbortController();
  const timer = setTimeout(() => ctl.abort(), 10000);
  fetch(`/vtiles/${key}`, { signal: ctl.signal })
    .then((r) => { if (!r.ok) throw new Error(r.status); return r.arrayBuffer(); })
    .then((b) => { d.layers = decodeMvt(b); })
    .catch(() => { d.bad = true; d.t = Date.now(); })
    .finally(() => { clearTimeout(timer); d.pending = false; loadingTiles--; for (const m of instances) m.redraw(); });
  return d;
}

const css = (name, fallback) => getComputedStyle(document.documentElement).getPropertyValue(name).trim() || fallback;

/**
 * opts.onFollowChange(on), opts.onTapWaypoint(id), opts.onLongPress({lat, lon}),
 * opts.onMoveWaypoint(id, {lat, lon}, from): se c'è, un waypoint (non MOB) tenuto premuto mezzo
 * secondo si solleva, segue il dito e si posa dove il dito si alza; la carta intanto resta ferma.
 * opts.onTap({lat, lon}): tocco sul mare, lontano dai waypoint.
 * opts.onTapRoute(i, {lat, lon}): tocco sul tratteggiato della rotta, tra il punto i e i+1 di
 * data.route; il punto passato è quello del tratto più vicino al dito.
 * api.setOverlay(fn): fn(ctx, {w, h, px(lat, lon), ll(x, y)}) disegna sopra la carta (meteo, piano).
 */
/** Scheda di una barca AIS o LoRa toccata sulla carta. */
export function targetCard(t, own) {
  const nf = (v, d) => Number(v).toLocaleString(LOCALE, { minimumFractionDigits: d, maximumFractionDigits: d });
  const deg = (r) => `${String(Math.round(((r * 180) / Math.PI + 360) % 360)).padStart(3, '0')}°`;
  const rows = [];
  if (t.src === 'ais' && t.mmsi) rows.push(['MMSI', t.mmsi]);
  if (t.callsign) rows.push(['Nominativo', t.callsign]);
  if (t.kind) rows.push(['Tipo', `${tr(t.kind)}${t.cls ? ` · ${L('classe', 'class')} ${t.cls}` : ''}`]);
  if (t.lora) rows.push(['LoRa', t.src === 'ais' ? 'anche col nostro sistema' : 'barca col nostro sistema']);
  if (Number.isFinite(t.sog)) rows.push(['Velocità', `${nf(t.sog * 1.943844, 1)} kn`]);
  if (Number.isFinite(t.cog) && t.sog > MOVING_MS) rows.push(['Rotta', deg(t.cog)]);
  if (Number.isFinite(t.heading)) rows.push(['Prua', deg(t.heading)]);
  if (own && Number.isFinite(own.lat)) {
    const R = Math.PI / 180, p1 = own.lat * R, p2 = t.lat * R, dl = (t.lon - own.lon) * R;
    const m = 2 * 6371000 * Math.asin(Math.sqrt(Math.sin((p2 - p1) / 2) ** 2 + Math.cos(p1) * Math.cos(p2) * Math.sin(dl / 2) ** 2));
    const brg = Math.atan2(Math.sin(dl) * Math.cos(p2), Math.cos(p1) * Math.sin(p2) - Math.sin(p1) * Math.cos(p2) * Math.cos(dl));
    rows.push(['Distanza', `${nf(m / 1852, 2)} NM · ${L('rilevamento', 'bearing')} ${deg(brg)}`]);
  }
  if (t.cpaValid && t.tcpa > 0) {
    rows.push(['CPA', `${nf(t.cpa, 2)} NM (${Math.round(t.cpa * 1852)} m)`]);
    rows.push(['TCPA', t.tcpa < 60 ? `${Math.round(t.tcpa)} s` : `${Math.round(t.tcpa / 60)} min`]);
  } else rows.push(['CPA', L('si allontana o è ferma', 'moving away or stopped')]);
  if (Number.isFinite(t.ageS)) rows.push(['Ultimo dato', t.ageS < 60 ? `${t.ageS} ${L('s fa', 's ago')}` : `${Math.round(t.ageS / 60)} ${L('min fa', 'min ago')}`]);
  const esc = (x) => String(x).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);
  const html = `${t.alarm ? '<p class="tc-alarm"><b>RISCHIO COLLISIONE</b></p>' : ''}${t.sim ? '<p class="muted-s">bersaglio simulato</p>' : ''}
    <table class="tc-table">${rows.map(([k, v]) => `<tr><td>${k}</td><td><b>${esc(v)}</b></td></tr>`).join('')}</table>`;
  noticeActions(t.name || (t.src === 'ais' ? `MMSI ${t.mmsi}` : 'Barca'), html, [['look', '📷 Guarda']])
    .then((v) => { if (v === 'look') lookAt(t); });
}

/** "Guarda": una telecamera col brandeggio si gira verso la nave e la segue (in dimostrazione la
 *  telecamera finta la disegna). Si vede nella finestrella telecamera, che si chiude con la ✕. */
export async function lookAt(t) {
  let r = null;
  try { r = await fetch('/api/v1/camalarm/look', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ mmsi: t.mmsi }) }); } catch { r = null; }
  if (r?.ok) return;
  const j = r ? await r.json().catch(() => ({})) : {};
  notice('Telecamera', `<p>${String(j.error || 'Il Raspberry non risponde, riprova').replace(/[&<>]/g, '')}</p>`);
}

export function createMap(container, opts = {}) {
  const cv = document.createElement('canvas');
  cv.className = 'map-canvas';
  container.appendChild(cv);
  const c = cv.getContext('2d');

  const view = { lat: 43.7, lon: 10.3, z: 13, follow: true, crosshair: false };
  // Orientamento (orient.js): nord, prua o rotta in alto, lo stesso del radar.
  let upMode = getUp();
  const upDir = createDirTracker();
  const offUp = onUpChange((m) => { upMode = m; dirty = true; });
  let rot = 0; // radianti: di quanto è girata la carta (la direzione in alto)
  const data = {
    own: null,          // { lat, lon, heading rad, cog rad, sog m/s, stale, est, errM }
    targets: [],        // barche LoRa e navi AIS (ais.targets): { name, lat, lon, cog rad, sog m/s, alarm, src }
    wps: [], dest: null, route: [], track: [], showTrack: true,
    anchor: null,       // { lat, lon, radius m, alarm }
    external: [],       // nodi della rete esterna (external.js): posizioni indicative, niente allarmi
  };
  const tiles = new Map();
  let dirty = true;
  // Waypoint in spostamento (segue il dito) e appena posato (finché il salvataggio non torna).
  let drag = null, placed = null;
  const at = (p) => (drag && p.id === drag.id ? drag : placed && p.id === placed.id ? placed : p);
  let missing = 0;      // tasselli visibili che non sono arrivati
  let waiting = 0;      // tasselli visibili in attesa del loro turno per caricarsi
  // Si ridisegna ogni tanto anche da fermi, per riprovare i tasselli mancanti.
  setInterval(() => { if (missing) dirty = true; }, RETRY_MS / 2);

  function getTile(z, x, y, layer = null) {
    const n = 2 ** z;
    if (y < 0 || y >= n) return null;
    const xx = ((x % n) + n) % n;
    if (!layer && src === 'vector') return vecTile(z, xx, y);
    const url = layer ? layerUrl(layer, z, xx, y) : tileUrl(src, z, xx, y);
    if (!url) return null;
    let e = tiles.get(url);
    if (e && e.bad && Date.now() - e.t > RETRY_MS) { tiles.delete(url); e = null; }
    if (!e) {
      // Poche immagini in caricamento alla volta, ognuna con un limite di tempo: le connessioni
      // del browser restano libere per il resto (MOB, ancora, waypoint).
      // in attesa del suo turno: non è "mancante" (niente avviso), arriverà
      if (loadingTiles >= MAX_LOADING) { waiting++; return null; }
      loadingTiles++;
      e = { img: new Image(), ok: false, bad: false, t: Date.now() };
      let done = false;
      // un posto libero: tutte le carte ridisegnano, così i tasselli in attesa partono
      const end = () => { if (!done) { done = true; loadingTiles--; dirty = true; for (const m of instances) m.redraw(); } };
      e.img.onload = () => { e.ok = true; end(); };
      e.img.onerror = () => { e.bad = true; e.t = Date.now(); end(); };
      setTimeout(() => { if (!done) { e.bad = true; e.t = Date.now(); e.img.src = ''; end(); } }, 10000);
      e.img.src = url;
      tiles.set(url, e);
      if (tiles.size > 500) tiles.delete(tiles.keys().next().value);
    }
    // un livello che manca (zona non scaricata, niente segnali) non fa scattare l'avviso "mappa non disponibile"
    if (e.bad) { if (!layer) missing++; } else if (!e.ok) waiting++;
    return e.ok ? e.img : null;
  }

  function vecTile(z, x, y) {
    const key = `${z}/${x}/${y}`;
    const done = vecTiles.get(key);
    if (done) return done;
    const [sz, sx, sy] = vecSource(z, x, y);
    const d = loadVec(sz, sx, sy);
    if (!d || d.pending) { waiting++; return null; }
    if (d.bad) { missing++; return null; }
    const cv = renderTile(d.layers, z, x, y, sz, sx, sy, Math.min(2, window.devicePixelRatio || 1));
    vecTiles.set(key, cv);
    if (vecTiles.size > 120) vecTiles.delete(vecTiles.keys().next().value);
    return cv;
  }

  // Mappa offline con un buco (tassello mai scaricato): si usa un pezzo ingrandito del tassello
  // di uno zoom più basso che c'è, così non resta un quadrato grigio. È solo meno nitido.
  function isBad(z, x, y) {
    const n = 2 ** z, xx = ((x % n) + n) % n;
    return !!tiles.get(tileUrl(src, z, xx, y))?.bad;
  }
  function fillFromParent(z, x, y, dx, dy) {
    for (let k = 1; k <= 6 && z - k >= 0; k++) {
      const f = 2 ** k, px = Math.floor(x / f), py = Math.floor(y / f);
      const before = missing;
      const img = getTile(z - k, px, py);
      missing = before;  // il tassello più grande che manca non conta: conta solo quello vero
      if (img) {
        const size = TILE / f;
        c.drawImage(img, (x - px * f) * size, (y - py * f) * size, size, size, dx, dy, TILE, TILE);
        missing = Math.max(0, missing - 1);  // coperto: niente avviso "mappa non disponibile"
        return;
      }
      if (!isBad(z - k, px, py)) return;  // in arrivo: si riprova al prossimo disegno
    }
  }

  // Coordinate schermo di un punto, rispetto al centro della vista.
  // Con la prua in alto la carta gira attorno al centro dello schermo.
  function proj(lat, lon) {
    const dx = lonToX(lon, view.z) - lonToX(view.lon, view.z), dy = latToY(lat, view.z) - latToY(view.lat, view.z);
    const cr = Math.cos(rot), sr = Math.sin(rot);
    return [cv.clientWidth / 2 + dx * cr + dy * sr, cv.clientHeight / 2 - dx * sr + dy * cr];
  }
  // Spostamento sullo schermo → spostamento sulla carta (in pixel del livello di zoom).
  function toWorld(sx, sy) {
    const cr = Math.cos(rot), sr = Math.sin(rot);
    return [sx * cr - sy * sr, sx * sr + sy * cr];
  }
  function unproj(px, py) {
    const [dx, dy] = toWorld(px - cv.clientWidth / 2, py - cv.clientHeight / 2);
    return { lat: yToLat(latToY(view.lat, view.z) + dy, view.z), lon: xToLon(lonToX(view.lon, view.z) + dx, view.z) };
  }
  function fit() {
    const dpr = window.devicePixelRatio || 1;
    const w = container.clientWidth, h = container.clientHeight;
    if (cv.width !== Math.round(w * dpr) || cv.height !== Math.round(h * dpr)) {
      cv.width = Math.round(w * dpr); cv.height = Math.round(h * dpr);
      cv.style.width = w + 'px'; cv.style.height = h + 'px';
    }
    c.setTransform(dpr, 0, 0, dpr, 0, 0);
    return [w, h];
  }

  function boatPath(s) {
    c.beginPath();
    c.moveTo(0, -16 * s); c.bezierCurveTo(6 * s, -10 * s, 8 * s, 0, 7 * s, 9 * s);
    c.lineTo(5 * s, 14 * s); c.lineTo(-5 * s, 14 * s); c.lineTo(-7 * s, 9 * s);
    c.bezierCurveTo(-8 * s, 0, -6 * s, -10 * s, 0, -16 * s); c.closePath();
  }

  function label(text, x, y, color) {
    c.font = '600 13px system-ui, sans-serif';
    c.lineJoin = 'round'; c.lineWidth = 3; c.strokeStyle = 'rgba(0,0,0,0.55)'; c.strokeText(text, x, y);
    c.fillStyle = color; c.fillText(text, x, y);
  }

  function draw() {
    if (!container.isConnected || !container.offsetParent) return;
    const [w, h] = fit();
    const accent = css('--accent', '#3aa0ff');
    c.fillStyle = NO_MAP;
    c.fillRect(0, 0, w, h);
    missing = 0;
    waiting = 0;
    rot = upDir.up(upMode, data.own);
    // Carta girata: si disegna un quadrato che copre anche gli angoli dello schermo.
    const R = rot ? Math.ceil(Math.hypot(w, h) / 2) : 0;
    const hw = rot ? R : w / 2, hh = rot ? R : h / 2;
    c.save();
    if (rot) { c.translate(w / 2, h / 2); c.rotate(-rot); c.translate(-w / 2, -h / 2); }

    // Tasselli
    if (src !== 'none') {
      const z = view.z;
      const cx = lonToX(view.lon, z) - w / 2, cy = latToY(view.lat, z) - h / 2;
      for (let tx = Math.floor((cx + w / 2 - hw) / TILE); tx * TILE < cx + w / 2 + hw; tx++) {
        for (let ty = Math.floor((cy + h / 2 - hh) / TILE); ty * TILE < cy + h / 2 + hh; ty++) {
          const img = getTile(z, tx, ty);
          if (img) c.drawImage(img, tx * TILE - cx, ty * TILE - cy, TILE, TILE);
          else if (src === 'offline' && isBad(z, tx, ty)) fillFromParent(z, tx, ty, tx * TILE - cx, ty * TILE - cy);
        }
      }
    }
    // Livelli (profondità, linee, segnali) sopra lo sfondo, anche senza mappa di sfondo
    {
      const z = view.z;
      const cx = lonToX(view.lon, z) - w / 2, cy = latToY(view.lat, z) - h / 2;
      for (const l of LAYERS) {
        if (!isOn(l.id)) continue;
        c.globalAlpha = l.alpha;
        // oltre il suo dettaglio massimo il livello si ingrandisce (i dati non hanno più dettaglio)
        const zz = Math.min(z, l.maxZ), T = TILE * 2 ** (z - zz);
        for (let tx = Math.floor((cx + w / 2 - hw) / T); tx * T < cx + w / 2 + hw; tx++) {
          for (let ty = Math.floor((cy + h / 2 - hh) / T); ty * T < cy + h / 2 + hh; ty++) {
            const img = getTile(zz, tx, ty, l);
            if (img) c.drawImage(img, tx * T - cx, ty * T - cy, T, T);
          }
        }
        c.globalAlpha = 1;
      }
    }
    c.restore();

    const line = (pts, color, width, dash) => {
      if (pts.length < 2) return;
      c.beginPath();
      pts.forEach((p, i) => { const q = at(p); const [x, y] = proj(q.lat, q.lon); i ? c.lineTo(x, y) : c.moveTo(x, y); });
      c.setLineDash(dash || []); c.strokeStyle = color; c.lineWidth = width; c.stroke(); c.setLineDash([]);
    };

    // Traccia
    if (data.showTrack) line(data.track, '#e0457b', 2.5);
    // Rotta seguita
    line(data.route, '#7b3fe4', 3, [10, 6]);
    // Linea verso la destinazione
    const dest = data.wps.find((p) => p.id === data.dest);
    if (dest && data.own) line([data.own, at(dest)], '#ff8a00', 2.5, [6, 6]);
    // Laylines verso il waypoint (verde il bordo di dritta, rosso quello di sinistra)
    const li = dest && data.own && Number.isFinite(data.own.lat) ? laylineInfo() : null;
    if (li) {
      const q = at(dest), o = data.own;
      const cl = Math.cos(q.lat * D2R);
      const dy = (o.lat - q.lat) * 111120, dx = (o.lon - q.lon) * 111120 * cl;
      const btw = (Math.atan2(-dx, -dy) / D2R + 360) % 360;
      const ll = laylinesFor(li, btw);
      const lenM = Math.max(Math.hypot(dx, dy) * 1.6, 1852);
      const [x0, y0] = proj(q.lat, q.lon);
      for (const [brg, col, name] of [[ll.starboard, '#3fd07f', tr('dritta')], [ll.port, '#ff5d5d', tr('sinistra')]]) {
        const la = q.lat + lenM * Math.cos(brg * D2R) / 111120, lo = q.lon + lenM * Math.sin(brg * D2R) / (111120 * cl);
        const [x1, y1] = proj(la, lo);
        c.beginPath(); c.moveTo(x0, y0); c.lineTo(x1, y1);
        c.setLineDash([12, 7]); c.lineWidth = 4.5; c.strokeStyle = 'rgba(0,0,0,.35)'; c.stroke();
        c.lineWidth = 2.5; c.strokeStyle = col; c.stroke(); c.setLineDash([]);
        const f = Math.min(0.5, 110 / Math.max(1, Math.hypot(x1 - x0, y1 - y0)));
        label(`layline ${name}`, x0 + (x1 - x0) * f + 6, y0 + (y1 - y0) * f - 6, col);
      }
    }
    // Cerchio di arrivo (0,05 NM, 50 m in simulazione): entrandoci la navigazione passa al waypoint successivo.
    if (dest && data.route.length > 1) {
      const q = at(dest); const [x, y] = proj(q.lat, q.lon);
      const r = (data.arrivalM || 0.05 * 1852) / (156543.03 * Math.cos(q.lat * D2R) / 2 ** view.z);
      if (r > 6) { c.beginPath(); c.arc(x, y, r, 0, Math.PI * 2); c.setLineDash([4, 4]); c.strokeStyle = 'rgba(255,138,0,.7)'; c.lineWidth = 1.5; c.stroke(); c.setLineDash([]); }
    }

    // Ancora: cerchio di guardia
    const a = data.anchor;
    if (a && Number.isFinite(a.lat)) {
      const [x, y] = proj(a.lat, a.lon);
      const r = a.radius / (156543.03 * Math.cos(a.lat * D2R) / 2 ** view.z);
      const col = a.alarm ? '#ff4d4d' : '#3fd07f';
      c.beginPath(); c.arc(x, y, Math.max(r, 4), 0, Math.PI * 2);
      c.fillStyle = a.alarm ? 'rgba(255,77,77,0.18)' : 'rgba(63,208,127,0.14)'; c.fill();
      c.lineWidth = 2.5; c.strokeStyle = col; c.setLineDash([8, 5]); c.stroke(); c.setLineDash([]);
      c.font = '700 20px system-ui, sans-serif'; c.textAlign = 'center';
      c.fillStyle = col; c.fillText('⚓', x, y + 7); c.textAlign = 'start';
    }

    // Waypoint (MOB in rosso, ben visibile)
    for (const p0 of data.wps) {
      const p = { ...p0, ...(at(p0) !== p0 ? { lat: at(p0).lat, lon: at(p0).lon } : {}) };
      const [x, y] = proj(p.lat, p.lon);
      if (x < -50 || y < -50 || x > w + 50 || y > h + 50) continue;
      if (p.mob) {
        c.beginPath(); c.arc(x, y, 16, 0, Math.PI * 2); c.lineWidth = 3; c.strokeStyle = '#ff2d2d'; c.stroke();
        c.beginPath(); c.arc(x, y, 9, 0, Math.PI * 2); c.fillStyle = '#ff2d2d'; c.fill();
        c.lineWidth = 2; c.strokeStyle = '#fff'; c.stroke();
        label(p.name, x + 20, y + 5, '#ffb3b3');
        continue;
      }
      if (drag && p.id === drag.id) {
        c.beginPath(); c.arc(x, y, 22, 0, Math.PI * 2); c.fillStyle = 'rgba(255,210,63,0.25)'; c.fill();
        c.lineWidth = 2; c.strokeStyle = '#ffd23f'; c.stroke();
      }
      c.beginPath(); c.arc(x, y, p.id === data.dest ? 9 : 7, 0, Math.PI * 2);
      c.fillStyle = p.id === data.dest ? '#ff8a00' : '#ffd23f'; c.fill();
      c.lineWidth = 2; c.strokeStyle = '#1a1a1a'; c.stroke();
      label(p.name, x + 11, y + 5, '#fff');
    }

    // Nodi della rete esterna: rombo viola, più tenue se vecchi, cerchio tratteggiato dove la
    // posizione è dichiarata imprecisa. Sotto le barche vere, che contano di più.
    for (const n of data.external) {
      const [x, y] = proj(n.lat, n.lon);
      if (x < -200 || y < -200 || x > w + 200 || y > h + 200) continue;
      c.save();
      c.globalAlpha = Date.now() / 1000 - n.sentito > 7200 ? 0.5 : 0.95;
      const r = (n.precisione_m || 0) / (156543.03 * Math.cos(n.lat * D2R) / 2 ** view.z);
      if (r > 14) {
        c.beginPath(); c.arc(x, y, Math.min(r, 4 * (w + h)), 0, Math.PI * 2);
        c.setLineDash([3, 6]); c.lineWidth = 1.5; c.strokeStyle = '#b18cff'; c.stroke(); c.setLineDash([]);
      }
      c.beginPath(); c.moveTo(x, y - 7); c.lineTo(x + 7, y); c.lineTo(x, y + 7); c.lineTo(x - 7, y); c.closePath();
      c.fillStyle = '#b18cff'; c.fill(); c.lineWidth = 1.5; c.strokeStyle = '#111'; c.stroke();
      label(n.sigla, x + 11, y + 5, '#d8c6ff');
      c.restore();
    }

    // Barche LoRa (verdi) e navi AIS (azzurre) vicine
    for (const t of data.targets) {
      if (!Number.isFinite(t.lat)) continue;
      const [x, y] = proj(t.lat, t.lon);
      const color = t.alarm ? '#ff4d4d' : t.src === 'ais' ? '#4fc3f7' : '#3fd07f';
      c.save(); c.translate(x, y);
      if (Number.isFinite(t.cog) && t.sog > MOVING_MS) {   // cog in radianti, sog in m/s
        c.rotate(t.cog - rot);
        c.beginPath(); c.moveTo(0, 0); c.lineTo(0, -Math.min(120, t.sog * 1.943844 * 10));
        c.strokeStyle = color; c.lineWidth = 2; c.stroke();
        c.beginPath(); c.moveTo(0, -11); c.lineTo(7, 8); c.lineTo(-7, 8); c.closePath();
      } else {
        c.beginPath(); c.arc(0, 0, 7, 0, Math.PI * 2);
      }
      c.fillStyle = color; c.fill(); c.lineWidth = 2; c.strokeStyle = '#111'; c.stroke();
      c.restore();
      label(t.name || (t.src === 'ais' ? `MMSI ${t.mmsi}` : '?'), x + 12, y - 8, color);
    }

    // La nostra barca: prua se c'è, altrimenti COG in movimento, altrimenti un cerchio.
    const o = data.own;
    if (o && Number.isFinite(o.lat)) {
      const [x, y] = proj(o.lat, o.lon);
      const moving = Number.isFinite(o.cog) && Number.isFinite(o.sog) && o.sog >= MOVING_MS;
      const dir = Number.isFinite(o.heading) ? o.heading : moving ? o.cog : null;
      // Posizione stimata (GPS perso): barca arancione dentro il cerchio d'incertezza.
      const fill = o.stale ? '#8a8f98' : o.est ? '#ff9f1a' : accent;
      if (o.est && Number.isFinite(o.errM)) {
        const r = o.errM / (156543.03 * Math.cos(o.lat * D2R) / 2 ** view.z);
        if (r > 24) {
          c.beginPath(); c.arc(x, y, Math.min(r, 4 * (w + h)), 0, Math.PI * 2);
          c.fillStyle = 'rgba(255,159,26,0.12)'; c.fill();
          c.setLineDash([8, 6]); c.lineWidth = 2; c.strokeStyle = '#ff9f1a'; c.stroke(); c.setLineDash([]);
        }
      }
      if (moving && !o.stale) {
        const len = Math.min(200, o.sog * 1.943844 * 10);
        c.save(); c.translate(x, y); c.rotate(o.cog - rot);
        c.beginPath(); c.moveTo(0, 0); c.lineTo(0, -len); c.strokeStyle = fill; c.lineWidth = 2; c.setLineDash([4, 4]); c.stroke();
        c.restore(); c.setLineDash([]);
      }
      c.save(); c.translate(x, y);
      c.beginPath(); c.arc(0, 0, 22, 0, Math.PI * 2); c.fillStyle = 'rgba(58,160,255,0.18)'; c.fill();
      if (dir === null) {
        c.beginPath(); c.arc(0, 0, 8, 0, Math.PI * 2);
      } else {
        c.rotate(dir - rot); boatPath(1.1);
      }
      c.fillStyle = fill; c.fill(); c.lineWidth = 2; c.strokeStyle = '#fff'; c.stroke();
      c.restore();
      if (dir !== null && !Number.isFinite(o.heading)) label('COG', x + 18, y + 4, '#fff');
      if (o.stale) label(tr('posizione non aggiornata'), x + 18, y - 14, '#ffb3b3');
      if (o.est && !o.stale) label(`${tr('STIMATA')}${Number.isFinite(o.errM) ? ` ±${o.errM >= 1000 ? `${(o.errM / 1852).toFixed(1)} NM` : `${Math.round(o.errM)} m`}` : ''}`, x + 18, y - 14, '#ffc266');
    } else {
      c.fillStyle = 'rgba(0,0,0,0.55)'; c.fillRect(w / 2 - 120, 14, 240, 30);
      label(tr('Nessuna posizione GPS'), w / 2 - 82, 34, '#fff');
    }

    // Mirino al centro (per aggiungere un waypoint)
    if (view.crosshair) {
      c.strokeStyle = '#ff8a00'; c.lineWidth = 2;
      c.beginPath(); c.moveTo(w / 2 - 16, h / 2); c.lineTo(w / 2 + 16, h / 2); c.moveTo(w / 2, h / 2 - 16); c.lineTo(w / 2, h / 2 + 16); c.stroke();
    }

    // Con la carta girata una freccia indica dov'è il nord.
    if (rot) {
      c.save(); c.translate(w - 100, 44); c.rotate(-rot);
      c.beginPath(); c.moveTo(0, -16); c.lineTo(7, 8); c.lineTo(0, 3); c.lineTo(-7, 8); c.closePath();
      c.fillStyle = '#ff4d4d'; c.fill(); c.lineWidth = 2; c.strokeStyle = '#fff'; c.stroke();
      c.rotate(rot); label('N', -5, 30, '#fff');
      c.restore();
    }

    // Scala
    const mPerPx = 156543.03 * Math.cos(view.lat * D2R) / 2 ** view.z;
    const steps = [10, 20, 50, 100, 200, 500, 926, 1852, 3704, 9260, 18520, 37040, 92600];
    const m = steps.find((s) => s / mPerPx >= 70) || steps[steps.length - 1];
    const px = m / mPerPx;
    c.fillStyle = 'rgba(20,30,45,0.55)'; c.fillRect(w - 30 - px, h - 46, px + 20, 34);
    c.strokeStyle = '#fff'; c.lineWidth = 2;
    c.beginPath(); c.moveTo(w - 20 - px, h - 26); c.lineTo(w - 20 - px, h - 20); c.lineTo(w - 20, h - 20); c.lineTo(w - 20, h - 26); c.stroke();
    label(m >= 926 ? `${(m / 1852).toFixed(m >= 1852 ? 0 : 1)} NM` : `${m} m`, w - 20 - px, h - 30, '#fff');
    // si citano solo i livelli che a questo zoom si vedono davvero
    const shown = LAYERS.filter((l) => isOn(l.id) && view.z >= l.minZ);
    const credits = [src === 'online' ? '© OpenStreetMap' : src === 'vector' ? '© OpenStreetMap · Protomaps' : '', ...new Set(shown.map((l) => l.credit))].filter(Boolean);
    if (credits.length) label(`${credits.join(' · ')}${shown.length ? ` · ${tr('non cartografia ufficiale')}` : ''}`, 10, h - 10, '#fff');
    if (overlay) {
      c.save();
      try { overlay(c, { w, h, px: proj, ll: unproj }); } catch (err) { console.warn('overlay', err); }
      c.restore();
    }
    // Dove i tasselli non arrivano lo sfondo è grigio: va detto, non deve sembrare mare.
    if (missing || src === 'none') {
      const msg = tr(src === 'none' ? 'Nessuna mappa di sfondo: il grigio non indica né terra né mare'
        : src === 'online' ? 'Mappa non disponibile (manca internet?): le zone grigie non sono mare'
        : src === 'vector' ? 'Fuori dalla mappa vettoriale scaricata: le zone grigie non sono mare'
        : 'Mappa offline mancante qui: le zone grigie non sono mare');
      c.font = '600 14px system-ui, sans-serif';
      const tw = c.measureText(msg).width, y0 = h - 66;
      c.fillStyle = 'rgba(120,60,0,0.9)'; c.fillRect(w / 2 - tw / 2 - 14, y0, tw + 28, 30);
      c.fillStyle = '#fff'; c.textAlign = 'center'; c.fillText(msg, w / 2, y0 + 20); c.textAlign = 'start';
    } else if (waiting) {
      const msg = tr('Carta in caricamento: le zone grigie non sono mare');
      c.font = '600 14px system-ui, sans-serif';
      const tw = c.measureText(msg).width, y0 = h - 66;
      c.fillStyle = 'rgba(40,60,90,0.9)'; c.fillRect(w / 2 - tw / 2 - 14, y0, tw + 28, 30);
      c.fillStyle = '#fff'; c.textAlign = 'center'; c.fillText(msg, w / 2, y0 + 20); c.textAlign = 'start';
    }
    if (simulated) {
      const t = tr(simulated === 'unknown' ? 'DATI NON VERIFICATI (simulatore?)' : 'DATI SIMULATI');
      c.font = '800 16px system-ui, sans-serif';
      const tw = c.measureText(t).width + 40;
      c.fillStyle = 'rgba(217,130,0,0.92)'; c.fillRect(w / 2 - tw / 2, 44, tw, 30);
      c.fillStyle = '#000'; c.textAlign = 'center'; c.fillText(t, w / 2, 65); c.textAlign = 'start';
    }
  }

  let alive = true, overlay = null;
  function loop() { if (!alive) return; if (dirty) { dirty = false; draw(); } requestAnimationFrame(loop); }
  requestAnimationFrame(loop);
  new ResizeObserver(() => { dirty = true; }).observe(container);

  function setFollow(on) {
    view.follow = on;
    if (on && data.own) { view.lat = data.own.lat; view.lon = data.own.lon; }
    opts.onFollowChange?.(on);
    dirty = true;
  }

  // ---- Tocco: trascina, pizzica, rotella, tocco su waypoint, pressione lunga ----
  const pts = new Map();
  let pinch = null, moved = false, press = null;
  // Waypoint spostabile sotto il dito (entro 24 px): mai i punti MOB.
  const wpAt = (x, y, movable) => {
    let best = null, bd = 24;
    for (const wp of data.wps) {
      if (movable && (wp.mob || !Number.isFinite(wp.id))) continue;
      const [px, py] = proj(wp.lat, wp.lon);
      const d = Math.hypot(px - x, py - y);
      if (d < bd) { bd = d; best = wp; }
    }
    return best;
  };
  const movableAt = (x, y) => (opts.onMoveWaypoint ? wpAt(x, y, true) : null);
  const cancelDrag = () => { if (drag) { drag = null; dirty = true; } };
  cv.addEventListener('pointerdown', (e) => {
    cv.setPointerCapture(e.pointerId);
    // Un secondo dito mentre si sposta un waypoint: lo spostamento si annulla.
    if (drag) { cancelDrag(); moved = true; clearTimeout(press); pts.set(e.pointerId, { x: e.offsetX, y: e.offsetY }); return; }
    pts.set(e.pointerId, { x: e.offsetX, y: e.offsetY });
    moved = false;
    if (pts.size === 2) {
      const [a, b] = [...pts.values()];
      pinch = { d: Math.hypot(a.x - b.x, a.y - b.y), z: view.z };
    }
    clearTimeout(press);
    if (pts.size === 1) {
      const wp = movableAt(e.offsetX, e.offsetY);
      if (!wp && wpAt(e.offsetX, e.offsetY, false)?.mob) {
        // Tenuto premuto su un punto MOB: niente (non si sposta e non si aggiunge un waypoint).
      } else if (wp) {
        // Tenuto premuto su un waypoint: si solleva (non se ne aggiunge un altro).
        press = setTimeout(() => {
          if (moved || pts.size !== 1) return;
          moved = true;
          // La carta si ferma (niente "segui la barca" sotto il dito) e il waypoint mantiene la
          // distanza iniziale dal dito: senza muovere il dito non si sposta.
          if (view.follow) setFollow(false);
          const [wx, wy] = proj(wp.lat, wp.lon);
          drag = { id: wp.id, lat: wp.lat, lon: wp.lon, from: { lat: wp.lat, lon: wp.lon }, pid: e.pointerId,
            x0: e.offsetX, y0: e.offsetY, dx: wx - e.offsetX, dy: wy - e.offsetY, moved: false };
          try { navigator.vibrate?.(30); } catch { /* ignorato */ }
          dirty = true;
        }, 500);
      } else {
        press = setTimeout(() => {
          if (moved || pts.size !== 1) return;
          moved = true;
          // Tenuto premuto sul tratteggiato della rotta: il waypoint nuovo entra in quel tratto.
          const leg = opts.onTapRoute ? routeHit(e.offsetX, e.offsetY) : null;
          if (leg) opts.onTapRoute(leg.i, leg.ll);
          else opts.onLongPress?.(unproj(e.offsetX, e.offsetY));
        }, 700);
      }
    }
  });
  cv.addEventListener('pointermove', (e) => {
    const p = pts.get(e.pointerId);
    if (!p) return;
    const dx = e.offsetX - p.x, dy = e.offsetY - p.y;
    if (drag) {
      // Il waypoint segue il dito; la carta resta ferma.
      if (e.pointerId === drag.pid) {
        if (!drag.moved && Math.hypot(e.offsetX - drag.x0, e.offsetY - drag.y0) < 10) return;
        drag.moved = true;
        const ll = unproj(e.offsetX + drag.dx, e.offsetY + drag.dy);
        drag.lat = ll.lat; drag.lon = ll.lon; dirty = true;
      }
      return;
    }
    if (pts.size === 1) {
      if (!moved && Math.hypot(dx, dy) < 6) return;
      moved = true;
      if (view.follow) setFollow(false);
      const [wx, wy] = toWorld(dx, dy);
      const cx = lonToX(view.lon, view.z) - wx, cy = latToY(view.lat, view.z) - wy;
      view.lon = xToLon(cx, view.z); view.lat = yToLat(cy, view.z);
      p.x = e.offsetX; p.y = e.offsetY;
      dirty = true;
    } else if (pinch) {
      moved = true;
      p.x = e.offsetX; p.y = e.offsetY;
      const [a, b] = [...pts.values()];
      const z = Math.round(pinch.z + Math.log2(Math.hypot(a.x - b.x, a.y - b.y) / pinch.d));
      if (z !== view.z) setZoom(z);
    }
  });
  const up = (e) => {
    const p = pts.get(e.pointerId);
    pts.delete(e.pointerId);
    clearTimeout(press);
    if (pts.size < 2) pinch = null;
    if (drag && e.pointerId === drag.pid) {
      const d = drag;
      drag = null;
      dirty = true;
      // Annullato, o dito mai mosso (almeno 10 px): niente da salvare.
      if (e.type === 'pointercancel' || !d.moved) return;
      const to = { lat: Math.round(d.lat * 1e6) / 1e6, lon: Math.round(d.lon * 1e6) / 1e6 };
      // Resta disegnato dove è stato posato finché i dati salvati non lo confermano (al più 30 s).
      placed = { id: d.id, ...to, until: Date.now() + 30000 };
      setTimeout(() => { if (placed && Date.now() >= placed.until) { placed = null; dirty = true; } }, 30100);
      opts.onMoveWaypoint(d.id, to, d.from);
      return;
    }
    if (p && !moved) {
      // Tocco: waypoint più vicino entro 24 px
      let best = null, bd = 24;
      for (const wp of data.wps) {
        const [x, y] = proj(wp.lat, wp.lon);
        const d = Math.hypot(x - e.offsetX, y - e.offsetY);
        if (d < bd) { bd = d; best = wp; }
      }
      // Poi le barche AIS e LoRa entro 22 px: scheda con nome, MMSI, rotta, CPA e TCPA.
      let tgt = null;
      if (!best) {
        let td = 22;
        for (const t of data.targets) {
          if (!Number.isFinite(t.lat)) continue;
          const [x, y] = proj(t.lat, t.lon);
          const d = Math.hypot(x - e.offsetX, y - e.offsetY);
          if (d < td) { td = d; tgt = t; }
        }
      }
      if (tgt) { (opts.onTapTarget || targetCard)(tgt, data.own); return; }
      const leg = best ? null : routeHit(e.offsetX, e.offsetY);
      if (best) opts.onTapWaypoint?.(best.id);
      else if (leg && opts.onTapRoute) opts.onTapRoute(leg.i, leg.ll);
      else opts.onTap?.(unproj(e.offsetX, e.offsetY));
    }
  };
  // Tratto della rotta entro 18 px dal dito: indice e punto più vicino sul tratto.
  function routeHit(x, y) {
    let hit = null, bd = 18;
    for (let i = 0; i < data.route.length - 1; i++) {
      const [ax, ay] = proj(at(data.route[i]).lat, at(data.route[i]).lon);
      const [bx, by] = proj(at(data.route[i + 1]).lat, at(data.route[i + 1]).lon);
      const vx = bx - ax, vy = by - ay, len2 = vx * vx + vy * vy;
      if (len2 < 1) continue;
      const t = Math.max(0.05, Math.min(0.95, ((x - ax) * vx + (y - ay) * vy) / len2));
      const px = ax + t * vx, py = ay + t * vy;
      const d = Math.hypot(x - px, y - py);
      if (d < bd) { bd = d; hit = { i, ll: unproj(px, py) }; }
    }
    return hit;
  }
  cv.addEventListener('pointerup', up);
  cv.addEventListener('pointercancel', up);
  cv.addEventListener('wheel', (e) => { e.preventDefault(); setZoom(view.z + (e.deltaY < 0 ? 1 : -1)); }, { passive: false });

  function setZoom(z) {
    view.z = Math.max(3, Math.min(18, z));
    try { localStorage.setItem('nc.mapZoom', String(view.z)); } catch { /* ignorato */ }
    dirty = true;
  }
  try { const z = Number(localStorage.getItem('nc.mapZoom')); if (z >= 3 && z <= 18) view.z = z; } catch { /* ignorato */ }

  const api = {
    sourceChanged: () => { tiles.clear(); vecTiles.clear(); dirty = true; },
    destroy: () => { instances.delete(api); offUp(); cv.remove(); alive = false; },
    zoom: (d) => setZoom(view.z + d),
    recenter: () => setFollow(true),
    /** Nord ('north'), prua ('head') o rotta ('course') in alto: vale anche per il radar. */
    setUp: (u) => setUp(u),
    up: () => upMode,
    setFollow,
    center: (lat, lon) => { setFollow(false); view.lat = lat; view.lon = lon; dirty = true; },
    /** Zoom che fa stare un cerchio di raggio `m` metri (l'ancora) in metà carta. */
    fitRadius: (lat, m) => {
      const px = Math.min(cv.clientWidth || 600, cv.clientHeight || 400) / 4;
      setZoom(Math.floor(Math.log2(156543.03 * Math.cos(lat * D2R) * px / Math.max(m, 5))));
    },
    centerPoint: () => ({ lat: view.lat, lon: view.lon }),
    setCrosshair: (on) => { view.crosshair = on; dirty = true; },
    setSource: setTileSource,
    /** Toglie il waypoint appena posato (salvataggio non riuscito o annullato). */
    clearPlaced: () => { placed = null; dirty = true; },
    source: () => src,
    redraw: () => { dirty = true; },
    setOverlay: (fn) => { overlay = fn; dirty = true; },
    /** Inquadra un'area (es. il piano di traversata). */
    fitBounds: (la0, la1, lo0, lo1) => {
      const w = cv.clientWidth || 600, h = cv.clientHeight || 400;
      let z = 16;
      while (z > 4 && (lonToX(lo1, z) - lonToX(lo0, z) > w * 0.8 || latToY(la0, z) - latToY(la1, z) > h * 0.7)) z--;
      setFollow(false);
      view.lat = (la0 + la1) / 2; view.lon = (lo0 + lo1) / 2;
      setZoom(z);
    },
    /** Dati da disegnare: passa solo le chiavi che cambiano. */
    update(d) {
      Object.assign(data, d);
      if (drag) { dirty = true; return; }   // durante lo spostamento la carta resta ferma
      if (placed && d.wps) {
        const w = d.wps.find((x) => x.id === placed.id);
        if (!w || (Math.abs(w.lat - placed.lat) < 1e-6 && Math.abs(w.lon - placed.lon) < 1e-6)) placed = null;
      }
      if (view.follow && data.own && Number.isFinite(data.own.lat)) { view.lat = data.own.lat; view.lon = data.own.lon; }
      dirty = true;
    },
  };
  instances.add(api);
  return api;
}
