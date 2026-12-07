// Uscite vere delle schede collegate al core (8DI8DO M1…M8, modbus16relays A1…A16), per le
// pagine che comandano i circuiti senza essere il pannello (Home: combinazioni delle luci).
// Legge lo stato ogni secondo da /api/v1/io e la composizione del Setup ogni 10 secondi;
// comanda con POST /api/v1/io/out (solo le uscite messe nel pannello di guida).

import { cacheSetup, cachedSetup, boardOfOutput, DEFAULT_ARCH, loadCircuits } from './circuits.js';
import { isDemo } from './demo.js';

const LIVE = location.protocol.startsWith('http') && new URLSearchParams(location.search).get('mock') !== '1';

/** onValues(valori): stato delle uscite vere, nel formato del bus (elec.circuit.<id>.on …). */
export function createRealIo(onValues, onSetup) {
  let sources = new Set(['master']);
  const on = new Map();
  const sourceOf = (id) => boardOfOutput(id, cachedSetup()?.arch || DEFAULT_ARCH)?.source ?? null;
  let linked = new Set();
  // In dimostrazione una scheda scollegata non conta: i circuiti tornano quelli simulati.
  const isReal = (id) => LIVE && sources.has(sourceOf(id)) && (!isDemo() || linked.has(sourceOf(id)));

  async function poll() {
    if (!LIVE || !loadCircuits().some((c) => sourceOf(c.id))) return;
    let boards = null;
    try { boards = await (await fetch('/api/v1/io', { cache: 'no-store', signal: AbortSignal.timeout(2500) })).json(); } catch { /* sotto */ }
    if (boards && typeof boards === 'object') {
      sources = new Set(Object.keys(boards));
      linked = new Set(Object.keys(boards).filter((k) => boards[k]?.connected));
    }
    const v = {};
    for (const id of loadCircuits().map((c) => c.id).filter(isReal)) {
      const b = boards?.[sourceOf(id)];
      const ok = !!b?.connected;
      const o = ok && b.do?.[+id.slice(1) - 1] === '1';
      on.set(id, o);
      v[`elec.circuit.${id}.on`] = o;
      v[`elec.circuit.${id}.powered`] = o;
      v[`elec.circuit.${id}.offline`] = !ok;
    }
    onValues(v);
  }

  let lastCfg = '';
  async function syncSetup() {
    if (!LIVE) return;
    try {
      const r = await fetch('/api/v1/setup', { cache: 'no-store', signal: AbortSignal.timeout(4000) });
      if (!r.ok) return;
      const cfg = await r.json();
      const key = JSON.stringify([cfg.arch, cfg.panel]);
      if (key === lastCfg) return;
      lastCfg = key;
      cacheSetup(cfg);
      onSetup?.();
    } catch { /* resta la copia nel browser */ }
  }

  async function set(id, o) {
    try {
      await fetch('/api/v1/io/out', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ id, on: o }), signal: AbortSignal.timeout(4000) });
    } catch { /* lo stato vero arriva col prossimo giro */ }
    poll(); setTimeout(poll, 300);
  }

  if (LIVE) { syncSetup(); setInterval(syncSetup, 10000); poll(); setInterval(poll, 1000); }
  return { isReal, realOn: (id) => on.get(id) === true, set, poll };
}
