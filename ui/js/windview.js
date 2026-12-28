// Schermata Vento della Navigazione (la stessa di Navigate Core Junior), per le barche a vela con
// gli strumenti del vento: quadrante con la barca al centro,
// settori di bolina (rosso a sinistra, verde a dritta, 20-60°), lancetta del vento apparente e
// triangolo del vento reale. Al centro la velocità del vento scelto (apparente o reale, si cambia
// toccando il quadrante); sotto VMG, velocità sull'acqua e direzione del vento reale.
// I colori dei due venti sono quelli della Bussola (--app-wind, --true-wind), in ogni tema.
// Grafica originale del progetto.
import { t as tr } from './i18n.js';
import { fmt } from './units.js';

const D2R = Math.PI / 180;
const KN = 1.943844;
const NS = 'http://www.w3.org/2000/svg';
const num = (v) => Number.isFinite(v);
const deg = (rad) => rad / D2R;

function polar(r, a) { // a in gradi, 0 = prua, positivo verso dritta
  return [r * Math.sin(a * D2R), -r * Math.cos(a * D2R)];
}
function arc(r, a0, a1) {
  const [x0, y0] = polar(r, a0), [x1, y1] = polar(r, a1);
  const large = Math.abs(a1 - a0) > 180 ? 1 : 0;
  return `M${x0.toFixed(1)},${y0.toFixed(1)} A${r},${r} 0 ${large} ${a1 > a0 ? 1 : 0} ${x1.toFixed(1)},${y1.toFixed(1)}`;
}

function dialSvg() {
  const ticks = [];
  for (let a = 0; a < 360; a += 10) {
    const major = a % 30 === 0;
    const [x0, y0] = polar(major ? 138 : 144, a), [x1, y1] = polar(152, a);
    ticks.push(`<line x1="${x0.toFixed(1)}" y1="${y0.toFixed(1)}" x2="${x1.toFixed(1)}" y2="${y1.toFixed(1)}" class="wv-tick${major ? ' major' : ''}"/>`);
  }
  const labels = [];
  for (const a of [30, 60, 90, 120]) {
    for (const s of [-1, 1]) {
      const [x, y] = polar(118, a * s);
      labels.push(`<text x="${x.toFixed(1)}" y="${(y + 6).toFixed(1)}" class="wv-lab">${a}</text>`);
    }
  }
  return `
  <svg class="wv-svg" viewBox="-170 -170 340 340" aria-hidden="true">
    <circle r="160" class="wv-bezel"/>
    <circle r="153" class="wv-face"/>
    <path d="${arc(147, -60, -20)}" class="wv-sector port"/>
    <path d="${arc(147, 20, 60)}" class="wv-sector stbd"/>
    ${ticks.join('')}
    ${labels.join('')}
    <path d="M0,-92 C26,-56 34,-6 30,52 L24,84 L-24,84 L-30,52 C-34,-6 -26,-56 0,-92 Z" class="wv-hull"/>
    <g class="wv-true" data-k="true"><path d="M0,-156 L-9,-136 L9,-136 Z"/></g>
    <g class="wv-app" data-k="app">
      <path d="M-3,30 L-2,-140 L0,-150 L2,-140 L3,30 Z"/>
      <circle r="11"/>
    </g>
  </svg>`;
}

export function createWind(el) {
  el.innerHTML = `
    <div class="wv">
      <div class="wv-dial" role="button" tabindex="0" title="Tocca per apparente / reale">
        ${dialSvg()}
        <div class="wv-read">
          <div class="wv-mode" data-w="mode">APPARENTE</div>
          <div class="wv-speed"><span data-w="speed">—</span><small>nodi</small></div>
          <div class="wv-angle" data-w="angle">—</div>
        </div>
      </div>
      <div class="wv-row">
        <div><span>VMG</span><b data-w="vmg">—</b></div>
        <div><span>STW</span><b data-w="stw">—</b></div>
        <div><span>Vento reale da</span><b data-w="twd">—</b></div>
        <div data-w="otherBox"><span data-w="otherLab">Reale</span><b data-w="other">—</b></div>
      </div>
      <div class="lp-note"><div>Lancetta: vento apparente · triangolo: vento reale · rosso e verde: bolina</div></div>
    </div>`;
  const q = (k) => el.querySelector(`[data-w="${k}"]`);
  const root = el.querySelector('.wv');
  const app = el.querySelector('.wv-app'), tru = el.querySelector('.wv-true');
  let mode = 'app';
  try { mode = localStorage.getItem('nc.wind.mode') === 'true' ? 'true' : 'app'; } catch { /* niente */ }
  let data = {};
  const dial = el.querySelector('.wv-dial');
  const toggle = () => { mode = mode === 'app' ? 'true' : 'app'; try { localStorage.setItem('nc.wind.mode', mode); } catch { /* niente */ } render(); };
  dial.addEventListener('click', toggle);
  dial.addEventListener('keydown', (e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); toggle(); } });

  const kn = (ms) => (num(ms) ? (ms * KN).toFixed(1) : '—');
  const knots = (ms) => (num(ms) ? `${kn(ms)} ${tr('nodi')}` : '—');

  function render() {
    const { awa, aws, twa, tws, twd, stw, vmg } = data;
    const showA = num(awa), showT = num(twa);
    app.style.display = showA ? '' : 'none';
    tru.style.display = showT ? '' : 'none';
    if (showA) app.setAttribute('transform', `rotate(${deg(awa).toFixed(1)})`);
    if (showT) tru.setAttribute('transform', `rotate(${deg(twa).toFixed(1)})`);
    const isApp = mode === 'app';
    q('mode').textContent = tr(isApp ? 'APPARENTE' : 'REALE');
    q('speed').textContent = kn(isApp ? aws : tws);
    q('angle').textContent = fmt.relShort(isApp ? awa : twa);
    q('otherLab').textContent = `${tr(isApp ? 'Reale' : 'Apparente')} ${fmt.relShort(isApp ? twa : awa)}`;
    q('other').textContent = knots(isApp ? tws : aws);
    q('vmg').textContent = knots(vmg);
    q('stw').textContent = knots(stw);
    q('twd').textContent = num(twd) ? `${String(Math.round((deg(twd) % 360 + 360) % 360)).padStart(3, '0')}°` : '—';
    root.classList.toggle('wv-app-mode', isApp);
  }
  return {
    update(d) { data = d; render(); },
  };
}
