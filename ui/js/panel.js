// Pannello elettrico: strumenti (amperometro, voltmetro), selettore batterie e circuiti.

import * as store from './store.js';
import { initTheme } from './theme.js';
import { CIRCUITS, ICONS } from './circuits.js';
import { startElectricalMock } from './electrical-source.js';

const $ = (s) => document.querySelector(s);
const g = store.get;

initTheme();
const tick = () => { $('#sb-clock').textContent = new Date().toLocaleTimeString('it-IT', { hour: '2-digit', minute: '2-digit' }); };
tick(); setInterval(tick, 10000);

// ---------- Strumenti analogici ----------
const ARC = 110; // ampiezza in gradi, centrata in alto
function gauge(svg, { min, max, step, major, zone }) {
  const R = 92;
  const pt = (v, r) => {
    const a = ((v - min) / (max - min) - 0.5) * ARC * Math.PI / 180;
    return [Math.sin(a) * r, -Math.cos(a) * r];
  };
  const arc = (a, b, r) => {
    const [x1, y1] = pt(a, r), [x2, y2] = pt(b, r);
    return `M${x1},${y1} A${r},${r} 0 0 1 ${x2},${y2}`;
  };
  let s = `<path class="g-track" d="${arc(min, max, R)}"/>`;
  if (zone) s += `<path class="g-zone" d="${arc(zone[0], zone[1], R)}"/>`;
  for (let v = min; v <= max + 1e-9; v += step) {
    const isMajor = Math.abs(v / major - Math.round(v / major)) < 1e-6;
    const [x1, y1] = pt(v, R - 9), [x2, y2] = pt(v, R - (isMajor ? 20 : 14));
    s += `<line class="g-tick${isMajor ? ' major' : ''}" x1="${x1}" y1="${y1}" x2="${x2}" y2="${y2}"/>`;
    if (isMajor) { const [tx, ty] = pt(v, R - 31); s += `<text class="g-num" x="${tx}" y="${ty}">${v}</text>`; }
  }
  s += `<line class="g-needle" x1="0" y1="0" x2="0" y2="${-(R - 4)}"/><circle class="g-hub" r="6"/>`;
  svg.innerHTML = s;
  const needle = svg.querySelector('.g-needle');
  return (v) => {
    const c = Math.max(min, Math.min(max, Number.isFinite(v) ? v : min));
    const deg = ((c - min) / (max - min) - 0.5) * ARC;
    needle.style.transform = `rotate(${deg}deg)`;
  };
}
const ampGauge = gauge($('#amp-gauge'), { min: 0, max: 30, step: 2, major: 10 });
const voltGauge = gauge($('#volt-gauge'), { min: 0, max: 15, step: 1, major: 5, zone: [12, 14.4] });

// ---------- Circuiti ----------
for (const col of [0, 1]) {
  $(`#col-${col}`).innerHTML = CIRCUITS.filter((c) => c.col === col).map((c) => `
    <button class="circuit" data-id="${c.id}" aria-pressed="false">
      <span class="c-icon"><svg viewBox="0 0 24 24">${ICONS[c.icon]}</svg></span>
      <span style="min-width:0"><div class="c-name">${c.name}</div><div class="c-sub">${c.sub}</div></span>
      <span class="c-amp">—</span>
      <span class="led" aria-hidden="true"></span>
      <span class="sw" aria-hidden="true"></span>
    </button>`).join('');
}
const rows = [...document.querySelectorAll('.circuit')];

const SEL_LABEL = { off: 'Spento: nessuna alimentazione', 1: 'Batteria 1', 2: 'Batteria 2', both: 'Batterie 1 e 2 in parallelo' };
const SEL_ANGLE = { off: -75, 1: -25, both: 25, 2: 75 };

function render() {
  for (const row of rows) {
    const id = row.dataset.id;
    const on = g(`elec.circuit.${id}.on`) === true;
    const powered = g(`elec.circuit.${id}.powered`) === true;
    const amps = g(`elec.circuit.${id}.current`);
    row.classList.toggle('on', on);
    row.classList.toggle('powered', powered);
    row.setAttribute('aria-pressed', String(on));
    row.querySelector('.c-amp').textContent = powered && Number.isFinite(amps) ? `${amps.toFixed(1)} A` : on ? '0 A' : '—';
  }
  const load = g('elec.load.current');
  const volt = g('elec.battery.house.voltage');
  ampGauge(load); voltGauge(volt);
  $('#amp-val').textContent = Number.isFinite(load) ? load.toFixed(1) : '—';
  $('#volt-val').textContent = Number.isFinite(volt) ? volt.toFixed(2) : '—';
  $('#sb-volt').textContent = Number.isFinite(volt) ? `${volt.toFixed(1)} V` : '—';

  const sel = g('elec.selector') ?? 'off';
  $('#knob').style.transform = `rotate(${SEL_ANGLE[sel]}deg)`;
  $('#sel-state').textContent = SEL_LABEL[sel];
  document.querySelectorAll('#selector button').forEach((b) => b.classList.toggle('on', b.dataset.sel === sel));
  document.querySelector('.selector-card').classList.toggle('off', sel === 'off');
}

store.onUpdate(render);
const panel = startElectricalMock(store.apply);

rows.forEach((row) => row.addEventListener('click', () => {
  const id = row.dataset.id;
  panel.setCircuit(id, g(`elec.circuit.${id}.on`) !== true);
}));
document.querySelectorAll('#selector button').forEach((b) => b.addEventListener('click', () => panel.setSelector(b.dataset.sel)));
