// Setup → Mappe: dove stanno sul disco la mappa vettoriale (.pmtiles), la mappa di sfondo offline e i livelli sopra la mappa
// (profondità EMODnet, segnali OpenSeaMap), e quali livelli si possono usare a bordo.
// Le cartelle vuote usano quelle predefinite del core (/var/lib/navigate/tiles e …/layers/<id>).
// Lo stato di ogni cartella lo dà il core (GET /api/v1/maps): è lui che deve poterla leggere.

import { LAYERS } from './map.js';

const $ = (s) => document.querySelector(s);
const esc = (x) => String(x ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);

export function defaultMaps() {
  return { vectorFile: '', tilesDir: '', layers: Object.fromEntries(LAYERS.map((l) => [l.id, { on: true, dir: '' }])) };
}

export function initMaps(io) {
  let st = null;   // ultima lettura di /api/v1/maps
  const root = $('#su-maps');

  function vectorText(p) {
    if (!p) return ['—', ''];
    const mb = p.bytes ? ` · ${Math.max(1, Math.round(p.bytes / 1048576))} MB` : '';
    const b = p.bounds;
    const area = Array.isArray(b) && b.length === 4 ? ` · ${b[1].toFixed(1)}–${b[3].toFixed(1)} N, ${b[0].toFixed(1)}–${b[2].toFixed(1)} E` : '';
    switch (p.state) {
      case 'ok': return [`✓ trovato, zoom ${p.minZoom}–${p.maxZoom}${mb}${area}`, 'good'];
      case 'missing': return [p.file !== p.default ? 'file non trovato' : 'non ancora scaricato: lancia scarica-mappa.py', 'warn'];
      case 'denied': return ['il core non può leggerlo (i file in /home non sono leggibili)', 'warn'];
      case 'notvector': return ['è un file PMTiles a immagini, non vettoriale', 'warn'];
      case 'bad': return ['file non valido o rovinato: riscaricalo', 'warn'];
      default: return ['nessun file', 'warn'];
    }
  }
  function stateText(p, kind) {
    if (!p) return ['—', ''];
    const z = p.zooms || [];
    const range = z.length ? (z.length > 1 ? `zoom ${z[0]}–${z[z.length - 1]}` : `zoom ${z[0]}`) : '';
    switch (p.state) {
      case 'ok': return [`✓ trovata, ${range}`, 'good'];
      case 'empty': return [kind === 'tiles' ? 'cartella vuota: copiaci le mappe (z/x/y.jpg)' : 'cartella vuota: scarica la zona con scarica-livelli.py', 'warn'];
      case 'missing': return [kind === 'tiles' || p.dir !== p.default ? 'cartella non trovata' : 'non ancora scaricato', 'warn'];
      case 'denied': return ['il core non può leggerla (le cartelle in /home non sono leggibili)', 'warn'];
      default: return ['nessuna cartella', 'warn'];
    }
  }
  const row = (key, label, value, placeholder, extra = '') => `
    <div class="mp-row" data-row="${key}">
      ${extra}
      <label class="su-field mp-path"><span>${label}</span><input data-dir="${key}" type="text" spellcheck="false" autocapitalize="off" value="${esc(value)}" placeholder="${esc(placeholder || '')}"></label>
      <span class="su-state mp-state" data-state="${key}">…</span>
    </div>`;

  function render() {
    const m = io.get();
    const def = (k) => (k === 'tiles' ? st?.tiles?.default : st?.layers?.[k]?.default) || '';
    $('#mp-vector').innerHTML = row('vector', 'File (vuoto = predefinito)', m.vectorFile, st?.vector?.default || '');
    $('#mp-tiles').innerHTML = row('tiles', 'Cartella (vuota = predefinita)', m.tilesDir, def('tiles'));
    $('#mp-layers').innerHTML = LAYERS.map((l) => row(l.id, 'Cartella (vuota = predefinita)', m.layers[l.id]?.dir, def(l.id),
      `<label class="su-check mp-on"><input type="checkbox" data-on="${l.id}" ${m.layers[l.id]?.on !== false ? 'checked' : ''}> <b>${l.name}</b><span class="muted-s">zoom ${l.minZ}–${l.maxZ}</span></label>`)).join('');
    paintState();
  }
  function paintState() {
    if (!st) return;
    const set = (k, p, kind) => {
      const el = root.querySelector(`[data-state="${k}"]`); if (!el) return;
      const [t, c] = stateText(p, kind); el.textContent = t; el.className = `su-state mp-state ${c}`;
      const inp = root.querySelector(`[data-dir="${k}"]`); if (inp) inp.placeholder = p?.default || '';
    };
    set('tiles', st.tiles, 'tiles');
    const ve = root.querySelector('[data-state="vector"]');
    if (ve) { const [t, c] = vectorText(st.vector); ve.textContent = t; ve.className = `su-state mp-state ${c}`; }
    const vi = root.querySelector('[data-dir="vector"]'); if (vi) vi.placeholder = st.vector?.default || '';
    for (const l of LAYERS) set(l.id, st.layers?.[l.id], 'layer');
  }
  async function refresh() {
    try { const r = await io.api('GET', '/api/v1/maps'); st = r.ok ? r.json : null; } catch { st = null; }
    paintState();
  }

  root.addEventListener('input', (e) => {
    const m = io.get(), t = e.target;
    if (t.dataset.dir === 'vector') m.vectorFile = t.value;
    else if (t.dataset.dir === 'tiles') m.tilesDir = t.value;
    else if (t.dataset.dir) (m.layers[t.dataset.dir] ??= { on: true }).dir = t.value;
    else if (t.dataset.on) (m.layers[t.dataset.on] ??= {}).on = t.checked;
    else return;
    io.dirty();
  });

  // Controllo prima di salvare: percorsi assoluti.
  function check() {
    const m = io.get();
    const vf = String(m.vectorFile ?? '').trim();
    if (vf && !vf.startsWith('/')) return 'Il file si scrive intero, a partire da / (per esempio /mnt/ssd/adriatico.pmtiles)';
    m.vectorFile = vf;
    const all = [m.tilesDir, ...LAYERS.map((l) => m.layers[l.id]?.dir)].map((v) => String(v ?? '').trim());
    if (all.some((v) => v && !v.startsWith('/'))) return 'Le cartelle si scrivono intere, a partire da / (per esempio /mnt/ssd/mappe)';
    m.tilesDir = all[0];
    LAYERS.forEach((l, i) => { (m.layers[l.id] ??= { on: true }).dir = all[i + 1]; });
    return '';
  }
  return { render: () => { render(); refresh(); }, refresh, check };
}
