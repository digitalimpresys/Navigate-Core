// Stato locale dei dati di bordo, alimentato da messaggi "snapshot"/"delta"
// identici a quelli del WebSocket del core (docs/ARCHITECTURE.md §3.4).

const values = new Map();
const stamps = new Map();
const listeners = new Set();

// Dopo questo tempo un dato è considerato scaduto e la UI mostra "—".
export const STALE_MS = 5000;

export function apply(msg) {
  if (msg.type !== 'snapshot' && msg.type !== 'delta') return;
  // Ora di ricezione locale, non quella del core: l'orologio del Raspberry
  // (senza rete né GPS) può essere diverso da quello del tablet.
  const ts = Date.now();
  for (const [path, value] of Object.entries(msg.values)) {
    values.set(path, value);
    stamps.set(path, ts);
  }
  for (const fn of listeners) fn(msg);
}

export function get(path) {
  const ts = stamps.get(path);
  if (ts === undefined || Date.now() - ts > STALE_MS) return undefined;
  return values.get(path);
}

export function onUpdate(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}
