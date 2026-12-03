// Setup → Impianto elettrico: prima lo schema (quante batterie motore e servizi), poi chi carica
// cosa (caricabatterie da rete, alternatore, DC-DC, solare) e chi misura (tester e BMS Bluetooth).
// Dallo schema si disegna il disegno a blocchi. La lettura dei dati Bluetooth arriverà dopo:
// qui si segna solo quali apparecchi la permettono.

const $ = (s, el = document) => el.querySelector(s);
const esc = (t) => String(t ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);

export const CHEM = { lead: 'Piombo acido', agm: 'AGM', gel: 'Gel', lifepo4: 'Litio LiFePO4' };
export const ROLE = { engine: 'Motore', house: 'Servizi' };
export const MONITORS = {
  none: { name: 'Nessuno' },
  'bt-tester': { name: 'Tester Bluetooth 12 V', bt: true },
  bms: { name: 'BMS della batteria (Bluetooth)', bt: true },
  'victron-shunt': { name: 'Victron SmartShunt / BMV', bt: true },
};
// Apparecchi di carica: tipo → modelli. "outs" = quante batterie può caricare.
export const KINDS = {
  ac: { name: 'Caricabatterie da rete', src: 'shore' },
  alt: { name: 'Alternatore diretto', src: 'engine' },
  dcdc: { name: 'Caricabatterie DC-DC', src: 'engine' },
  solar: { name: 'Regolatore solare', src: 'solar' },
};
export const MODELS = {
  'ip22-3': { kind: 'ac', name: 'Victron Blue Smart IP22 12/30, 3 uscite', outs: 3, bt: true },
  'ip22-1': { kind: 'ac', name: 'Victron Blue Smart IP22 12/30, 1 uscita', outs: 1, bt: true },
  'ac-other': { kind: 'ac', name: 'Altro caricabatterie', outs: 3 },
  alt: { kind: 'alt', name: 'Alternatore (anche con ripartitore)', outs: 3 },
  'orion-tr-30': { kind: 'dcdc', name: 'Victron Orion-Tr Smart 12/12-30', outs: 1, bt: true },
  'dcdc-other': { kind: 'dcdc', name: 'Altro DC-DC', outs: 1 },
  'mppt-100-50': { kind: 'solar', name: 'Victron SmartSolar MPPT 100/50', outs: 1, bt: true },
  'solar-other': { kind: 'solar', name: 'Altro regolatore solare', outs: 1 },
};
const SOURCES = { shore: 'Rete 230 V', engine: 'Motore (alternatore)', solar: 'Pannelli solari' };

const bat = (id, name, role, chem = 'lead', ah = 100) => ({ id, name, role, chem, volts: 12, ah, monitor: 'none' });
export const LAYOUTS = {
  '1m1s': { name: '1 motore + 1 servizi', make: () => ({ batteries: [bat('b1', 'Motore', 'engine', 'lead', 70), bat('b2', 'Servizi', 'house', 'agm', 120)], chargers: [{ id: 'c1', model: 'alt', to: ['b1', 'b2'] }] }) },
  '1m2s': { name: '1 motore + 2 servizi', make: () => ({ batteries: [bat('b1', 'Motore', 'engine', 'lead', 70), bat('b2', 'Servizi 1', 'house', 'agm', 120), bat('b3', 'Servizi 2', 'house', 'agm', 120)], chargers: [{ id: 'c1', model: 'alt', to: ['b1', 'b2', 'b3'] }] }) },
  '2m1s': { name: '2 motore + 1 servizi', make: () => ({ batteries: [bat('b1', 'Motore 1', 'engine'), bat('b2', 'Motore 2', 'engine'), bat('b3', 'Servizi', 'house', 'lifepo4', 320)], chargers: [{ id: 'c1', model: 'alt', to: ['b1', 'b2'] }] }) },
  custom: { name: 'Personalizzato', make: null },
};
export const defaultPower = () => ({ layout: '1m2s', ...LAYOUTS['1m2s'].make() });

/** Pagina dell'impianto. `io` = { get(), set(power), dirty(), confirm(text, ok) }. */
export function initPower(io) {
  let pw = null;
  const root = $('#su-power');
  const nextId = (p, arr) => { let n = 1; while (arr.some((x) => x.id === `${p}${n}`)) n++; return `${p}${n}`; };
  const changed = (lists = false) => { io.set(pw); io.dirty(); if (lists) renderLists(); renderLayout(); drawDiagram(); };

  function render() {
    pw = io.get();
    renderLayout(); renderLists(); drawDiagram();
  }

  function renderLayout() {
    root.querySelectorAll('[data-layout]').forEach((b) => b.classList.toggle('on', b.dataset.layout === pw.layout));
    const eng = pw.batteries.filter((b) => b.role === 'engine'), house = pw.batteries.filter((b) => b.role === 'house');
    const ah = (l) => l.reduce((n, b) => n + (+b.ah || 0), 0);
    $('#pw-sum').textContent = `${eng.length} motore (${ah(eng)} Ah) · ${house.length} servizi (${ah(house)} Ah) · ${pw.chargers.length} apparecchi di carica`;
  }

  // ---------- Elenchi ----------
  const opts = (map, sel) => Object.entries(map).map(([k, v]) => `<option value="${k}"${k === sel ? ' selected' : ''}>${esc(v.name ?? v)}</option>`).join('');
  function batCard(b) {
    const m = MONITORS[b.monitor] || MONITORS.none;
    return `<div class="pw-item pw-bat ${b.role}" data-bat="${b.id}">
      <div class="pw-item-top"><span class="pw-dot"></span><input class="pw-name" data-f="name" value="${esc(b.name)}" maxlength="20" aria-label="Nome">
        ${m.bt ? '<span class="pw-bt" title="Dati via Bluetooth (passo successivo)">BT</span>' : ''}
        <button class="pw-del" data-del-bat="${b.id}" title="Togli" aria-label="Togli">×</button></div>
      <div class="pw-fields">
        <label class="su-field"><span>Uso</span><select data-f="role">${opts(ROLE, b.role)}</select></label>
        <label class="su-field"><span>Tipo</span><select data-f="chem">${opts(CHEM, b.chem)}</select></label>
        <label class="su-field"><span>Tensione</span><select data-f="volts">${opts({ 12: '12 V', 24: '24 V' }, String(b.volts))}</select></label>
        <label class="su-field"><span>Capacità (Ah)</span><input data-f="ah" type="text" inputmode="numeric" maxlength="4" value="${esc(b.ah)}"></label>
        <label class="su-field pw-wide"><span>Misura</span><select data-f="monitor">${opts(MONITORS, b.monitor)}</select></label>
      </div></div>`;
  }
  function chgCard(c) {
    const m = MODELS[c.model] || MODELS['ac-other'];
    const kind = m.kind;
    const models = Object.fromEntries(Object.entries(MODELS).filter(([, v]) => v.kind === kind));
    const full = c.to.length >= m.outs;
    return `<div class="pw-item pw-chg ${kind}" data-chg="${c.id}">
      <div class="pw-item-top"><span class="pw-dot"></span><b class="pw-kind">${esc(KINDS[kind].name)}</b>
        ${m.bt ? '<span class="pw-bt" title="Dati via Bluetooth (passo successivo)">BT</span>' : ''}
        <button class="pw-del" data-del-chg="${c.id}" title="Togli" aria-label="Togli">×</button></div>
      <div class="pw-fields">
        <label class="su-field pw-wide"><span>Modello</span><select data-f="model">${opts(models, c.model)}</select></label>
        <div class="pw-wide"><div class="pw-lab">Carica${m.outs > 1 ? ` (fino a ${m.outs})` : ''}</div><div class="pw-to">${pw.batteries.map((b) => {
          const on = c.to.includes(b.id);
          return `<button type="button" class="pw-chip${on ? ' on' : ''}" data-to="${b.id}" ${!on && full ? 'disabled' : ''}>${esc(b.name || '?')}</button>`;
        }).join('')}</div></div>
      </div></div>`;
  }
  function renderLists() {
    $('#pw-bats').innerHTML = pw.batteries.map(batCard).join('') || '<p class="muted su-left">Nessuna batteria</p>';
    $('#pw-chgs').innerHTML = pw.chargers.map(chgCard).join('') || '<p class="muted su-left">Nessun apparecchio di carica</p>';
  }

  root.addEventListener('click', async (e) => {
    const t = e.target.closest('button');
    if (!t) return;
    if (t.dataset.layout) {
      const L = LAYOUTS[t.dataset.layout];
      if (t.dataset.layout === pw.layout) return;
      if (!L.make) { pw.layout = 'custom'; return changed(); }
      if (!(await io.confirm(`Passare allo schema "${L.name}"? Batterie e apparecchi di carica tornano quelli tipici di questo schema (poi li cambi come vuoi).`, 'Cambia schema'))) return;
      pw = { layout: t.dataset.layout, ...L.make() };
      return changed(true);
    }
    if (t.dataset.addBat !== undefined) {
      const id = nextId('b', pw.batteries);
      pw.batteries.push(bat(id, `Batteria ${pw.batteries.length + 1}`, 'house'));
      pw.layout = 'custom'; return changed(true);
    }
    if (t.dataset.addChg) {
      const model = { ac: 'ip22-3', alt: 'alt', dcdc: 'orion-tr-30', solar: 'mppt-100-50' }[t.dataset.addChg];
      pw.chargers.push({ id: nextId('c', pw.chargers), model, to: [] });
      return changed(true);
    }
    if (t.dataset.delBat) {
      const b = pw.batteries.find((x) => x.id === t.dataset.delBat);
      if (!(await io.confirm(`Togliere ${b?.name || 'la batteria'} dallo schema?`, 'Togli'))) return;
      pw.batteries = pw.batteries.filter((x) => x.id !== t.dataset.delBat);
      pw.chargers.forEach((c) => { c.to = c.to.filter((x) => x !== t.dataset.delBat); });
      pw.layout = 'custom'; return changed(true);
    }
    if (t.dataset.delChg) { pw.chargers = pw.chargers.filter((x) => x.id !== t.dataset.delChg); return changed(true); }
    if (t.dataset.to) {
      const c = pw.chargers.find((x) => x.id === t.closest('[data-chg]').dataset.chg);
      c.to = c.to.includes(t.dataset.to) ? c.to.filter((x) => x !== t.dataset.to) : [...c.to, t.dataset.to];
      return changed(true);
    }
  });
  root.addEventListener('input', (e) => {
    const f = e.target.dataset.f;
    if (!f || e.target.tagName === 'SELECT') return;
    const b = pw.batteries.find((x) => x.id === e.target.closest('[data-bat]')?.dataset.bat);
    if (!b) return;
    if (f === 'ah') b.ah = Math.max(0, Math.min(9999, parseInt(e.target.value, 10) || 0));
    else b[f] = e.target.value;
    changed();
  });
  root.addEventListener('change', (e) => {
    const f = e.target.dataset.f;
    if (!f || e.target.tagName !== 'SELECT') return;
    const bEl = e.target.closest('[data-bat]'), cEl = e.target.closest('[data-chg]');
    if (bEl) {
      const b = pw.batteries.find((x) => x.id === bEl.dataset.bat);
      b[f] = f === 'volts' ? +e.target.value : e.target.value;
      if (f === 'role') pw.layout = 'custom';
      return changed(true);
    }
    if (cEl) {
      const c = pw.chargers.find((x) => x.id === cEl.dataset.chg);
      c.model = e.target.value;
      c.to = c.to.slice(0, MODELS[c.model].outs);
      return changed(true);
    }
  });

  // ---------- Disegno a blocchi ----------
  // A sinistra rete e solare con i loro caricabatterie, al centro le batterie, a destra il motore:
  // l'alternatore carica direttamente le batterie, oppure passa da un DC-DC (in mezzo).
  function drawDiagram() {
    const svg = $('#pw-diagram');
    const bats = pw.batteries;
    const kindOf = (c) => MODELS[c.model]?.kind;
    const left = pw.chargers.filter((c) => ['ac', 'solar'].includes(kindOf(c)));
    const dcdc = pw.chargers.filter((c) => kindOf(c) === 'dcdc');
    const engine = pw.chargers.some((c) => ['alt', 'dcdc'].includes(kindOf(c)));
    const srcKeys = ['shore', 'solar'].filter((k) => left.some((c) => KINDS[kindOf(c)].src === k));
    const BH = 58, RH = 84;
    const rows = Math.max(bats.length, left.length, srcKeys.length, dcdc.length, 1);
    const H = rows * RH + 30;
    const yOf = (i, n) => 15 + (H - 30) * (i + 0.5) / n;
    // colonne presenti, da sinistra a destra
    const cols = [];
    if (srcKeys.length) cols.push(['src', 180, 'DA TERRA E SOLE']);
    if (left.length) cols.push(['dev', 250, 'CARICABATTERIE']);
    cols.push(['bat', 280, 'BATTERIE']);
    if (dcdc.length) cols.push(['dcdc', 230, 'DC-DC']);
    if (engine) cols.push(['eng', 180, 'MOTORE']);
    const GAP = 56, X = {}, BW = {};
    let x = 10;
    for (const [k, w] of cols) { X[k] = x; BW[k] = w; x += w + GAP; }
    const W = x - GAP + 10;
    const pos = {};
    srcKeys.forEach((k, i) => { pos[`s:${k}`] = { x: X.src, y: yOf(i, srcKeys.length) }; });
    left.forEach((c, i) => { pos[`d:${c.id}`] = { x: X.dev, y: yOf(i, left.length) }; });
    bats.forEach((b, i) => { pos[`b:${b.id}`] = { x: X.bat, y: yOf(i, bats.length) }; });
    // il DC-DC sta all'altezza delle batterie che carica, così i fili diretti dell'alternatore
    // non gli passano dietro
    dcdc.forEach((c, i) => {
      const ys = c.to.map((t) => pos[`b:${t}`]?.y).filter(Number.isFinite);
      pos[`d:${c.id}`] = { x: X.dcdc, y: ys.length ? ys.reduce((a, b) => a + b, 0) / ys.length : yOf(i, dcdc.length) };
    });
    if (engine) pos.eng = { x: X.eng, y: yOf(0, 1) };
    const col = { shore: 'var(--pw-shore)', engine: 'var(--pw-engine)', solar: 'var(--pw-solar)' };
    // filo orizzontale con curva tra il bordo destro di uno e il bordo sinistro dell'altro
    const wire = (x1, y1, x2, y2, c) => { const mx = (x1 + x2) / 2; return `<path class="pw-wire" style="stroke:${c}" d="M${x1},${y1} C${mx},${y1} ${mx},${y2} ${x2},${y2}"/>`; };
    const R = (p, w) => p.x + w;
    let wires = '';
    for (const c of pw.chargers) {
      const k = kindOf(c); if (!k) continue;
      if (k === 'ac' || k === 'solar') {
        const s = pos[`s:${KINDS[k].src}`], d = pos[`d:${c.id}`];
        wires += wire(R(s, BW.src), s.y, d.x, d.y, col[KINDS[k].src]);
        for (const t of c.to) { const b = pos[`b:${t}`]; if (b) wires += wire(R(d, BW.dev), d.y, b.x, b.y, col[KINDS[k].src]); }
      } else if (k === 'alt') {
        for (const t of c.to) { const b = pos[`b:${t}`]; if (b) wires += wire(R(b, BW.bat), b.y, pos.eng.x, pos.eng.y, col.engine); }
      } else if (k === 'dcdc') {
        const d = pos[`d:${c.id}`];
        wires += wire(R(d, BW.dcdc), d.y, pos.eng.x, pos.eng.y, col.engine);
        for (const t of c.to) { const b = pos[`b:${t}`]; if (b) wires += wire(R(b, BW.bat), b.y, d.x, d.y, col.engine); }
      }
    }
    const box = (p, w, cls, t1, t2, bt) => `<g class="pw-box ${cls}" transform="translate(${p.x},${p.y - BH / 2})">
      <rect width="${w}" height="${BH}" rx="12"/><text x="14" y="25" class="pw-t1">${esc(t1)}</text><text x="14" y="45" class="pw-t2">${esc(t2)}</text>
      ${bt ? `<g class="pw-btg" transform="translate(${w - 30},-9)"><rect width="26" height="18" rx="6"/><text x="13" y="13">BT</text></g>` : ''}</g>`;
    const short = (n) => n.replace('Victron ', '').replace('Blue Smart ', '');
    let boxes = '';
    srcKeys.forEach((k) => { boxes += box(pos[`s:${k}`], BW.src, `src ${k}`, SOURCES[k], k === 'shore' ? 'in porto' : 'di giorno'); });
    [...left, ...dcdc].forEach((c) => { const m = MODELS[c.model]; boxes += box(pos[`d:${c.id}`], m.kind === 'dcdc' ? BW.dcdc : BW.dev, `dev ${m.kind}`, short(m.name), KINDS[m.kind].name, m.bt); });
    bats.forEach((b) => { boxes += box(pos[`b:${b.id}`], BW.bat, `bat ${b.role}`, b.name || '?', `${ROLE[b.role]} · ${CHEM[b.chem]} · ${b.volts} V ${b.ah} Ah`, MONITORS[b.monitor]?.bt); });
    if (engine) boxes += box(pos.eng, BW.eng, 'src engine', 'Motore', 'alternatore');
    const heads = cols.map(([k, , t]) => `<text class="pw-col" x="${X[k]}" y="10">${t}</text>`).join('');
    svg.setAttribute('viewBox', `0 -8 ${W} ${H + 8}`);
    svg.innerHTML = `${heads}${wires}${boxes}`
      + (pw.batteries.length ? '' : `<text class="pw-t2" x="${W / 2}" y="${H / 2}" text-anchor="middle">Scegli uno schema o aggiungi una batteria</text>`);
  }

  return { render };
}
