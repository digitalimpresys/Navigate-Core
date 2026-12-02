// Pagina di avvio: barca 3D, luci di navigazione e accesso alla plancia.

import { LOCALE, lang, setLang, t, T } from './i18n.js';
import * as store from './store.js';
import { initKioskExit } from './kiosk.js';
import { initSafety } from './safety.js';
import { initTheme, onTheme } from './theme.js';
import { createBoat3D, LIGHTS, MODES } from './boat3d.js';
import { startElectricalMock } from './electrical-source.js';

const $ = (s) => document.querySelector(s);
const params = new URLSearchParams(location.search);

// ---------- Saluto e orologio ----------
function tick() {
  const now = new Date();
  $('#sb-clock').textContent = now.toLocaleTimeString(LOCALE, { hour: '2-digit', minute: '2-digit' });
  const h = now.getHours();
  $('#g-hello').textContent = h < 5 ? 'Buona notte' : h < 13 ? 'Buongiorno' : h < 18 ? 'Buon pomeriggio' : 'Buonasera';
  const d = now.toLocaleDateString(LOCALE, { weekday: 'long', day: 'numeric', month: 'long' });
  $('#g-date').textContent = d.charAt(0).toUpperCase() + d.slice(1);
}
tick(); setInterval(tick, 10000);

// ---------- Barca 3D ----------
const SIDE = (b) => (b > 0 ? 'dritta' : 'sinistra');
function describe(bearing) {
  const a = Math.abs(bearing);
  if (a < 10) return 'di prua';
  if (a > 170) return 'di poppa';
  const zone = a < 35 ? 'prua' : a < 65 ? 'mascone' : a < 115 ? 'traverso' : a < 150 ? 'giardinetto' : 'poppa';
  return `${zone} di ${SIDE(bearing)}`;
}

const viewChip = $('#view-chip');
const boat = createBoat3D($('#boat3d'), {
  onView(bearing, visible) {
    const b = Math.round(((bearing % 360) + 360) % 360);
    viewChip.innerHTML = `Vista da <b>${String(b).padStart(3, '0')}°</b> ${describe(bearing)}`;
    document.querySelectorAll('.light-row').forEach((row) => row.classList.toggle('hidden', !visible.includes(row.dataset.id)));
    renderStates();
  },
});

initTheme();
initKioskExit();
initSafety();
onTheme((t) => boat.setTheme(t));
boat.setTheme(document.documentElement.dataset.theme);

// ---------- Pannello luci ----------
$('#lp-list').innerHTML = LIGHTS.map((l) => `
  <div class="light-row" data-id="${l.id}" style="--lamp:${l.css}">
    <span class="lamp"></span>
    <span><div class="l-name">${l.name}</div><div class="l-sub">${l.where} · ${l.arc}</div></span>
    <span class="l-state">Spenta</span>
  </div>`).join('');

// Lo stato delle luci arriva dal quadro elettrico (simulato; in seguito dal core).
const panel = startElectricalMock(store.apply);
// Combinazioni rapide: agiscono sui circuiti del quadro, come gli interruttori.
const MODE_CIRCUITS = {
  sail: { nav: true, steaming: false, anchor: false },
  motor: { nav: true, steaming: true, anchor: false },
  anchor: { nav: false, steaming: false, anchor: true },
  off: { nav: false, steaming: false, anchor: false },
};

const state = () => Object.fromEntries(LIGHTS.map((l) => [l.id, store.get(`lights.nav.${l.id}`) === true]));

function renderStates() {
  const s = state();
  let n = 0;
  document.querySelectorAll('.light-row').forEach((row) => {
    const on = s[row.dataset.id];
    if (on) n++;
    row.classList.toggle('on', on);
    row.querySelector('.l-state').innerHTML = !on ? 'Spenta' : row.classList.contains('hidden') ? 'Accesa<br>fuori settore' : 'Accesa<br>visibile';
  });
  $('#lp-count').textContent = n === 1 ? '1 accesa' : `${n} accese`;
  // Modalità corrispondente, se lo stato coincide con una combinazione prevista.
  const active = Object.entries(MODES).find(([, ids]) => LIGHTS.every((l) => s[l.id] === ids.includes(l.id)))?.[0];
  document.querySelectorAll('#mode-seg button').forEach((b) => b.classList.toggle('on', b.dataset.mode === active));
}

store.onUpdate(() => {
  const s = state();
  boat.setLights(s);
  boat.setSailsUp(!s.steaming && !s.anchor);
  renderStates();
});
boat.setLights(state());
boat.setSailsUp(!state().steaming && !state().anchor);
renderStates();

document.querySelectorAll('#mode-seg button').forEach((b) => b.addEventListener('click', () => panel.setRoles(MODE_CIRCUITS[b.dataset.mode])));
if (MODE_CIRCUITS[params.get('mode')]) panel.setRoles(MODE_CIRCUITS[params.get("mode")]);

// ---------- Viste rapide ----------
document.querySelectorAll('.view-btns button[data-view]').forEach((b) => b.addEventListener('click', () => boat.viewFrom(+b.dataset.view)));
$('#sectors-btn').addEventListener('click', (e) => {
  const on = !e.currentTarget.classList.contains('on');
  e.currentTarget.classList.toggle('on', on);
  boat.setSectors(on);
});
if (params.get('view') !== null) boat.viewFrom(+params.get('view'));

// Il suggerimento sparisce al primo tocco.
$('#boat3d').addEventListener('pointerdown', () => $('#hint').classList.add('gone'), { once: true });
setTimeout(() => $('#hint').classList.add('gone'), 9000);
