// Quadro elettrico simulato. Pubblica lo stato dei circuiti e, di conseguenza,
// quello delle luci di navigazione, nello stesso formato snapshot/delta del core:
//   elec.selector                 'off' | '1' | '2' | 'both'
//   elec.circuit.<id>.on          interruttore acceso/spento
//   elec.circuit.<id>.powered     alimentato (acceso e selettore non su off)
//   elec.circuit.<id>.current     corrente assorbita [A]
//   elec.battery.house.voltage    [V]   elec.battery.house.current [A]
//   lights.nav.<id>               luce effettivamente accesa
// Lo stato è salvato nel browser, così Home, Plancia e Pannello vedono lo stesso quadro.
// In fase 1 i comandi diventeranno messaggi { type: "command", path, value } verso il core.

import { CIRCUITS } from './circuits.js';

const KEY = 'nc.panel';
const LIGHT_IDS = ['starboard', 'port', 'stern', 'steaming', 'anchor'];
const DEFAULT = {
  selector: 'both',
  on: { nav: true, instruments: true, vhf: true, fridge: true, cabinAft: true },
};

function load() {
  try {
    const s = JSON.parse(localStorage.getItem(KEY) || 'null');
    if (s && s.on) return s;
  } catch { /* storage non disponibile */ }
  return structuredClone(DEFAULT);
}

export function startElectricalMock(onMessage) {
  let state = load();
  let t = 0;

  function values() {
    const live = state.selector !== 'off';
    const v = {};
    let total = 0;
    for (const c of CIRCUITS) {
      const on = !!state.on[c.id];
      const powered = on && live;
      let amps = 0;
      if (powered) {
        amps = c.amps * (1 + 0.04 * Math.sin(t * 1.7 + c.amps));
        if (c.cycle) amps *= (Math.sin(t / 9 + c.amps) > -0.2 ? 1 : 0.05); // compressore/pompa a cicli
      }
      total += amps;
      v[`elec.circuit.${c.id}.on`] = on;
      v[`elec.circuit.${c.id}.powered`] = powered;
      v[`elec.circuit.${c.id}.current`] = +amps.toFixed(2);
    }
    const lit = new Set(CIRCUITS.filter((c) => c.lights && state.on[c.id] && live).flatMap((c) => c.lights));
    for (const id of LIGHT_IDS) v[`lights.nav.${id}`] = lit.has(id);
    v['elec.selector'] = state.selector;
    v['elec.battery.house.current'] = live ? -+total.toFixed(2) : 0;
    v['elec.battery.house.voltage'] = live ? +(12.75 - total * 0.018 + 0.02 * Math.sin(t / 3)).toFixed(2) : 12.8;
    v['elec.load.current'] = +total.toFixed(2);
    return v;
  }

  onMessage({ type: 'snapshot', ts: Date.now(), values: values() });
  setInterval(() => { t += 1; onMessage({ type: 'delta', ts: Date.now(), values: values() }); }, 1000);

  // Allinea più finestre aperte (es. Home e Pannello su due schede).
  window.addEventListener('storage', (e) => {
    if (e.key !== KEY) return;
    state = load();
    onMessage({ type: 'delta', ts: Date.now(), values: values() });
  });

  const save = () => {
    try { localStorage.setItem(KEY, JSON.stringify(state)); } catch { /* ignorato */ }
    onMessage({ type: 'delta', ts: Date.now(), values: values() });
  };

  return {
    // Comandi: gli stessi che in seguito verranno inviati al core.
    setCircuit(id, on) { state.on[id] = !!on; save(); },
    setCircuits(map) { Object.assign(state.on, map); save(); },
    setSelector(sel) { state.selector = sel; save(); },
  };
}
