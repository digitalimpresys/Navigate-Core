// Stato delle luci di navigazione (percorsi lights.nav.<id>, booleani).
// Fase 0: simulato e salvato nel browser. In seguito arriverà dal pannello di
// controllo tramite il core, nello stesso formato snapshot/delta.

const KEY = 'nc.lights';
const IDS = ['starboard', 'port', 'stern', 'steaming', 'anchor'];

export function startLightsMock(onMessage) {
  let state = { starboard: true, port: true, stern: true, steaming: false, anchor: false };
  try { state = { ...state, ...JSON.parse(localStorage.getItem(KEY) || '{}') }; } catch { /* storage non disponibile */ }

  const emit = (type, ids) => onMessage({
    type, ts: Date.now(),
    values: Object.fromEntries(ids.map((id) => [`lights.nav.${id}`, !!state[id]])),
  });
  emit('snapshot', IDS);

  // Ripete lo stato periodicamente, come farà il core, così i valori non scadono.
  setInterval(() => emit('delta', IDS), 2000);

  return {
    set(changes) {
      Object.assign(state, changes);
      try { localStorage.setItem(KEY, JSON.stringify(state)); } catch { /* ignorato */ }
      emit('delta', Object.keys(changes));
    },
  };
}
