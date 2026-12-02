// Circuiti del quadro elettrico: 16 canali, serviti da una scheda relè KinCony KC868-A16.
//   lato sinistro = canali A1…A8, lato destro = canali A9…A16
// I primi sei canali di ogni lato riprendono il quadro di bordo originale.
// Le uscite della scheda master (Waveshare 8DI8DO) per ora non compaiono nel pannello.
// Nomi, descrizioni, simboli e ruoli si cambiano dalla pagina Setup (panel-setup.html);
// la configurazione è salvata nel browser e in fase 1 passerà al core.

import { t, T } from './i18n.js';

export const BOARD = { id: 'A', hw: 'KC868-A16' };
export const SIDES = [
  { id: 'L', name: 'Lato sinistro', from: 1, to: 8 },
  { id: 'R', name: 'Lato destro', from: 9, to: 16 },
];

// Ruoli speciali: collegano un circuito alle luci di navigazione della barca 3D.
export const ROLES = {
  '': { name: 'Nessuno', lights: [] },
  nav: { name: 'Fanali laterali + coronamento', lights: ['starboard', 'port', 'stern'] },
  steaming: { name: 'Fanale di via (motore)', lights: ['steaming'] },
  anchor: { name: 'Luce di fonda', lights: ['anchor'] },
};

const KNOWN = {
  A1: { name: 'Luci di navigazione', sub: 'Fanali laterali e coronamento', icon: 'nav', amps: 1.8, role: 'nav' },
  A2: { name: 'Luce di fonda', sub: 'Testa d’albero, 360°', icon: 'anchor', amps: 0.6, role: 'anchor' },
  A3: { name: 'Fanale di via', sub: 'Motore, mezza altezza d’albero', icon: 'steaming', amps: 0.9, role: 'steaming' },
  A4: { name: 'Strumenti', sub: 'Bussola, log, ecoscandaglio', icon: 'instruments', amps: 1.2 },
  A5: { name: 'Luci interne prua', sub: 'Cabina di prua e bagno', icon: 'bulb', amps: 1.4 },
  A6: { name: 'Luci interne poppa', sub: 'Dinette e cabine di poppa', icon: 'bulb', amps: 1.6 },
  A9: { name: 'Luci carteggio', sub: 'Tavolo da carteggio', icon: 'bulbRed', amps: 0.4 },
  A10: { name: 'VHF', sub: 'Radio di bordo', icon: 'vhf', amps: 0.7 },
  A11: { name: 'Luci di coperta', sub: 'Proiettori sulle crocette', icon: 'deck', amps: 3.2 },
  A12: { name: 'Frigorifero', sub: 'Compressore 12 V', icon: 'fridge', amps: 4.5, cycle: true },
  A13: { name: 'Pompa acqua', sub: 'Autoclave acqua dolce', icon: 'pump', amps: 5.0, cycle: true },
  A14: { name: 'Presa 12 V', sub: 'Accendisigari', icon: 'socket', amps: 0.8 },
};

export const DEFAULT_CIRCUITS = Array.from({ length: 16 }, (_, i) => {
  const id = `${BOARD.id}${i + 1}`;
  return {
    id, board: BOARD.id, channel: i + 1, side: i < 8 ? 'L' : 'R',
    name: '', sub: '', icon: 'power', amps: 0.5, role: '', cycle: false,
    ...KNOWN[id],
  };
});

// Prima c'erano due schede (A1…A16 a sinistra, B1…B16 a destra): i canali B1…B8 salvati
// nel browser diventano A9…A16, gli altri della vecchia scheda A oltre l'ottavo si perdono.
export function migrateIds(obj) {
  if (!obj || !Object.keys(obj).some((k) => /^B\d+$/.test(k))) return obj;
  const out = {};
  for (const [k, v] of Object.entries(obj)) {
    const a = /^A(\d+)$/.exec(k), b = /^B(\d+)$/.exec(k);
    if (a && +a[1] <= 8) out[k] = v;
    else if (b && +b[1] <= 8) out[`A${+b[1] + 8}`] = v;
  }
  return out;
}

const KEY = 'nc.circuits';

// Configurazione corrente: valori predefiniti + modifiche fatte dal Setup.
export function loadCircuits() {
  let saved = {};
  try { saved = migrateIds(JSON.parse(localStorage.getItem(KEY) || '{}')) || {}; } catch { /* storage non disponibile */ }
  return DEFAULT_CIRCUITS.map((c) => ({ ...c, ...(saved[c.id] || {}) }));
}

export function saveCircuits(list) {
  // Si salvano solo le differenze rispetto ai valori predefiniti.
  const diff = {};
  for (const c of list) {
    const d = DEFAULT_CIRCUITS.find((x) => x.id === c.id);
    const changes = {};
    for (const k of ['name', 'sub', 'icon', 'amps', 'role']) if (c[k] !== d[k]) changes[k] = c[k];
    if (Object.keys(changes).length) diff[c.id] = changes;
  }
  try { localStorage.setItem(KEY, JSON.stringify(diff)); } catch { /* ignorato */ }
}

export function resetCircuits() {
  try { localStorage.removeItem(KEY); } catch { /* ignorato */ }
}

// Nome da mostrare: quello predefinito si traduce, quello scritto dall'utente resta com'è.
const isDefault = (c, k) => DEFAULT_CIRCUITS.find((x) => x.id === c.id)?.[k] === c[k];
export const displayName = (c) => (!c.name ? T`Canale ${c.id}` : isDefault(c, 'name') ? t(c.name) : c.name);
export const displaySub = (c) => (!c.sub ? '' : isDefault(c, 'sub') ? t(c.sub) : c.sub);

// Simboli originali, nello stile delle icone dell'interfaccia (24x24, tratto).
export const ICONS = {
  power: '<path d="M12 3v8"/><path d="M6.3 7.5a7.5 7.5 0 1 0 11.4 0"/>',
  nav: '<path d="M3 12c2-4 7-5 12-5l6 5-6 5c-5 0-10-1-12-5z"/><circle cx="4" cy="12" r="1.6" class="fill"/><circle cx="17" cy="8.3" r="1.6" class="fill"/><circle cx="17" cy="15.7" r="1.6" class="fill"/>',
  anchor: '<path d="M3 12c2-4 7-5 12-5l6 5-6 5c-5 0-10-1-12-5z"/><circle cx="11" cy="12" r="1.8" class="fill"/><path d="M11 7.5v-2M11 18.5v-2M6.5 12h-2M17.5 12h-2M8 9l-1-1M14 9l1-1M8 15l-1 1M14 15l1 1"/>',
  steaming: '<path d="M3 12c2-4 7-5 12-5l6 5-6 5c-5 0-10-1-12-5z"/><circle cx="11" cy="12" r="1.8" class="fill"/><path d="M13.5 12h3M13 9.5l2-1.5M13 14.5l2 1.5"/>',
  instruments: '<circle cx="12" cy="13" r="8"/><path d="M12 13l4-4M7 13h1M16 13h1M12 8v1"/>',
  bulb: '<path d="M9 18h6M10 21h4M12 3a6 6 0 0 0-3.5 10.9c.6.5 1 1.2 1 2V16h5v-.1c0-.8.4-1.5 1-2A6 6 0 0 0 12 3z"/>',
  bulbRed: '<path d="M9 18h6M10 21h4M12 3a6 6 0 0 0-3.5 10.9c.6.5 1 1.2 1 2V16h5v-.1c0-.8.4-1.5 1-2A6 6 0 0 0 12 3z"/><path d="M12 7v4" class="red"/>',
  vhf: '<rect x="3" y="8" width="18" height="12" rx="2"/><path d="M6 8V5h12v3"/><circle cx="7.5" cy="14" r="2"/><path d="M12 12h6M12 16h6"/>',
  deck: '<path d="M12 2v14M6 7h12"/><circle cx="6" cy="7" r="1.6" class="fill"/><circle cx="18" cy="7" r="1.6" class="fill"/><path d="M5 9l-2 3M19 9l2 3M4 18h16l-2 3H6z"/>',
  fridge: '<path d="M12 2v20M3.3 7l17.4 10M3.3 17L20.7 7"/><path d="M9.5 3.5L12 6l2.5-2.5M9.5 20.5L12 18l2.5 2.5"/>',
  pump: '<path d="M4 4v8M4 8h12a3 3 0 0 1 3 3v1"/><path d="M19 15c-1 1.5-1.5 2.4-1.5 3a1.5 1.5 0 0 0 3 0c0-.6-.5-1.5-1.5-3z" class="fill"/>',
  socket: '<path d="M8 3v4M16 3v4M6 7h12v4a6 6 0 0 1-12 0z"/><path d="M12 17v4"/>',
  fan: '<circle cx="12" cy="12" r="2"/><path d="M12 10c0-4 1-7 4-7 2 0 2 3 0 5M14 12c4 0 7 1 7 4 0 2-3 2-5 0M12 14c0 4-1 7-4 7-2 0-2-3 0-5M10 12c-4 0-7-1-7-4 0-2 3-2 5 0"/>',
  bilge: '<path d="M3 17c2 0 2-1.5 4.5-1.5S10 17 12 17s2.5-1.5 4.5-1.5S19 17 21 17"/><path d="M12 3v9M8.5 8.5L12 12l3.5-3.5"/>',
  horn: '<path d="M3 10v4h4l8 5V5L7 10z"/><path d="M18 9a4 4 0 0 1 0 6"/>',
  wiper: '<path d="M4 18a12 12 0 0 1 16 0"/><path d="M12 18L7 8"/>',
  usb: '<rect x="7" y="9" width="10" height="12" rx="2"/><path d="M10 9V4h4v5M10 13h4"/>',
  autopilot: '<circle cx="12" cy="12" r="8"/><circle cx="12" cy="12" r="2"/><path d="M12 4v6M12 14v6M4 12h6M14 12h6"/>',
  tv: '<rect x="3" y="5" width="18" height="12" rx="2"/><path d="M8 21h8"/>',
  water: '<path d="M12 3c-3 4.5-5 7.2-5 10a5 5 0 0 0 10 0c0-2.8-2-5.5-5-10z"/>',
};

export const ICON_NAMES = {
  power: 'Generico', nav: 'Luci di navigazione', anchor: 'Luce di fonda', steaming: 'Fanale di via',
  instruments: 'Strumenti', bulb: 'Luce', bulbRed: 'Luce rossa', vhf: 'Radio', deck: 'Luci di coperta',
  fridge: 'Frigorifero', pump: 'Pompa acqua', socket: 'Presa 12 V', fan: 'Ventilatore', bilge: 'Pompa di sentina',
  horn: 'Tromba', wiper: 'Tergicristallo', usb: 'USB', autopilot: 'Pilota automatico', tv: 'Schermo', water: 'Acqua',
};
