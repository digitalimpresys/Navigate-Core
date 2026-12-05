// Pilota automatico (SeaTalk 1, Autohelm ST4000): riquadro sulla carta di Navigazione con modo,
// rotta impostata, prua e timone, e i tasti di un telecomando: Standby, Auto, −10, −1, +1, +10,
// virata. Ogni tasto chiede conferma sullo schermo; il core lo manda solo se i comandi sono
// accesi nel Setup e il pilota risponde, e dice "fatto" solo quando il pilota lo mostra.

import * as store from './store.js';
import { lang } from './i18n.js';
import { confirmBox, notice } from './dialogs.js';

const L = (it, en) => (lang === 'en' ? en : it);
const deg = (r) => (Number.isFinite(r) ? String(Math.round(((r * 180 / Math.PI) % 360 + 360) % 360)).padStart(3, '0') + '°' : '—');
const MODES = { standby: ['STANDBY', 'STANDBY'], auto: ['AUTO', 'AUTO'], vane: ['VENTO', 'WIND'], track: ['ROTTA', 'TRACK'] };

export function initAutopilot(host) {
  const el = document.createElement('div');
  el.className = 'glass pil-card';
  el.hidden = true;
  el.innerHTML = `<div class="pil-head"><span class="pil-title">${L('Pilota', 'Autopilot')}</span><b class="pil-mode">—</b><span class="pil-sim" hidden>${L('finto', 'simulated')}</span></div>
    <div class="pil-vals"><div><span class="k">${L('ROTTA', 'COURSE')}</span><span class="v" data-p="course">—</span></div>
      <div><span class="k">${L('PRUA', 'HEADING')}</span><span class="v" data-p="heading">—</span></div>
      <div><span class="k">${L('TIMONE', 'RUDDER')}</span><span class="v" data-p="rudder">—</span></div></div>
    <div class="pil-alarm" hidden></div>
    <div class="pil-row"><button class="set-btn" data-cmd="standby">Standby</button><button class="set-btn primary" data-cmd="auto">Auto</button></div>
    <div class="pil-row pil-steer"><button class="set-btn" data-cmd="-10">−10</button><button class="set-btn" data-cmd="-1">−1</button><button class="set-btn" data-cmd="+1">+1</button><button class="set-btn" data-cmd="+10">+10</button></div>
    <div class="pil-row"><button class="set-btn" data-cmd="tack-port">◀ ${L('Virata', 'Tack')}</button><button class="set-btn" data-cmd="tack-starboard">${L('Virata', 'Tack')} ▶</button></div>
    <div class="pil-msg"></div>`;
  host.appendChild(el);
  const $ = (s) => el.querySelector(s);
  let info = null, busy = false;

  async function poll() {
    try {
      const r = await fetch('/api/v1/autopilot', { cache: 'no-store', signal: AbortSignal.timeout(5000) });
      info = r.ok ? await r.json() : null;
    } catch { info = null; }
    render();
  }
  poll();
  setInterval(poll, 3000);

  function render() {
    const mode = store.get('autopilot.mode');
    const show = !!info && (info.sim || info.interface) && (info.status?.linked || !!mode);
    el.hidden = !show;
    if (!show) return;
    const m = MODES[mode] || ['—', '—'];
    $('.pil-mode').textContent = lang === 'en' ? m[1] : m[0];
    $('.pil-mode').className = `pil-mode${mode === 'auto' || mode === 'track' || mode === 'vane' ? ' on' : ''}`;
    $('.pil-sim').hidden = !info.sim;
    $('[data-p="course"]').textContent = mode === 'standby' ? '—' : deg(store.get('autopilot.course'));
    $('[data-p="heading"]').textContent = deg(store.get('autopilot.heading'));
    const rd = store.get('autopilot.rudder');
    $('[data-p="rudder"]').textContent = Number.isFinite(rd) ? `${Math.abs(Math.round(rd * 180 / Math.PI))}° ${rd >= 0 ? (lang === 'en' ? 'STBD' : 'D') : (lang === 'en' ? 'PORT' : 'S')}` : '—';
    const al = store.get('autopilot.alarm');
    $('.pil-alarm').hidden = !al;
    $('.pil-alarm').textContent = al === 'offCourse' ? L('Fuori rotta', 'Off course') : al === 'windShift' ? L('Salto di vento', 'Wind shift') : '';
    const can = info.sim || info.commands;
    el.querySelectorAll('[data-cmd]').forEach((b) => {
      const c = b.dataset.cmd, needAuto = c !== 'auto' && c !== 'standby';
      b.disabled = busy || !can || !mode || (needAuto && mode !== 'auto');
    });
    if (!busy) $('.pil-msg').textContent = can ? '' : L('Comandi spenti: si accendono in Setup → Barca', 'Commands off: turn them on in Setup → Boat');
  }
  store.onUpdate(() => { if (!el.hidden || store.get('autopilot.mode')) render(); });

  function question(cmd) {
    const crs = store.get('autopilot.course'), hdg = store.get('autopilot.heading');
    const d = { '-1': -1, '-10': -10, '+1': 1, '+10': 10, 'tack-port': -100, 'tack-starboard': 100 }[cmd];
    if (cmd === 'auto') return [L(`Inserire il pilota in AUTO? Terrà la prua attuale (${deg(hdg)}).`, `Engage the autopilot in AUTO? It will hold the current heading (${deg(hdg)}).`), 'Auto'];
    if (cmd === 'standby') return [L('Mettere il pilota in STANDBY? Si torna a governare a mano.', 'Put the autopilot in STANDBY? You steer by hand again.'), 'Standby'];
    const to = Number.isFinite(crs) ? deg(crs + d * Math.PI / 180) : '—';
    if (Math.abs(d) === 100) return [L(`Virare ${d < 0 ? 'a sinistra' : 'a dritta'} di 100°? Rotta da ${deg(crs)} a ${to}. Prepara le scotte.`, `Tack ${d < 0 ? 'to port' : 'to starboard'} by 100°? Course from ${deg(crs)} to ${to}. Get the sheets ready.`), L('Vira', 'Tack')];
    return [L(`Cambiare la rotta del pilota di ${d > 0 ? '+' : '−'}${Math.abs(d)}°? Da ${deg(crs)} a ${to}.`, `Change the autopilot course by ${d > 0 ? '+' : '−'}${Math.abs(d)}°? From ${deg(crs)} to ${to}.`), `${d > 0 ? '+' : '−'}${Math.abs(d)}°`];
  }

  el.addEventListener('click', async (e) => {
    const b = e.target.closest('[data-cmd]');
    if (!b || b.disabled || busy) return;
    const cmd = b.dataset.cmd;
    const [text, ok] = question(cmd);
    if (!(await confirmBox(text, ok))) return;
    busy = true; render();
    $('.pil-msg').textContent = L('Mando al pilota…', 'Sending to the autopilot…');
    let res = null;
    try {
      const r = await fetch('/api/v1/autopilot', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ cmd, confirmed: true }), signal: AbortSignal.timeout(8000) });
      res = await r.json().catch(() => ({ ok: false }));
    } catch { res = { ok: false, error: L('Il Raspberry non risponde', 'The Raspberry does not answer') }; }
    busy = false;
    $('.pil-msg').textContent = res.ok ? L('✓ fatto', '✓ done') : '';
    render();
    if (!res.ok) notice(L('Comando non eseguito', 'Command not done'), (res.error || '').replace(/[&<>]/g, ''), 'warn');
    else setTimeout(() => { if (!busy) $('.pil-msg').textContent = ''; }, 2500);
  });
}
