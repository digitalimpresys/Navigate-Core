#!/usr/bin/env bash
# Avvia Chromium a schermo intero sull'interfaccia Navigate Core Major.
# Se Chromium va in crash lo riapre; se lo chiudi tu (Alt+F4) resta chiuso e torni
# al desktop. Per riaprirlo: menu > Navigate Core Major, oppure rilancia questo script.
# "navigate-kiosk.sh stop" lo chiude da un altro terminale o via SSH.

PORT="${NAVIGATE_PORT:-8080}"
URL="${NAVIGATE_URL:-http://localhost:$PORT/}"
STOP_FLAG="${XDG_RUNTIME_DIR:-/tmp}/navigate-kiosk.stop"
PROFILE="$HOME/.config/navigate-kiosk"
# Scritto dal server quando si tocca "Esci al desktop" nell'interfaccia.
EXIT_FILE="${NAVIGATE_EXIT_FILE:-/run/navigate/kiosk-exit}"

if [ "${1:-}" = "stop" ]; then
  touch "$STOP_FLAG"
  pkill -f -- "--user-data-dir=$PROFILE" || true
  exit 0
fi
# Avvio automatico del desktop: in modalità produzione lo schermo intero lo apre già
# navigate-kiosk.service (cage); se si è nel desktop è perché si è toccato "Esci al desktop".
if [ "${1:-}" = --avvio ] && [ -z "${NAVIGATE_KIOSK_CAGE:-}" ] \
   && systemctl is-enabled -q navigate-kiosk.service 2>/dev/null; then
  exit 0
fi
rm -f "$STOP_FLAG"

# Una sola istanza.
exec 9>"${XDG_RUNTIME_DIR:-/tmp}/navigate-kiosk.lock"
if ! flock -n 9; then
  echo "Navigate Core Major è già in esecuzione." >&2
  exit 0
fi

CHROMIUM="$(command -v chromium || command -v chromium-browser)"
# Tempi dell'avvio nel registro: journalctl -b -o short-monotonic -t navigate-kiosk
log() { logger -t navigate-kiosk -- "$*" 2>/dev/null || true; }
log "kiosk avviato"

# Aspetta che il server web sia pronto (massimo ~60 s).
for _ in $(seq 1 120); do
  curl -fs "$URL" >/dev/null 2>&1 && break
  sleep 0.5
done
log "server pronto"

while [ ! -f "$STOP_FLAG" ]; do
  # Evita il messaggio "Chromium non si è chiuso correttamente" dopo un blackout.
  PREFS="$PROFILE/Default/Preferences"
  if [ -f "$PREFS" ]; then
    sed -i 's/"exited_cleanly":false/"exited_cleanly":true/; s/"exit_type":"[^"]*"/"exit_type":"Normal"/' "$PREFS"
  fi

  STARTED="$(date +%s)"
  # 9>&- : Chromium (e il suo crashpad, che resta attivo dopo la chiusura) non deve
  # ereditare il lock, altrimenti il kiosk non si riapre più dal menu.
  "$CHROMIUM" \
    --kiosk "$URL" \
    --user-data-dir="$PROFILE" \
    --noerrdialogs \
    --disable-infobars \
    --no-first-run \
    --disable-session-crashed-bubble \
    --disable-features=Translate,TranslateUI \
    --disable-pinch \
    --autoplay-policy=no-user-gesture-required \
    --overscroll-history-navigation=0 \
    --check-for-update-interval=31536000 \
    --password-store=basic \
    --ozone-platform-hint=auto \
    >/dev/null 2>&1 9>&- &
  pid=$!
  log "chromium avviato (pid $pid)"

  # Pulsante "Esci al desktop": il server aggiorna EXIT_FILE, qui si chiude Chromium.
  while kill -0 "$pid" 2>/dev/null; do
    if [ -f "$EXIT_FILE" ] && [ "$(stat -c %Y "$EXIT_FILE")" -ge "$STARTED" ]; then
      touch "$STOP_FLAG"
      kill "$pid" 2>/dev/null
      break
    fi
    sleep 1
  done
  wait "$pid"
  code=$?
  log "chromium chiuso (codice $code)"

  # "Esci al desktop" sotto cage: codice 77, systemd non riapre lo schermo intero.
  [ -f "$STOP_FLAG" ] && [ -n "${NAVIGATE_KIOSK_CAGE:-}" ] && { log "uscita al desktop"; exit 77; }
  # Uscita normale (Alt+F4 o chiusura): non si riapre.
  [ "$code" -eq 0 ] && break
  [ -f "$STOP_FLAG" ] && break
  sleep 2
done
