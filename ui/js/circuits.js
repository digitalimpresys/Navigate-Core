// Circuiti del pannello elettrico.
// Le uscite vengono dalle schede scelte nel Setup (Architettura):
//   scheda master 8DI8DO (sempre presente): uscite M1…M8, ingressi I1…I8
//   estensione modbus16relays, Waveshare Modbus POE ETH Relay 16CH (facoltativa): relè A1…A16
//   estensione KinCony KC868-A16 (facoltativa, non ancora collegata al core): uscite A1…A16, ingressi X1…X16
// "source" è il nome della sorgente nel core.toml: le schede che ce l'hanno sono comandate davvero.
// Il pannello di guida ha 16 posti (lato sinistro 1-8, lato destro 9-16): l'amministratore
// decide nel Setup quale uscita va in quale posto, con nome, simbolo, ruolo e assorbimento.
// La composizione sta nel core (/api/v1/setup); qui c'è una copia nel browser per partire
// subito e i valori predefiniti (A1…A16 come il quadro di bordo originale).

import { t, T } from './i18n.js';

export const SLOTS = 16;
export const SIDES = [
  { id: 'L', name: 'Lato sinistro', from: 0, to: 8 },
  { id: 'R', name: 'Lato destro', from: 8, to: 16 },
];
export const BOARDS = {
  master: { id: '8di8do', name: '8DI8DO', hw: 'Waveshare ESP32-S3-POE-ETH-8DI-8DO', out: 'M', outs: 8, in: 'I', ins: 8, source: 'master' },
  modbus16relays: { id: 'modbus16relays', name: 'modbus16relays', hw: 'Waveshare Modbus POE ETH Relay 16CH', out: 'A', outs: 16, in: 'X', ins: 0, source: 'servizi' },
  'kc868-a16': { id: 'kc868-a16', name: 'KC868-A16', hw: 'KinCony KC868-A16', out: 'A', outs: 16, in: 'X', ins: 16 },
};
export const DEFAULT_ARCH = { master: '8di8do', extension: 'modbus16relays' };
/** Estensione scelta (null se nessuna o sconosciuta). */
export const extBoard = (arch = DEFAULT_ARCH) => (arch?.extension && arch.extension !== 'master' ? BOARDS[arch.extension] ?? null : null);
/** Schede dell'architettura, prima la master. */
export const boardsOf = (arch = DEFAULT_ARCH) => [BOARDS.master, ...(extBoard(arch) ? [extBoard(arch)] : [])];
/** Scheda di un'uscita ("M3", "A12") con l'architettura scelta. */
export const boardOfOutput = (id, arch = DEFAULT_ARCH) => boardsOf(arch).find((b) => id?.[0] === b.out) ?? null;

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
const BLANK = { name: '', sub: '', icon: 'power', amps: 0.5, role: '', cycle: false };

/** Uscite disponibili con l'architettura scelta, in ordine (prima la master). */
export function outputs(arch = DEFAULT_ARCH) {
  const list = [];
  const add = (b) => { for (let i = 1; i <= b.outs; i++) list.push({ id: `${b.out}${i}`, board: b.id, boardName: b.name, channel: i }); };
  boardsOf(arch).forEach(add);
  return list;
}
/** Ingressi disponibili con l'architettura scelta. */
export function inputs(arch = DEFAULT_ARCH) {
  const list = [];
  const add = (b) => { for (let i = 1; i <= b.ins; i++) list.push({ id: `${b.in}${i}`, board: b.id, boardName: b.name, channel: i }); };
  boardsOf(arch).forEach(add);
  return list;
}

export const defaultMeta = (id) => ({ ...BLANK, ...KNOWN[id] });
export const defaultPanel = () => ({ slots: Array.from({ length: SLOTS }, (_, i) => `A${i + 1}`), channels: {} });

// Prima del Setup i nomi si cambiavano in panel-setup.html e restavano nel browser
// (nc.circuits, con i vecchi canali B1…B8 del lato destro): si tengono come punto di partenza.
function legacyNames() {
  try {
    const o = JSON.parse(localStorage.getItem('nc.circuits') || '{}');
    return migrateIds(o) || {};
  } catch { return {}; }
}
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

const CACHE = 'nc.setup.cache';
/** Ultima configurazione del Setup letta dal core (o null). */
export function cachedSetup() {
  try { return JSON.parse(localStorage.getItem(CACHE) || 'null'); } catch { return null; }
}
export function cacheSetup(cfg) {
  try { localStorage.setItem(CACHE, JSON.stringify({ arch: cfg.arch ?? null, panel: cfg.panel ?? null, boat: cfg.boat ?? null, inputs: cfg.inputs ?? null })); } catch { /* ignorato */ }
}

/** Nome, descrizione, simbolo… di un'uscita: predefiniti + vecchi nomi del browser + Setup. */
export function channelMeta(id, panel) {
  return { ...defaultMeta(id), ...(panel ? {} : legacyNames()[id]), ...(panel?.channels?.[id] || {}) };
}

/** I circuiti del pannello di guida, nell'ordine dei posti (solo i posti occupati). */
export function loadCircuits(cfg = cachedSetup()) {
  const arch = cfg?.arch || DEFAULT_ARCH;
  const panel = cfg?.panel || null;
  const valid = new Set(outputs(arch).map((o) => o.id));
  const slots = (panel?.slots || defaultPanel().slots).slice(0, SLOTS);
  const out = [];
  slots.forEach((id, pos) => {
    if (!id || !valid.has(id)) return;
    const m = /^([A-Z])(\d+)$/.exec(id);
    out.push({ id, pos, side: pos < 8 ? 'L' : 'R', channel: +m[2], ...channelMeta(id, panel) });
  });
  return out;
}

// Nome da mostrare: quello predefinito si traduce, quello scritto dall'utente resta com'è.
const isDefault = (c, k) => defaultMeta(c.id)[k] === c[k];
export const displayName = (c) => (!c.name ? T`Uscita ${c.id}` : isDefault(c, 'name') ? t(c.name) : c.name);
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
