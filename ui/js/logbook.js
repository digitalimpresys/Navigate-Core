// Vista "Giornale": il giornale di bordo tenuto dal core (/api/v1/logbook). A sinistra i giorni,
// a destra le voci del giorno con i dati del momento; in alto i tasti per scrivere una voce a mano.
// Le voci non si cancellano né si modificano: una correzione è una nuova nota, come sulla carta.

import { t, LOCALE } from './i18n.js';

const $ = (s, el = document) => el.querySelector(s);
const esc = (x) => String(x ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);

// Voci: nome, icona (un carattere) e classe di colore.
export const EV = {
  partenza: ['Partenza', '⛵︎', 'go'],
  arrivo: ['Arrivo', '⚓︎', 'stop'],
  ora: ['Ora piena', '🕐︎', 'auto'],
  'ancora-giu': ['Ancora giù', '⚓︎', 'stop'],
  'ancora-su': ['Ancora su', '⚓︎', 'go'],
  mob: ['Uomo a mare', '⚠︎', 'bad'],
  allarme: ['Allarme', '⚠︎', 'bad'],
  nota: ['Nota', '✎', ''],
  'motore-on': ['Motore acceso', '⚙︎', ''],
  'motore-off': ['Motore spento', '⚙︎', ''],
  'vele-su': ['Vele su', '⛵︎', ''],
  'vele-giu': ['Vele giù', '⛵︎', ''],
  terzarolo: ['Terzarolo', '⛵︎', ''],
  meteo: ['Meteo', '☁︎', ''],
  equipaggio: ['Equipaggio', '☺︎', ''],
  manovra: ['Manovra', '↻', ''],
};
const QUICK = ['partenza', 'arrivo', 'motore-on', 'motore-off', 'vele-su', 'vele-giu', 'terzarolo', 'meteo'];

const pad = (n) => String(n).padStart(2, '0');
function latlon(lat, lon) {
  const f = (v, p, n) => { const a = Math.abs(v), d = Math.floor(a); return `${d}°${((a - d) * 60).toFixed(2).padStart(5, '0')}′${v >= 0 ? p : n}`; };
  return Number.isFinite(lat) ? `${f(lat, 'N', 'S')} ${f(lon, 'E', 'W')}` : '';
}
const hhmm = (ms) => { const d = new Date(ms); return `${pad(d.getHours())}:${pad(d.getMinutes())}`; };
function dayTitle(day, today) {
  const [y, m, d] = day.split('-').map(Number);
  const s = new Date(y, m - 1, d).toLocaleDateString(LOCALE, { weekday: 'long', day: 'numeric', month: 'long', year: 'numeric' });
  const yest = new Date(); yest.setDate(yest.getDate() - 1);
  const yd = `${yest.getFullYear()}-${pad(yest.getMonth() + 1)}-${pad(yest.getDate())}`;
  return day === today ? `${t('Oggi')} · ${s}` : day === yd ? `${t('Ieri')} · ${s}` : s.charAt(0).toUpperCase() + s.slice(1);
}
const nm = (v) => `${(v || 0).toFixed(1).replace('.', ',')} NM`;

export function createLogbookView(root, { coreBase, demo } = {}) {
  const daysEl = $('#lb-days', root), main = $('#lb-main', root);
  const localDay = () => { const d = new Date(); return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`; };
  let days = [], today = localDay(), sel = null, entries = [], note = '', msg = '', busy = false;

  async function api(path, opts) {
    if (demo) return demo(path, opts);
    let base = null;
    try { base = coreBase(); } catch { /* plancia ancora in avvio */ }
    if (base === null || base === undefined) { setTimeout(load, 1500); throw new Error(t('collegamento al core…')); }
    const r = await fetch(`${base}${path}`, { cache: 'no-store', ...opts });
    const j = await r.json().catch(() => ({}));
    if (!r.ok) throw new Error(j.error || `errore ${r.status}`);
    return j;
  }

  async function load() {
    try {
      const j = await api('/api/v1/logbook/days');
      days = j.days || []; today = j.today || today;
      if (!days.some((d) => d.day === today)) days.unshift({ day: today, n: 0, nm: 0 });
      if (!sel || !days.some((d) => d.day === sel)) sel = today;
      const e = await api(`/api/v1/logbook?day=${sel}`);
      entries = e.entries || [];
      msg = '';
    } catch (err) { msg = String(err.message || err); }
    render();
  }

  function renderDays() {
    daysEl.innerHTML = days.map((d) => `
      <button class="bt-row lb-day ${d.day === sel ? 'on' : ''}" data-day="${d.day}">
        <span class="bt-name">${esc(dayTitle(d.day, today))}</span>
        <span class="bt-sub">${d.n ? `${d.n} ${d.n === 1 ? t('voce') : t('voci')} · ${nm(d.nm)}${d.first ? ` · ${hhmm(d.first)}–${hhmm(d.last)}` : ''}` : t('nessuna voce')}${d.sim ? ` · <span class="warn">${t('simulazione')}</span>` : ''}</span>
      </button>`).join('');
  }

  function entryHtml(e) {
    const [name, ic, cls] = EV[e.ev] || [e.ev, '•', ''];
    const chips = [
      Number.isFinite(e.cog) && Number.isFinite(e.sog) ? `${t('Rotta')} ${pad(Math.round(e.cog)).padStart(3, '0')}° · ${String(e.sog).replace('.', ',')} kn` : Number.isFinite(e.sog) ? `${String(e.sog).replace('.', ',')} kn` : '',
      Number.isFinite(e.hdg) ? `${t('Prua')} ${String(Math.round(e.hdg)).padStart(3, '0')}°` : '',
      Number.isFinite(e.tws) ? `${t('Vento')} ${Number.isFinite(e.twd) ? `${String(Math.round(e.twd)).padStart(3, '0')}° ` : ''}${Math.round(e.tws)} kn` : '',
      Number.isFinite(e.depth) ? `${t('Fondale')} ${String(e.depth).replace('.', ',')} m` : '',
      Number.isFinite(e.baro) ? `${e.baro} hPa` : '',
      Number.isFinite(e.nm) && e.nm >= 0.05 ? `+${nm(e.nm)}` : '',
    ].filter(Boolean);
    return `
      <div class="lb-entry ${cls}">
        <div class="lb-time">${hhmm(e.t)}</div>
        <div class="lb-dot" aria-hidden="true">${ic}</div>
        <div class="lb-body">
          <div class="lb-ev">${esc(t(name))}${e.auto ? ` <span class="lb-auto">${t('automatica')}</span>` : ''}${e.sim ? ` <span class="lb-auto warn">${t('simulazione')}</span>` : ''}${e.est ? ` <span class="lb-auto warn">${t('posizione stimata')}</span>` : ''}</div>
          ${e.text ? `<div class="lb-text">${esc(e.text)}</div>` : ''}
          <div class="lb-pos">${latlon(e.lat, e.lon) || t('posizione non nota')}</div>
          ${chips.length ? `<div class="lb-chips">${chips.map((c) => `<span>${esc(c)}</span>`).join('')}</div>` : ''}
        </div>
      </div>`;
  }

  function render() {
    renderDays();
    const d = days.find((x) => x.day === sel) || { n: 0, nm: 0 };
    const isToday = sel === today;
    const tot = entries.reduce((s, e) => s + (e.nm || 0), 0);
    const maxSog = Math.max(0, ...entries.map((e) => e.sog || 0));
    main.innerHTML = `
      <div class="lb-head">
        <div>
          <div class="bt-head">${esc(dayTitle(sel || today, today))}</div>
          <div class="lb-sum">
            <span><b>${nm(tot || d.nm)}</b> ${t('percorse')}</span>
            <span><b>${entries.length}</b> ${entries.length === 1 ? t('voce') : t('voci')}</span>
            ${entries.length ? `<span>${t('dalle')} <b>${hhmm(entries[0].t)}</b> ${t('alle')} <b>${hhmm(entries[entries.length - 1].t)}</b></span>` : ''}
            ${maxSog ? `<span>${t('max')} <b>${String(maxSog).replace('.', ',')} kn</b></span>` : ''}
          </div>
        </div>
        ${entries.length ? `<a class="set-btn lb-csv" href="${demo ? '#' : `${(() => { try { return coreBase() || ''; } catch { return ''; } })()}/api/v1/logbook.csv?day=${sel}`}" download>${t('Esporta CSV')}</a>` : ''}
      </div>
      ${isToday ? `
      <div class="lb-quick">${QUICK.map((k) => `<button class="set-btn" data-ev="${k}">${esc(t(EV[k][0]))}</button>`).join('')}</div>
      <div class="bt-send lb-note">
        <input class="set-input" id="lb-text" type="text" maxlength="500" placeholder="${t('Scrivi una nota sul giornale…')}" value="${esc(note)}">
        <button class="set-btn primary" data-ev="nota" ${busy ? 'disabled' : ''}>${t('Scrivi')}</button>
      </div>` : ''}
      ${msg ? `<div class="lb-msg">${esc(msg)}</div>` : ''}
      <div class="lb-list">
        ${entries.length ? entries.slice().reverse().map(entryHtml).join('') : `<p class="muted lb-empty">${isToday ? t('Ancora nessuna voce oggi. Partenza, arrivo e ogni ora in navigazione si scrivono da soli; il resto con i tasti qui sopra.') : t('Nessuna voce in questo giorno.')}</p>`}
      </div>
      <p class="muted lb-foot">${t('Le voci non si cancellano: per correggere scrivi una nuova nota. Il giornale aiuta, ma non sostituisce quello di carta richiesto a bordo.')}</p>`;
  }

  root.addEventListener('click', async (e) => {
    const day = e.target.closest('[data-day]');
    if (day) { sel = day.dataset.day; entries = []; render(); load(); return; }
    const b = e.target.closest('[data-ev]');
    if (!b || busy) return;
    const ev = b.dataset.ev;
    const text = $('#lb-text', root)?.value.trim() || '';
    if (ev === 'nota' && !text) { msg = t('Scrivi prima il testo della nota'); render(); return; }
    busy = true;
    try {
      await api('/api/v1/logbook', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ ev, text }) });
      note = ''; msg = '';
    } catch (err) { msg = `${t('Non scritta')}: ${err.message || err}`; note = text; }
    busy = false;
    load();
  });
  root.addEventListener('input', (e) => { if (e.target.id === 'lb-text') note = e.target.value; });

  let timer = null;
  return {
    show() { load(); clearInterval(timer); timer = setInterval(() => { if (!document.activeElement || document.activeElement.id !== 'lb-text') load(); }, 15000); },
    hide() { clearInterval(timer); timer = null; },
  };
}
