// Rete esterna (Meshtastic o MeshCore) letta da Navigate Core Chimera: solo ricezione.
// Nodi e messaggi stanno a parte dalle barche LoRa e AIS e non danno allarmi.
import { t } from './i18n.js';

const NAMES = { meshtastic: 'Meshtastic', meshcore: 'MeshCore' };
const DAY = 86400;
let state = { network: 'none' };
let base = () => null, started = false;
const listeners = new Set();

export const extState = () => state;
export const extName = () => NAMES[state.network] || '';
export const onExternal = (fn) => listeners.add(fn);
/** Nodi da mettere sulla carta: con posizione, sentiti nelle ultime 24 ore, esclusa la nostra scheda. */
export function extMarks(now = Date.now() / 1000) {
  return (state.ok ? state.nodes : []).filter((n) => !n.mio && Number.isFinite(n.lat) && Number.isFinite(n.lon)
    && n.sentito && now - n.sentito < DAY);
}
export function extAge(ts) {
  if (!ts) return t('ora sconosciuta');
  const s = Math.max(0, Date.now() / 1000 - ts);
  return s < 60 ? t('ora') : s < 3600 ? t(`${Math.floor(s / 60)} min fa`) : t(`${Math.floor(s / 3600)} h fa`);
}

async function load() {
  const b = base();
  if (b !== null) {
    try {
      const r = await fetch(`${b}/api/v1/external`, { cache: 'no-store', signal: AbortSignal.timeout(6000) });
      const j = r.ok ? await r.json() : { network: 'none' };
      state = { ...j, nodes: Array.isArray(j.nodes) ? j.nodes : [], messages: Array.isArray(j.messages) ? j.messages : [] };
    } catch {
      if (state.network !== 'none') state = { ...state, ok: false, error: t('il core non risponde') };
    }
    listeners.forEach((fn) => fn(state));
  }
  setTimeout(load, state.network === 'none' ? 20000 : 5000);
}

export function initExternal(coreBase) {
  if (started) return;
  started = true; base = coreBase; load();
}
