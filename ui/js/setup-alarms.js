// Setup → Allarmi: soglie di fondale, batterie, GPS e arrivo (sezione "alarms" del Setup, lette
// dal core in core/src/alarms.rs) e profilo del rischio collisione (impostazioni del nodo, /api/config).

const $ = (s) => document.querySelector(s);
const $$ = (s) => [...document.querySelectorAll(s)];
export const DEFAULT_ALARMS = { depthOn: true, depthMin: 3, batteryOn: true, houseMin: null, engineMin: null, gpsOn: true, gpsAfterS: 30, arrivalOn: true };
const LIMITS = { depthMin: [0.5, 100], houseMin: [5, 60], engineMin: [5, 60], gpsAfterS: [5, 600] };

// Come default_min nel core: soglia automatica dal tipo della prima batteria di quell'uso.
function autoMin(power, role) {
  const b = (power?.batteries || []).find((x) => x.role === role);
  const per12 = b?.chem === 'lifepo4' ? 12.8 : 11.8;
  return +(per12 * Math.max(1, Math.round((b?.volts || 12) / 12))).toFixed(1);
}
const fmt = (v) => String(v).replace('.', ',');

/**
 * o.get(): impostazioni salvate; o.power(): impianto elettrico; o.save(alarms): salva la sezione;
 * o.dirty(); o.msg(text, cls); o.postConfig(form) → Response | null (rischio collisione).
 */
export function initAlarms(o) {
  let col = null;
  const customRow = () => { $('#al-custom').hidden = $('[data-col="alarmProfile"]').value !== '4'; };
  function render() {
    const a = { ...DEFAULT_ALARMS, ...(o.get() || {}) };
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
