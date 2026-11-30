#!/usr/bin/env bash
# Avvia Chromium a schermo intero sull'interfaccia Navigate Core e lo riapre
# se si chiude o va in crash. "navigate-kiosk.sh stop" lo chiude e non lo riapre.

PORT="${NAVIGATE_PORT:-8080}"
URL="${NAVIGATE_URL:-http://localhost:$PORT/}"
STOP_FLAG="${XDG_RUNTIME_DIR:-/tmp}/navigate-kiosk.stop"
PROFILE="$HOME/.config/navigate-kiosk"

if [ "${1:-}" = "stop" ]; then
  touch "$STOP_FLAG"
  pkill -f -- "--user-data-dir=$PROFILE" || true
  exit 0
fi
rm -f "$STOP_FLAG"

# Una sola istanza.
exec 9>"${XDG_RUNTIME_DIR:-/tmp}/navigate-kiosk.lock"
flock -n 9 || exit 0

CHROMIUM="$(command -v chromium || command -v chromium-browser)"

# Aspetta che il server web sia pronto (massimo ~60 s).
for _ in $(seq 1 120); do
  curl -fs "$URL" >/dev/null 2>&1 && break
  sleep 0.5
done

while [ ! -f "$STOP_FLAG" ]; do
  # Evita il messaggio "Chromium non si è chiuso correttamente" dopo un blackout.
  PREFS="$PROFILE/Default/Preferences"
  if [ -f "$PREFS" ]; then
    sed -i 's/"exited_cleanly":false/"exited_cleanly":true/; s/"exit_type":"[^"]*"/"exit_type":"Normal"/' "$PREFS"
  fi

  "$CHROMIUM" \
    --kiosk "$URL" \
    --user-data-dir="$PROFILE" \
    --noerrdialogs \
    --disable-infobars \
    --no-first-run \
    --disable-session-crashed-bubble \
    --disable-features=Translate,TranslateUI \
    --disable-pinch \
    --overscroll-history-navigation=0 \
    --check-for-update-interval=31536000 \
    --password-store=basic \
    --ozone-platform-hint=auto \
    >/dev/null 2>&1

  sleep 2
done
