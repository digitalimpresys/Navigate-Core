// Sorgente reale: WebSocket del core (fase 1+). Riconnessione automatica.

export function connectWebSocket(url, onMessage, onStatus) {
  let ws;
  let retry = 1000;

  const open = () => {
    ws = new WebSocket(url);
    ws.onopen = () => {
      retry = 1000;
      onStatus?.('live');
      ws.send(JSON.stringify({ type: 'subscribe', paths: ['*'] }));
    };
    ws.onmessage = (ev) => {
      try { onMessage(JSON.parse(ev.data)); } catch { /* messaggio non valido: ignorato */ }
    };
    ws.onclose = () => {
      onStatus?.('offline');
      setTimeout(open, retry);
      retry = Math.min(retry * 2, 15000);
    };
  };
  open();
  return () => { ws.onclose = null; ws.close(); };
}
