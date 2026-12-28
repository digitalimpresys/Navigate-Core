// Quadro elettrico simulato. Pubblica lo stato dei circuiti e, di conseguenza,
// quello delle luci di navigazione, nello stesso formato snapshot/delta del core:
//   elec.selector                 'engine' | 'off' | 'house'
//   elec.circuit.<id>.on          interruttore acceso/spento (id = M1…M8 della 8DI8DO, A1…A16 della KC868-A16)
//   elec.circuit.<id>.powered     alimentato (acceso e selettore non su OFF)
//   elec.circuit.<id>.current     corrente assorbita [A]
//   elec.battery.engine.voltage   elec.battery.house.voltage [V]
//   elec.load.current             corrente totale dei circuiti [A]
//   lights.nav.<id>               luce effettivamente accesa
// Lo stato è salvato nel browser, così Home, Plancia e Pannello vedono lo stesso quadro.
// In fase 1 i comandi diventeranno messaggi { type: "command", path, value } verso il core,
// che li tradurrà in uscite delle schede KC868-A16.

import { loadCircuits, migrateIds, ROLES } from './circuits.js';
import { isDemo, onDemo } from './demo.js';

const KEY = 'nc.panel.v2';
const LIGHT_IDS = ['starboard', 'port', 'stern', 'steaming', 'anchor'];
const DEFAULT = { selector: 'house', on: { A1: true, A4: true, A6: true, A10: true, A12: true } };

function load() {
  try {
    const s = JSON.parse(localStorage.getItem(KEY) || 'null');
    if (s && s.on && ['engine', 'off', 'house'].includes(s.selector)) return { ...s, on: migrateIds(s.on) };
  } catch { /* storage non disponibile */ }
  return structuredClone(DEFAULT);
}

/** Luci accese secondo il quadro salvato nel browser, senza avviare la simulazione (Plancia). */
export function savedLights() {
  if (!isDemo()) return new Set();
  const state = load(), circuits = loadCircuits();
  if (state.selector === 'off') return new Set();
  return new Set(circuits.filter((c) => c.role && state.on[c.id]).flatMap((c) => ROLES[c.role]?.lights ?? []));
}

// `isReal(id)`: uscite comandate davvero da una scheda (lo stato arriva dal core, non da qui).
// `realOn(id)`: se l'uscita vera è accesa; `setReal(id, on)`: la comanda. Con questi le luci di
// navigazione seguono le uscite vere anche fuori dalla dimostrazione, e le combinazioni della Home
// (setRoles) comandano i fanali veri.
export function startElectricalMock(onMessage, isReal = () => false, { realOn = () => false, setReal = null } = {}) {
  let state = load();
  let circuits = loadCircuits();
  let t = 0;

  function values() {
    const v = {};
    // Fuori dalla dimostrazione niente di inventato: le uscite senza scheda risultano
    // scollegate e tensioni, correnti e selettore arrivano solo dal core.
    if (!isDemo()) {
      for (const c of circuits) {
        if (isReal(c.id)) continue;
        v[`elec.circuit.${c.id}.on`] = false;
        v[`elec.circuit.${c.id}.powered`] = false;
        v[`elec.circuit.${c.id}.offline`] = true;
      }
      const lit = new Set(circuits.filter((c) => c.role && isReal(c.id) && realOn(c.id)).flatMap((c) => ROLES[c.role]?.lights ?? []));
      for (const id of LIGHT_IDS) v[`lights.nav.${id}`] = lit.has(id);
      return v;
    }
    const live = state.selector !== 'off';
    let total = 0;
    for (const c of circuits) {
      if (isReal(c.id)) continue;
      const on = !!state.on[c.id];
      const powered = on && live;
      let amps = 0;
      if (powered) {
        amps = c.amps * (1 + 0.04 * Math.sin(t * 1.7 + c.channel));
        if (c.cycle) amps *= (Math.sin(t / 9 + c.channel) > -0.2 ? 1 : 0.05); // compressore/pompa a cicli
      }
      total += amps;
      v[`elec.circuit.${c.id}.on`] = on;
      v[`elec.circuit.${c.id}.powered`] = powered;
      v[`elec.circuit.${c.id}.offline`] = false;   // toglie lo "scollegata" di prima della conferma del core
      v[`elec.circuit.${c.id}.current`] = +amps.toFixed(2);
    }
    const lit = new Set(circuits.filter((c) => c.role && (isReal(c.id) ? realOn(c.id) : state.on[c.id] && live)).flatMap((c) => ROLES[c.role]?.lights ?? []));
    for (const id of LIGHT_IDS) v[`lights.nav.${id}`] = lit.has(id);
    const sag = total * 0.018;
    v['elec.selector'] = state.selector;
    v['elec.battery.house.voltage'] = +(12.78 - (state.selector === 'house' ? sag : 0) + 0.02 * Math.sin(t / 3)).toFixed(2);
    v['elec.battery.engine.voltage'] = +(12.62 - (state.selector === 'engine' ? sag : 0) + 0.02 * Math.sin(t / 4)).toFixed(2);
    v['elec.battery.house.current'] = state.selector === 'house' ? -+total.toFixed(2) : 0;
    v['elec.load.current'] = +total.toFixed(2);
    return v;
  }

  onMessage({ type: 'snapshot', ts: Date.now(), values: values() });
  setInterval(() => { t += 1; onMessage({ type: 'delta', ts: Date.now(), values: values() }); }, 1000);

  // La dimostrazione è confermata dal core dopo l'apertura: il quadro simulato compare subito.
  if (!isDemo()) onDemo(() => onMessage({ type: 'delta', ts: Date.now(), values: values() }));

  // Allinea più finestre aperte (es. Home e Pannello su due schede).
  window.addEventListener('storage', (e) => {
    if (e.key === KEY) state = load();
    else if (e.key === 'nc.circuits' || e.key === 'nc.setup.cache') circuits = loadCircuits();
    else return;
    onMessage({ type: 'delta', ts: Date.now(), values: values() });
  });

  const save = () => {
    try { localStorage.setItem(KEY, JSON.stringify(state)); } catch { /* ignorato */ }
    onMessage({ type: 'delta', ts: Date.now(), values: values() });
  };

  return {
    circuits: () => circuits,
    // Composizione del pannello cambiata nel Setup.
    reload() { circuits = loadCircuits(); onMessage({ type: 'delta', ts: Date.now(), values: values() }); },
    // Comandi: gli stessi che in seguito verranno inviati al core.
    setCircuit(id, on) { if (!isDemo()) return; state.on[id] = !!on; save(); },
    setSelector(sel) { if (!isDemo()) return; state.selector = sel; save(); },
    // Accende/spegne i circuiti che hanno un certo ruolo (es. { nav: true, anchor: false }).
    setRoles(map) {
      for (const c of circuits) {
        if (!(c.role in map)) continue;
        if (isReal(c.id)) { if (setReal && realOn(c.id) !== !!map[c.role]) setReal(c.id, !!map[c.role]); }
        else if (isDemo()) state.on[c.id] = !!map[c.role];
      }
      if (isDemo()) save();
    },
  };
}
