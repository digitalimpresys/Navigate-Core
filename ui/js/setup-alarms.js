// Setup → Allarmi: soglie di fondale, batterie, GPS, arrivo, vento, motore e ingressi della
// 8DI8DO (sezione "alarms" del Setup, lette dal core in core/src/alarms.rs) e profilo del rischio
// collisione (impostazioni del nodo, /api/config). "Prova": POST /api/v1/alarms/test {kind}.

const $ = (s) => document.querySelector(s);
const $$ = (s) => [...document.querySelectorAll(s)];
export const DEFAULT_ALARMS = { depthOn: true, depthMin: 3, batteryOn: true, houseMin: null, engineMin: null, gpsOn: true, gpsAfterS: 30, arrivalOn: true, xteOn: true, xteMaxM: 100,
  windOn: true, windMaxKn: 25, engineOn: true, engineMaxC: 95, inputs: [] };
const LIMITS = { depthMin: [0.5, 100], houseMin: [5, 60], engineMin: [5, 60], gpsAfterS: [5, 600], xteMaxM: [10, 5000], windMaxKn: [8, 80], engineMaxC: [50, 130] };
const INPUTS = ['I1', 'I2', 'I3', 'I4', 'I5', 'I6', 'I7', 'I8'];
const IN_DEFAULT = { on: false, name: '', when: 'closed', delayS: 5, level: 'alarm', mode: 'contact', pumpMaxMin: 3, pumpMaxStarts: 6 };
const esc = (x) => String(x ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);

// Come default_min nel core: soglia automatica dal tipo della prima batteria di quell'uso.
function autoMin(power, role) {
  const b = (power?.batteries || []).find((x) => x.role === role);
  const per12 = b?.chem === 'lifepo4' ? 12.8 : 11.8;
  return +(per12 * Math.max(1, Math.round((b?.volts || 12) / 12))).toFixed(1);
}
const fmt = (v) => String(v).replace('.', ',');

/**
 * o.get(): impostazioni salvate; o.power(): impianto elettrico; o.save(alarms): salva la sezione;
 * o.dirty(); o.msg(text, cls); o.postConfig(form) → Response | null (rischio collisione);
 * o.inputNames(): nomi degli ingressi dati in Ingressi e uscite; o.api(method, path, body).
 */
export function initAlarms(o) {
  let col = null;
  let rows = [];                 // ingressi I1…I8 come nella pagina
  let liveTimer = null;

  function renderInputs() {
    $('#al-inputs').innerHTML = '<div class="al-in al-in-head"><b></b><span>usa</span><span>nome</span><span>tipo</span><span>quando</span><span>soglia di intervento</span><span>suono</span><span>adesso</span></div>' + rows.map((r) => {
      const pump = r.mode === 'pump';
      return `<div class="al-in ${r.on ? '' : 'off'}" data-row="${r.id}">
        <b>${r.id}</b>
        <label class="su-check" title="Usa come allarme"><input type="checkbox" data-in="on" ${r.on ? 'checked' : ''}></label>
        <input type="text" data-in="name" maxlength="40" placeholder="${esc(o.inputNames?.()?.[r.id]?.name || 'nome, es. Sentina')}" value="${esc(r.name)}">
        <select data-in="mode"><option value="contact" ${pump ? '' : 'selected'}>Contatto</option><option value="pump" ${pump ? 'selected' : ''}>Pompa (relè)</option></select>
        <select data-in="when"><option value="closed" ${r.when !== 'open' ? 'selected' : ''}>scatta chiuso</option><option value="open" ${r.when === 'open' ? 'selected' : ''}>scatta aperto</option></select>
        ${pump
          ? `<div class="al-pump"><div class="su-unit" title="Allarme se resta accesa più di così"><input data-in="pumpMaxMin" type="number" min="0" max="240" step="1" inputmode="numeric" value="${r.pumpMaxMin}"><b>min</b></div><div class="su-unit" title="Allarme se parte più volte di così in un'ora"><input data-in="pumpMaxStarts" type="number" min="0" max="120" step="1" inputmode="numeric" value="${r.pumpMaxStarts}"><b>/ora</b></div></div>`
          : `<div class="su-unit" title="Soglia di intervento: secondi in cui deve restare così"><input data-in="delayS" type="number" min="0" max="3600" step="1" inputmode="numeric" value="${r.delayS}"><b>s</b></div>`}
        <select data-in="level"><option value="alarm" ${r.level !== 'warn' ? 'selected' : ''}>Allarme</option><option value="warn" ${r.level === 'warn' ? 'selected' : ''}>Avviso</option></select>
        <span class="al-now" data-now="${r.id}">—</span>
      </div>`;
    }).join('');
  }
  function onRow(e, redraw) {
    const el = e.target.closest('[data-in]'), row = e.target.closest('[data-row]');
    if (!el || !row) return;
    const r = rows.find((x) => x.id === row.dataset.row), k = el.dataset.in;
    r[k] = el.type === 'checkbox' ? el.checked : el.value;
    // un nome scritto accende l'ingresso
    if (k === 'name' && el.value.trim() && !r.on) { r.on = true; row.querySelector('[data-in="on"]').checked = true; }
    row.classList.toggle('off', !r.on);
    o.dirty();
    if (redraw && k === 'mode') { renderInputs(); live(); }
  }
  $('#al-inputs').addEventListener('input', (e) => onRow(e, false));
  $('#al-inputs').addEventListener('change', (e) => onRow(e, true));

  // Stato adesso: ingressi della 8DI8DO, vento e motore.
  async function live() {
    clearTimeout(liveTimer);
    if ($('#su-alarms').hidden) return;
    let io = null, st = null;
    try { const r = await o.api('GET', '/api/v1/io'); if (r.ok) io = r.json; } catch { /* ignorato */ }
    try { const r = await o.api('GET', '/api/v1/state'); if (r.ok) st = r.json?.values; } catch { /* ignorato */ }
    const di = io?.master?.connected ? io.master.di || '' : null;
    for (const r of rows) {
      const el = $(`[data-now="${r.id}"]`);
      if (!el) continue;
      const c = di?.[Number(r.id.slice(1)) - 1];
      if (c == null) { el.textContent = 'scheda?'; el.className = 'al-now'; continue; }
      const closed = c === '1', active = closed !== (r.when === 'open');
      el.textContent = closed ? 'chiuso' : 'aperto';
      el.className = `al-now ${closed ? 'closed' : ''} ${r.on && active ? 'on' : ''}`;
    }
    const v = (p) => (st?.[p]?.fresh ? st[p].value : null);
    const tws = v('wind.tws'), aws = v('wind.aws');
    const w = Number.isFinite(tws) ? ['reale', tws, 'wind.tws'] : Number.isFinite(aws) ? ['apparente', aws, 'wind.aws'] : null;
    $('#al-wind-now').textContent = w ? `Adesso: vento ${w[0]} ${(w[1] * 1.943844).toFixed(0)} nodi (da ${st[w[2]].src})` : 'Adesso: nessun dato di vento dagli strumenti';
    const ct = v('engine.coolantTemp'), rpm = v('engine.rpm');
    $('#al-engine-now').textContent = Number.isFinite(ct)
      ? `Adesso: acqua del motore ${ct.toFixed(0)} °C${Number.isFinite(rpm) ? ` · ${Math.round(rpm)} giri/min` : ''}`
      : 'Adesso: nessun dato del motore (convertitore NMEA 2000 non collegato)';
    liveTimer = setTimeout(live, 2000);
  }

  $('#su-alarms').addEventListener('click', async (e) => {
    const b = e.target.closest('[data-test]');
    if (!b) return;
    let r = null;
    try { r = await o.api('POST', '/api/v1/alarms/test', { kind: b.dataset.test }); } catch { r = null; }
    if (r?.status === 401) o.msg('Serve di nuovo l\'accesso al Setup', 'bad');
    else if (!r?.ok) o.msg('Prova non partita: il core non ha risposto', 'bad');
    else o.msg('Prova: l\'allarme compare per 30 secondi su tutti gli schermi', 'good');
  });
  const customRow = () => { $('#al-custom').hidden = $('[data-col="alarmProfile"]').value !== '4'; };
  function render() {
    const a = { ...DEFAULT_ALARMS, ...(o.get() || {}) };
    const saved = Array.isArray(a.inputs) ? a.inputs : [];
    rows = INPUTS.map((id) => ({ ...IN_DEFAULT, id, ...saved.find((x) => x.id === id) }));
    renderInputs();
    live();
    $$('[data-al]').forEach((el) => {
      const k = el.dataset.al;
      if (el.type === 'checkbox') el.checked = a[k] !== false;
      else el.value = a[k] == null ? '' : a[k];
    });
    for (const [k, role] of [['houseMin', 'house'], ['engineMin', 'engine']]) {
      $(`[data-al="${k}"]`).placeholder = `automatica: ${fmt(autoMin(o.power(), role))}`;
    }
  }
  async function refresh() {
    try {
      const r = await fetch('/api/config', { cache: 'no-store', signal: AbortSignal.timeout(5000) });
      col = r.ok ? await r.json() : null;
    } catch { col = null; }
    const card = $('[data-col="alarmProfile"]').closest('.al-card');
    card.hidden = !col;
    if (!col) return;
    $('[data-col="alarmProfile"]').value = col.alarmProfile ?? 1;
    $('[data-col="alarmRange"]').value = col.alarmRange ?? 3;
    $('[data-col="alarmCpa"]').value = col.alarmCpa ?? 0.1;
    $('[data-col="alarmTcpa"]').value = col.alarmTcpa ?? 5;
    customRow();
  }
  $$('[data-al], [data-col]').forEach((el) => el.addEventListener(el.type === 'checkbox' || el.tagName === 'SELECT' ? 'change' : 'input', () => { customRow(); o.dirty(); }));
  $('[data-save="alarms"]').addEventListener('click', async () => {
    const out = {};
    for (const el of $$('[data-al]')) {
      const k = el.dataset.al;
      if (el.type === 'checkbox') { out[k] = el.checked; continue; }
      const t = el.value.trim().replace(',', '.');
      if (!t) { out[k] = k === 'houseMin' || k === 'engineMin' ? null : DEFAULT_ALARMS[k]; continue; }
      const v = Number(t), [lo, hi] = LIMITS[k];
      if (!Number.isFinite(v) || v < lo || v > hi) { o.msg(`Valore fuori misura (da ${fmt(lo)} a ${fmt(hi)})`, 'bad'); el.focus(); return; }
      out[k] = v;
    }
    out.inputs = [];
    for (const r of rows) {
      if (!r.on && !String(r.name).trim()) continue;
      const n = (k, lo, hi, d) => { const v = Number(String(r[k]).replace(',', '.')); return Number.isFinite(v) && v >= lo && v <= hi ? v : d; };
      out.inputs.push({ id: r.id, on: !!r.on, name: String(r.name).trim(), when: r.when, level: r.level, mode: r.mode,
        delayS: n('delayS', 0, 3600, 5), pumpMaxMin: n('pumpMaxMin', 0, 240, 3), pumpMaxStarts: Math.round(n('pumpMaxStarts', 0, 120, 6)) });
    }
    if (col) {
      const f = new URLSearchParams();
      $$('[data-col]').forEach((el) => f.set(el.dataset.col, el.value.trim().replace(',', '.')));
      const r = await o.postConfig(f);
      if (r && !r.ok) { o.msg(r.status === 401 ? 'Serve di nuovo l\'accesso al Setup' : 'Rischio collisione NON salvato: riprova', 'bad'); return; }
    }
    await o.save(out);
  });
  return { render, refresh };
}
