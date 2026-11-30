// Circuiti del quadro elettrico, nella stessa disposizione del quadro di bordo
// (Gib'Sea / Amiot: due colonne da sei, interruttore + spia per ogni circuito).
// Nomi, simboli e assorbimenti si modificano qui. Le correnti sono valori tipici
// usati dalla simulazione; in seguito arriveranno dai sensori.

export const CIRCUITS = [
  // Colonna sinistra
  { id: 'nav', col: 0, name: 'Luci di navigazione', sub: 'Fanali di via laterali e coronamento', icon: 'nav', amps: 1.8, group: 'luci', lights: ['starboard', 'port', 'stern'] },
  { id: 'anchor', col: 0, name: 'Luce di fonda', sub: 'Testa d’albero, 360°', icon: 'anchor', amps: 0.6, group: 'luci', lights: ['anchor'] },
  { id: 'steaming', col: 0, name: 'Fanale di via', sub: 'Motore, a mezza altezza d’albero', icon: 'steaming', amps: 0.9, group: 'luci', lights: ['steaming'] },
  { id: 'instruments', col: 0, name: 'Strumenti', sub: 'Bussola, log, ecoscandaglio', icon: 'instruments', amps: 1.2, group: 'servizi' },
  { id: 'cabinFwd', col: 0, name: 'Luci interne prua', sub: 'Cabina di prua e bagno', icon: 'bulb', amps: 1.4, group: 'interni' },
  { id: 'cabinAft', col: 0, name: 'Luci interne poppa', sub: 'Dinette e cabine di poppa', icon: 'bulb', amps: 1.6, group: 'interni' },
  // Colonna destra
  { id: 'cabinRed', col: 1, name: 'Luci interne carteggio', sub: 'Tavolo da carteggio', icon: 'bulbRed', amps: 0.4, group: 'interni' },
  { id: 'vhf', col: 1, name: 'VHF', sub: 'Radio di bordo', icon: 'vhf', amps: 0.7, group: 'servizi' },
  { id: 'deck', col: 1, name: 'Luci di coperta', sub: 'Proiettori sulle crocette', icon: 'deck', amps: 3.2, group: 'luci' },
  { id: 'fridge', col: 1, name: 'Frigorifero', sub: 'Compressore 12 V', icon: 'fridge', amps: 4.5, group: 'servizi', cycle: true },
  { id: 'pump', col: 1, name: 'Pompa acqua', sub: 'Autoclave acqua dolce', icon: 'pump', amps: 5.0, group: 'servizi', cycle: true },
  { id: 'socket', col: 1, name: 'Presa 12 V', sub: 'Accendisigari', icon: 'socket', amps: 0.8, group: 'servizi' },
];

// Simboli originali, nello stile delle icone dell'interfaccia (24x24, tratto).
export const ICONS = {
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
};
