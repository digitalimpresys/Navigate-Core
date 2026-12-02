// Sceglie la sorgente dei dati di bordo:
//   ?ws=ws://host:8080/api/v1/stream   core indicato a mano
//   ?mock=1                            simulazione nel browser (sempre)
//   pagina servita via http(s)         il core che la serve (anche se all'inizio non risponde:
//                                      si riprova, mai la simulazione al suo posto)
//   file aperto da disco               simulazione nel browser
// A ogni ricollegamento si rilegge /api/v1/info: se il core passa al simulatore (o torna ai
// dati veri) la pagina lo sa subito, senza ricaricarla.

import { startMock } from './mock-source.js';
import { connectWebSocket } from './ws-source.js';

export async function fetchInfo(base = '') {
  try {
    const r = await fetch(`${base}/api/v1/info`, { cache: 'no-store' });
    if (!r.ok) return null;
    const info = await r.json();
    return info?.name === 'Navigate Core' ? info : null;
  } catch {
    return null;
  }
}

// onStatus riceve { kind: 'mock' | 'core', live, simulator, url }
export async function startDataSource(onMessage, onStatus = () => {}) {
  const params = new URLSearchParams(location.search);
  let url = params.get('ws');
  if (params.get('mock') !== '1' && !url && location.protocol.startsWith('http')) {
    url = `${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/api/v1/stream`;
  }
  if (params.get('mock') === '1' || !url) {
    startMock(onMessage);
    onStatus({ kind: 'mock', live: true, simulator: true, url: null });
    return;
  }
  const http = url.replace(/^ws/, 'http').replace(/\/api\/v1\/stream.*$/, '');
  // null = non si sa (core non verificato): la pagina non presenta i dati come veri.
  let simulator = (await fetchInfo(http))?.simulator ?? null;
  let live = false;
  onStatus({ kind: 'core', live, simulator, url });
  // Ogni collegamento ha un numero: una verifica partita con un collegamento vecchio non vale.
  let gen = 0;
  connectWebSocket(url, onMessage, async (st) => {
    live = st === 'live';
    const mine = ++gen;
    // Scollegati non si sa più se il core usa il simulatore (può essere ripartito in un altro modo):
    // si torna a "non verificato" finché /info non risponde di nuovo.
    simulator = null;
    onStatus({ kind: 'core', live, simulator, url });
    if (!live) return;
    const info = await fetchInfo(http);
    if (mine === gen && live && info) { simulator = info.simulator ?? null; onStatus({ kind: 'core', live, simulator, url }); }
  });
  // Il simulatore si può accendere o spegnere senza che il collegamento cada: si ricontrolla.
  // Una verifica non riuscita non cambia niente (si riprova); lo stato del collegamento è quello vero.
  setInterval(async () => {
    if (!live) return;
    const g = gen;
    const info = await fetchInfo(http);
    if (g === gen && info && live && info.simulator !== simulator) {
      simulator = info.simulator;
      onStatus({ kind: 'core', live, simulator, url });
    }
  }, 10000);
}
