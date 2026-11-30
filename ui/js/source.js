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
  onStatus({ kind: 'core', live: false, simulator, url });
  connectWebSocket(url, onMessage, async (st) => {
    if (st === 'live') {
      simulator = (await fetchInfo(http))?.simulator ?? null;
    }
    onStatus({ kind: 'core', live: st === 'live', simulator, url });
  });
  // Il simulatore si può accendere o spegnere senza che il collegamento cada: si ricontrolla.
  setInterval(async () => {
    const now = (await fetchInfo(http))?.simulator ?? null;
    if (now !== simulator) {
      simulator = now;
      onStatus({ kind: 'core', live: true, simulator, url });
    }
  }, 10000);
}
