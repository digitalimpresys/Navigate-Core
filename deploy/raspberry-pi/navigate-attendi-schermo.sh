#!/bin/sh
# Solo all'accensione (primi 2 minuti): aspetta che lo schermo di Navigate sia aperto, poi ancora
# qualche secondo perché Chromium carichi la pagina. Lo usa navigate-vision prima di partire:
# caricare librerie e modello dell'Hailo occupa la SD e ritardava lo schermo di ~12 s.
# Al massimo 45 s di attesa, anche se lo schermo non si apre (Pi senza monitor).
up=$(cut -d. -f1 /proc/uptime)
[ "$up" -gt 120 ] && exit 0
i=0
while [ $i -lt 45 ]; do
  pgrep -f -- '--user-data-dir=.*navigate-kiosk' >/dev/null 2>&1 && { sleep 8; exit 0; }
  sleep 1; i=$((i + 1))
done
exit 0
