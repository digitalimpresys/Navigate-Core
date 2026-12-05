// Setup → Barca → Polare: la polare unica della barca (sezione "polar" del Setup, letta dal core in
// core/src/polar.rs). Stima dalla lunghezza al galleggiamento oppure tabella importata o scritta a mano.
// { mode: 'stima'|'file', lwl: m|null (vuota = 88% della fuori tutto), kind, text, name }

import { genPolar, parsePolar, formatPolar, polarSpeed, bestAngles, drawPolar, keyOf } from './polar.js';

const $ = (s) => document.querySelector(s);
const $$ = (s) => [...document.querySelectorAll(s)];
const dec = (x, d = 1) => x.toFixed(d).replace('.', ',');
const num = (s) => parseFloat(String(s).replace(',', '.'));

/** Polare di uno schermo salvata dalla pagina Pianifica prima che ci fosse quella del core. */
function screenPolar() {
  try { const t = JSON.parse(localStorage.getItem('nc.meteo.polar') || 'null'); return typeof t === 'string' && t.trim() ? t : null; } catch { return null; }
}

/**
 * o.get(): sezione salvata; o.boat(): sezione Barca (per la lunghezza); o.save(polar); o.dirty(); o.msg(text, cls)
 */
export function initPolar(o) {
  let d = null;
  const autoLwl = () => { const l = num($('[data-boat="loa"]')?.value ?? o.boat()?.loa); return l > 1 ? Math.round(l * 0.88 * 10) / 10 : null; };
  const lwlOf = () => (d.lwl > 0 ? d.lwl : autoLwl());

  // Polare risultante (o un errore da mostrare)
  function current() {
    if (d.mode === 'file') {
      if (!d.text.trim()) return { err: 'Importa un file o scrivi la tabella' };
      try { return { p: keyOf(parsePolar(d.text)) }; } catch (e) { return { err: e.message }; }
    }
    const l = lwlOf();
    if (!(l >= 3 && l <= 40)) return { err: 'Scrivi la lunghezza al galleggiamento (da 3 a 40 m), o la lunghezza fuori tutto qui sopra' };
    return { p: keyOf(genPolar(l, d.kind)) };
  }

  function summary(p) {
    const a = bestAngles(p, 12), b = bestAngles(p, 6);
    return `Con 12 nodi di vento: bolina a ${a.up}° a ${dec(polarSpeed(p, a.up, 12))} nodi, traverso ${dec(polarSpeed(p, 90, 12))} nodi, poppa a ${a.down}°. ` +
      `Con 6 nodi: bolina a ${b.up}°, traverso ${dec(polarSpeed(p, 90, 6))} nodi.` +
      (d.mode === 'stima' ? ' È una stima per una barca da crociera: con la tabella della tua barca i conti sono più giusti.' : '');
  }

  function draw() {
    const r = current(), sum = $('#sp-sum'), cv = $('#sp-cv');
    sum.className = 'sp-sum' + (r.err ? ' bad' : '');
    sum.textContent = r.err || summary(r.p);
    cv.hidden = !r.p;
    if (r.p) requestAnimationFrame(() => drawPolar(cv, r.p));
  }

  function render() {
    const s = o.get() || {};
    d = {
      mode: s.mode === 'file' || (!s.mode && s.text) ? 'file' : 'stima',
      lwl: s.lwl > 0 ? s.lwl : null,
      kind: s.kind || 'cruiser',
      text: s.text || '',
      name: s.name || null,
    };
    $('[data-sp="lwl"]').value = d.lwl ?? '';
    $('[data-sp="kind"]').value = d.kind;
    $('[data-sp="text"]').value = d.text;
    show();
  }
  function show() {
    $$('[data-sp-origin]').forEach((b) => b.classList.toggle('on', b.dataset.spOrigin === d.mode));
    $('.sp-row').hidden = d.mode !== 'stima';
    $('.sp-file').hidden = d.mode !== 'file';
    const a = autoLwl();
    $('[data-sp="lwl"]').placeholder = a ? `automatica: ${dec(a)}` : '';
    const sp = screenPolar();
    $('[data-sp="local"]').hidden = !sp || sp.trim() === d.text.trim();
    draw();
  }
  const changed = () => { o.dirty(); show(); };

  $$('[data-sp-origin]').forEach((b) => b.addEventListener('click', () => {
    if (d.mode === b.dataset.spOrigin) return;
    d.mode = b.dataset.spOrigin;
    // passando alla tabella senza averne una si parte dalla stima, da correggere
    if (d.mode === 'file' && !d.text.trim()) { const r = current(); if (!r.p) { const l = lwlOf(); if (l) d.text = formatPolar(genPolar(l, d.kind)); } $('[data-sp="text"]').value = d.text; }
    changed();
  }));
  $('[data-sp="lwl"]').addEventListener('input', (e) => { const v = num(e.target.value); d.lwl = v > 0 ? v : null; changed(); });
  $('[data-sp="kind"]').addEventListener('change', (e) => { d.kind = e.target.value; changed(); });
  $('[data-sp="text"]').addEventListener('input', (e) => { d.text = e.target.value; d.name = null; changed(); });
  $('[data-boat="loa"]')?.addEventListener('input', () => { if (d && d.mode === 'stima') show(); });
  $('[data-sp="file"]').addEventListener('change', async (e) => {
    const f = e.target.files && e.target.files[0];
    e.target.value = '';
    if (!f) return;
    if (f.size > 64 * 1024) return o.msg('File troppo grande per una polare', 'bad');
    const txt = await f.text();
    try { d.text = formatPolar(parsePolar(txt)); } catch (err) { return o.msg(`File non riconosciuto: ${err.message}`, 'bad'); }
    d.name = f.name.slice(0, 80);
    $('[data-sp="text"]').value = d.text;
    changed();
    o.msg(`Importato ${d.name}: controlla il disegno e salva`, 'warn');
  });
  $('[data-sp="local"]').addEventListener('click', () => {
    const t = screenPolar();
    if (!t) return;
    try { d.text = formatPolar(parsePolar(t)); } catch (err) { return o.msg(`La polare di questo schermo non è valida: ${err.message}`, 'bad'); }
    d.name = null;
    $('[data-sp="text"]').value = d.text;
    changed();
  });
  window.addEventListener('resize', () => { if (d && !$('#sp-cv').hidden) draw(); });

  return {
    render,
    /** La pagina è diventata visibile: il disegno ha bisogno delle misure vere. */
    redraw: () => { if (d) show(); },
    /** Sezione da salvare, o null (con il messaggio) se non va. */
    value() {
      const r = current();
      if (r.err) { o.msg(r.err, 'bad'); return null; }
      return { mode: d.mode, lwl: d.lwl, kind: d.kind, text: d.text.trim() ? d.text : null, name: d.name };
    },
  };
}
