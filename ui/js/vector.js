// Mappa vettoriale: legge i tasselli MVT (Mapbox Vector Tile) del file PMTiles di Protomaps che il
// core serve in /vtiles/z/x/y e li disegna su canvas con colori pensati per la barca (mare
// azzurro come le vecchie mappe, terra chiara, coste marcate, porti e traghetti in evidenza).
// Dati © OpenStreetMap (ODbL), schema Protomaps. Non è una carta nautica.

const TILE = 256;

// ---------- Protobuf minimo ----------
class Pbf {
  constructor(buf) { this.b = buf instanceof Uint8Array ? buf : new Uint8Array(buf); this.p = 0; this.end = this.b.length; }
  varint() {
    let v = 0, s = 1, b;
    do { b = this.b[this.p++]; v += (b & 0x7f) * s; s *= 128; } while (b & 0x80 && this.p < this.end);
    return v;
  }
  svarint() { const n = this.varint(); return n % 2 ? -(n + 1) / 2 : n / 2; }
  bytes() { const n = this.varint(); const s = this.b.subarray(this.p, this.p + n); this.p += n; return s; }
  string() { return new TextDecoder().decode(this.bytes()); }
  skip(wt) {
    if (wt === 0) this.varint();
    else if (wt === 1) this.p += 8;
    else if (wt === 2) this.p += this.varint();
    else if (wt === 5) this.p += 4;
    else throw new Error('pbf');
  }
  packed() {
    const n = this.varint(), end = this.p + n, out = [];
    while (this.p < end) out.push(this.varint());
    return out;
  }
}

function readValue(sub) {
  let v = null;
  while (sub.p < sub.end) {
    const tag = sub.varint(), f = tag >> 3, wt = tag & 7;
    if (f === 1) v = sub.string();
    else if (f === 2) { v = new DataView(sub.b.buffer, sub.b.byteOffset + sub.p, 4).getFloat32(0, true); sub.p += 4; }
    else if (f === 3) { v = new DataView(sub.b.buffer, sub.b.byteOffset + sub.p, 8).getFloat64(0, true); sub.p += 8; }
    else if (f === 4 || f === 5) v = sub.varint();
    else if (f === 6) v = sub.svarint();
    else if (f === 7) v = !!sub.varint();
    else sub.skip(wt);
  }
  return v;
}

/** Tassello MVT -> { nomeLivello: { extent, features: [{ type, props, geom }] } } */
export function decodeMvt(buf) {
  const pb = new Pbf(buf), layers = {};
  while (pb.p < pb.end) {
    const tag = pb.varint();
    if (tag >> 3 !== 3 || (tag & 7) !== 2) { pb.skip(tag & 7); continue; }
    const lb = new Pbf(pb.bytes());
    let name = '', extent = 4096;
    const keys = [], values = [], raw = [];
    while (lb.p < lb.end) {
      const t = lb.varint(), f = t >> 3;
      if (f === 1) name = lb.string();
      else if (f === 2) raw.push(lb.bytes());
      else if (f === 3) keys.push(lb.string());
      else if (f === 4) values.push(readValue(new Pbf(lb.bytes())));
      else if (f === 5) extent = lb.varint();
      else lb.skip(t & 7);
    }
    const features = raw.map((r) => {
      const fb = new Pbf(r);
      let type = 0, tags = [], geom = [];
      while (fb.p < fb.end) {
        const t = fb.varint(), f = t >> 3;
        if (f === 2) tags = fb.packed();
        else if (f === 3) type = fb.varint();
        else if (f === 4) geom = fb.packed();
        else fb.skip(t & 7);
      }
      const props = {};
      for (let i = 0; i + 1 < tags.length; i += 2) props[keys[tags[i]]] = values[tags[i + 1]];
      return { type, props, geom };
    });
    layers[name] = { extent, features };
  }
  return layers;
}

/** Comandi della geometria -> anelli/linee/punti in coordinate del tassello. */
function rings(geom) {
  const out = [];
  let x = 0, y = 0, cur = null;
  for (let i = 0; i < geom.length;) {
    const c = geom[i++], id = c & 7, n = c >> 3;
    if (id === 7) { if (cur) cur.closed = true; continue; }
    for (let k = 0; k < n; k++) {
      x += (geom[i] >>> 1) ^ -(geom[i] & 1); y += (geom[i + 1] >>> 1) ^ -(geom[i + 1] & 1); i += 2;
      if (id === 1) { cur = [[x, y]]; out.push(cur); } else cur.push([x, y]);
    }
  }
  return out;
}

// ---------- Stile ----------
export const SEA = '#9cdaef';     // come il mare delle mappe a immagini di prima (156,218,239)
const LAND = '#f4f1e8';
const COAST = '#5d9ab5';
const name = (p) => p['name:it'] || p.name || '';
const minZ = (p) => (typeof p.min_zoom === 'number' ? p.min_zoom : 0);

const FILL = {
  landcover: (p, z) => ({ forest: '#dbe7cc', wood: '#dbe7cc', grassland: '#e7edd6', scrub: '#e2e9d0', farmland: '#efeee0', barren: '#ece6d9', glacier: '#f8fbfd' })[p.kind] || (z >= 9 ? null : null),
  landuse: (p, z) => {
    const k = p.kind;
    if (['park', 'nature_reserve', 'national_park', 'protected_area', 'forest', 'wood', 'garden', 'golf_course', 'cemetery', 'grass', 'meadow', 'recreation_ground'].includes(k)) return '#d9e8c6';
    if (['beach', 'sand'].includes(k)) return '#f2e6bd';
    if (['residential', 'urban_area', 'neighbourhood'].includes(k)) return z >= 10 ? '#ebe6dc' : null;
    if (['industrial', 'railway', 'commercial', 'retail'].includes(k)) return z >= 11 ? '#e6e0e6' : null;
    if (['aerodrome', 'airport', 'runway', 'taxiway'].includes(k)) return '#e3e1ec';
    if (['marina', 'harbour', 'port', 'pier', 'breakwater', 'groyne', 'quay'].includes(k)) return '#d4cfc4';
    if (k === 'military') return '#efe1dc';
    return null;
  },
};
const ROAD = {
  highway: { minz: 6, w: [1.2, 3.2], col: '#f3b47c', case: '#c98b55' },
  major_road: { minz: 9, w: [0.8, 2.6], col: '#ffffff', case: '#c7bfb0' },
  medium_road: { minz: 11, w: [0.6, 2], col: '#ffffff', case: '#cfc7b8' },
  minor_road: { minz: 13, w: [0.5, 1.6], col: '#ffffff', case: '#d6cebf' },
  path: { minz: 15, w: [0.6, 1], col: '#b8ad9a', dash: [3, 2] },
};

function path(c, rs, k, ox, oy) {
  for (const r of rs) {
    c.moveTo(r[0][0] * k - ox, r[0][1] * k - oy);
    for (let i = 1; i < r.length; i++) c.lineTo(r[i][0] * k - ox, r[i][1] * k - oy);
    if (r.closed) c.closePath();
  }
}

/**
 * Disegna il tassello z/x/y usando i dati `layers` del tassello sz/sx/sy (sz <= z: oltre lo
 * zoom massimo del file si ingrandisce, restando nitido perché sono vettori).
 */
export function renderTile(layers, z, x, y, sz, sx, sy, dpr = 1) {
  const cv = document.createElement('canvas');
  cv.width = cv.height = TILE * dpr;
  const c = cv.getContext('2d');
  c.scale(dpr, dpr);
  c.beginPath(); c.rect(0, 0, TILE, TILE); c.clip();
  const sub = 2 ** (z - sz);
  const ox = (x - sx * sub) * TILE, oy = (y - sy * sub) * TILE;
  const K = (L) => (TILE * sub) / (L.extent || 4096);
  const each = (name, fn) => { const L = layers[name]; if (L) for (const f of L.features) fn(f, K(L), L); };
  const t = Math.max(0, Math.min(1, (z - 8) / 8));   // 0 a zoom 8, 1 a zoom 16: linee più spesse
  const lw = (w) => w[0] + (w[1] - w[0]) * t;

  c.fillStyle = SEA; c.fillRect(0, 0, TILE, TILE);
  // terra
  c.beginPath();
  each('earth', (f, k) => { if (f.type === 3) path(c, rings(f.geom), k, ox, oy); });
  c.fillStyle = LAND; c.fill();
  // vegetazione e usi del suolo
  for (const lay of ['landcover', 'landuse']) {
    each(lay, (f, k) => {
      if (f.type !== 3 || minZ(f.props) > z + 0.5) return;
      const col = FILL[lay](f.props, z);
      if (!col) return;
      c.beginPath(); path(c, rings(f.geom), k, ox, oy); c.fillStyle = col; c.fill();
    });
  }
  // acque interne (il mare è già lo sfondo) e fiumi
  c.beginPath();
  each('water', (f, k) => { if (f.type === 3) path(c, rings(f.geom), k, ox, oy); });
  c.fillStyle = SEA; c.fill();
  each('water', (f, k) => {
    if (f.type !== 2 || minZ(f.props) > z + 0.5) return;
    c.beginPath(); path(c, rings(f.geom), k, ox, oy);
    c.strokeStyle = SEA; c.lineWidth = f.props.kind === 'river' ? 1.5 + t * 2 : 0.8; c.stroke();
  });
  // costa: il bordo della terra
  c.beginPath();
  each('earth', (f, k) => { if (f.type === 3) path(c, rings(f.geom), k, ox, oy); });
  c.strokeStyle = COAST; c.lineWidth = 0.6 + t * 0.8; c.stroke();
  // moli, dighe e pontili disegnati come linee
  each('landuse', (f, k) => {
    if (f.type !== 2 || !['pier', 'breakwater', 'groyne'].includes(f.props.kind)) return;
    c.beginPath(); path(c, rings(f.geom), k, ox, oy); c.strokeStyle = '#8e8676'; c.lineWidth = 1 + t * 2; c.stroke();
  });
  // edifici
  if (z >= 14) {
    c.beginPath();
    each('buildings', (f, k) => { if (f.type === 3) path(c, rings(f.geom), k, ox, oy); });
    c.fillStyle = '#ddd6ca'; c.fill(); c.strokeStyle = '#c9c0b1'; c.lineWidth = 0.5; c.stroke();
  }
  // strade: prima i bordi poi l'interno, dalle minori alle principali
  const roads = [];
  each('roads', (f, k) => {
    const s = ROAD[f.props.kind];
    if (s && f.type === 2 && z >= s.minz && minZ(f.props) <= z + 0.5) roads.push([f, k, s]);
  });
  const order = ['path', 'minor_road', 'medium_road', 'major_road', 'highway'];
  roads.sort((a, b) => order.indexOf(a[0].props.kind) - order.indexOf(b[0].props.kind));
  c.lineCap = 'round'; c.lineJoin = 'round';
  for (const [f, k, s] of roads) {
    if (!s.case) continue;
    c.beginPath(); path(c, rings(f.geom), k, ox, oy); c.strokeStyle = s.case; c.lineWidth = lw(s.w) + 1; c.stroke();
  }
  for (const [f, k, s] of roads) {
    c.beginPath(); path(c, rings(f.geom), k, ox, oy);
    c.setLineDash(s.dash || []); c.strokeStyle = s.col; c.lineWidth = lw(s.w); c.stroke();
  }
  c.setLineDash([]);
  // traghetti: utili in mare
  each('transit', (f, k) => {
    if (f.type !== 2 || f.props.kind !== 'ferry' || z < 8) return;
    c.beginPath(); path(c, rings(f.geom), k, ox, oy);
    c.setLineDash([5, 4]); c.strokeStyle = '#3b78a8'; c.lineWidth = 1; c.stroke(); c.setLineDash([]);
  });
  // confini di stato
  each('boundaries', (f, k) => {
    if (f.type !== 2 || (f.props.kind_detail ?? f.props.admin_level ?? 2) > 2 && f.props.kind !== 'country') return;
    c.beginPath(); path(c, rings(f.geom), k, ox, oy);
    c.setLineDash([6, 3, 1, 3]); c.strokeStyle = '#a184b0'; c.lineWidth = 1.2; c.stroke(); c.setLineDash([]);
  });

  // ---- scritte ----
  const placed = [];
  const text = (s, px, py, font, col, halo = '#fff') => {
    c.font = font; c.textAlign = 'center'; c.textBaseline = 'middle';
    // il nome resta tutto dentro il tassello (quello accanto non lo disegna): al bordo si sposta un po'
    const w = c.measureText(s).width / 2 + 3;
    if (w * 2 < TILE) px = Math.min(Math.max(px, w), TILE - w);
    py = Math.min(Math.max(py, 9), TILE - 9);
    // un nome sopra un altro non si scrive: vince quello disegnato prima (il più importante)
    const box = [px - w, py - 8, px + w, py + 8];
    if (placed.some((b) => box[0] < b[2] && box[2] > b[0] && box[1] < b[3] && box[3] > b[1])) return false;
    placed.push(box);
    c.lineJoin = 'round'; c.lineWidth = 3; c.strokeStyle = halo; c.strokeText(s, px, py);
    c.fillStyle = col; c.fillText(s, px, py);
    return true;
  };
  const point = (f, k) => { const r = rings(f.geom)[0]; return r && [r[0][0] * k - ox, r[0][1] * k - oy]; };
  const inside = (p) => p && p[0] >= 0 && p[0] < TILE && p[1] >= 0 && p[1] < TILE;
  // mari, golfi, baie, stretti
  each('water', (f, k) => {
    if (f.type !== 1 || !name(f.props) || minZ(f.props) > z + 0.5) return;
    const p = point(f, k); if (!inside(p)) return;
    text(name(f.props), p[0], p[1], `italic ${f.props.kind === 'ocean' || f.props.kind === 'sea' ? 13 : 11}px system-ui, sans-serif`, '#2d6f92', 'rgba(255,255,255,.7)');
  });
  // porti turistici, porti, traghetti, fari
  if (z >= 11) {
    each('pois', (f, k) => {
      const kind = f.props.kind;
      if (f.type !== 1 || !['marina', 'harbour', 'port', 'ferry_terminal', 'lighthouse'].includes(kind) || minZ(f.props) > z + 1) return;
      const p = point(f, k); if (!inside(p)) return;
      c.beginPath(); c.arc(p[0], p[1], 3.5, 0, Math.PI * 2);
      c.fillStyle = kind === 'lighthouse' ? '#e0a100' : '#1f5f99'; c.fill();
      c.lineWidth = 1.5; c.strokeStyle = '#fff'; c.stroke();
      if (name(f.props) && z >= 13) text(name(f.props), p[0], p[1] - 11, '600 11px system-ui, sans-serif', '#1f5f99');
    });
  }
  // città, paesi, isole
  // prima i più importanti: se due nomi si toccano resta quello del posto più grande
  const rank = (p) => (p.kind === 'country' ? 0 : p.kind === 'region' ? 1 : 2) * 100 + minZ(p) * 4 - (p.population_rank || 0) / 4
    - (p.kind_detail === 'city' ? 2 : p.kind_detail === 'town' ? 1 : 0);
  const pl = layers.places;
  if (pl) pl.features.sort((a, b) => rank(a.props) - rank(b.props));
  each('places', (f, k) => {
    const p0 = f.props;
    if (f.type !== 1 || !name(p0) || minZ(p0) > z + 0.5) return;
    if (p0.kind === 'country' && z > 7) return;
    if (p0.kind === 'region' && (z < 6 || z > 9)) return;
    if (p0.kind === 'neighbourhood' && z < 14) return;
    const p = point(f, k); if (!inside(p)) return;
    const big = p0.kind === 'country' || p0.kind_detail === 'city';
    const size = p0.kind === 'country' ? 14 : big ? 14 : p0.kind_detail === 'town' ? 12.5 : 11;
    const col = p0.kind === 'country' ? '#7a5b8c' : p0.kind === 'region' ? '#8b7f6d' : '#2b2b2b';
    if (p0.kind === 'locality' && z < 13) { c.beginPath(); c.arc(p[0], p[1], big ? 3 : 2, 0, Math.PI * 2); c.fillStyle = '#444'; c.fill(); }
    text(name(p0), p[0], p[1] - (p0.kind === 'locality' && z < 13 ? 9 : 0), `${big ? 700 : 600} ${size}px system-ui, sans-serif`, col);
  });
  return cv;
}
