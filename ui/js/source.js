// Sceglie la sorgente dei dati di bordo:
//   ?ws=ws://host:8080/api/v1/stream   core indicato a mano
//   ?mock=1                            simulazione nel browser (sempre)
//   altrimenti: se la pagina è servita dal core (risponde /api/v1/info) usa il
//   suo WebSocket, se no la simulazione nel browser (es. file aperto da disco).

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
  let info = null;

  if (params.get('mock') !== '1') {
    if (url) {
      const http = url.replace(/^ws/, 'http').replace(/\/api\/v1\/stream.*$/, '');
      info = await fetchInfo(http);
    } else if (location.protocol.startsWith('http')) {
      info = await fetchInfo();
      if (info) url = `${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/api/v1/stream`;
    }
  }

  if (!url) {
    startMock(onMessage);
    onStatus({ kind: 'mock', live: true, simulator: true, url: null });
    return;
  }
  const simulator = info?.simulator ?? false;
  onStatus({ kind: 'core', live: false, simulator, url });
  connectWebSocket(url, onMessage, (st) => onStatus({ kind: 'core', live: st === 'live', simulator, url }));
}
