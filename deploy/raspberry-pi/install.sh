#!/usr/bin/env bash
# Navigate Core — installazione su Raspberry Pi OS (Bookworm, con desktop).
#
# Cosa fa:
#   1. copia l'interfaccia in /opt/navigate-core/ui
#   2. installa il servizio "navigate-ui" (server web sulla porta 8080, parte al boot)
#   3. imposta l'accesso automatico al desktop e disattiva lo spegnimento dello schermo
#   4. avvia Chromium a schermo intero (kiosk) sulla pagina di avvio a ogni accesso
#
# Uso (come utente normale, non root):   ./deploy/raspberry-pi/install.sh
# Per aggiornare dopo un "git pull" basta rilanciarlo.

set -euo pipefail

PORT="${NAVIGATE_PORT:-8080}"
PREFIX=/opt/navigate-core
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$HERE/../.." && pwd)"
KIOSK_USER="${SUDO_USER:-$USER}"

if [ "$(id -u)" -eq 0 ] && [ -z "${SUDO_USER:-}" ]; then
  echo "Esegui lo script come utente normale (es. pi): userà sudo quando serve." >&2
  exit 1
fi
KIOSK_HOME="$(getent passwd "$KIOSK_USER" | cut -d: -f6)"

say() { printf '\n\033[1;36m==> %s\033[0m\n' "$*"; }

# --- 1. Pacchetti ---------------------------------------------------------
say "Controllo dei pacchetti"
CHROMIUM="$(command -v chromium || command -v chromium-browser || true)"
NEED=()
[ -z "$CHROMIUM" ] && NEED+=(chromium)
command -v python3 >/dev/null || NEED+=(python3)
command -v curl >/dev/null || NEED+=(curl)
if [ ${#NEED[@]} -gt 0 ]; then
  sudo apt-get update
  sudo apt-get install -y "${NEED[@]}"
  CHROMIUM="$(command -v chromium || command -v chromium-browser)"
fi
echo "Chromium: $CHROMIUM"

# --- 2. Interfaccia e servizio web ----------------------------------------
say "Copia dell'interfaccia in $PREFIX/ui"
sudo mkdir -p "$PREFIX"
sudo rm -rf "$PREFIX/ui.new"
sudo cp -r "$REPO/ui" "$PREFIX/ui.new"
sudo rm -rf "$PREFIX/ui"
sudo mv "$PREFIX/ui.new" "$PREFIX/ui"
sudo install -m 755 "$HERE/navigate-kiosk.sh" "$PREFIX/navigate-kiosk.sh"
sudo install -m 755 "$HERE/navigate-ui-server.py" "$PREFIX/navigate-ui-server.py"

say "Servizio navigate-ui (porta $PORT)"
sed "s/@PORT@/$PORT/g" "$HERE/navigate-ui.service" | sudo tee /etc/systemd/system/navigate-ui.service >/dev/null
sudo systemctl daemon-reload
sudo systemctl enable navigate-ui.service
sudo systemctl restart navigate-ui.service

# --- 3. Accesso automatico e schermo sempre acceso ------------------------
if command -v raspi-config >/dev/null; then
  say "Accesso automatico al desktop e schermo sempre acceso"
  sudo raspi-config nonint do_boot_behaviour B4 || echo "Login automatico non impostato: serve Raspberry Pi OS con desktop."
  sudo raspi-config nonint do_blanking 1 || true   # niente spegnimento dello schermo
else
  echo "raspi-config non trovato: imposta a mano il login automatico al desktop."
fi

# --- 4. Chromium a schermo intero all'accesso ------------------------------
say "Avvio automatico di Chromium in modalità kiosk"
LAUNCH="$PREFIX/navigate-kiosk.sh"
# Se lo script gira già come l'utente del kiosk non serve sudo (con sudo e use_pty
# l'input in pipe può andare perso e i file risultano vuoti).
as_user() { if [ "$(id -un)" = "$KIOSK_USER" ]; then "$@"; else sudo -u "$KIOSK_USER" "$@"; fi; }

# Desktop labwc (Raspberry Pi OS da fine 2024)
as_user mkdir -p "$KIOSK_HOME/.config/labwc"
AUTOSTART="$KIOSK_HOME/.config/labwc/autostart"
as_user touch "$AUTOSTART"
if ! grep -q navigate-kiosk "$AUTOSTART"; then
  echo "$LAUNCH &  # navigate-kiosk" | as_user tee -a "$AUTOSTART" >/dev/null
fi

# Desktop wayfire (Raspberry Pi OS Bookworm prima di fine 2024)
WAYFIRE="$KIOSK_HOME/.config/wayfire.ini"
if [ -f "$WAYFIRE" ] && ! grep -q navigate-kiosk "$WAYFIRE"; then
  if grep -q '^\[autostart\]' "$WAYFIRE"; then
    as_user sed -i "/^\[autostart\]/a navigate_kiosk = $LAUNCH" "$WAYFIRE"
  else
    printf '\n[autostart]\nnavigate_kiosk = %s\n' "$LAUNCH" | as_user tee -a "$WAYFIRE" >/dev/null
  fi
fi

# Desktop X11/LXDE (immagini più vecchie)
LXDE="$KIOSK_HOME/.config/lxsession/LXDE-pi/autostart"
if [ -d "$(dirname "$LXDE")" ] && ! grep -q navigate-kiosk "$LXDE" 2>/dev/null; then
  echo "@$LAUNCH" | as_user tee -a "$LXDE" >/dev/null
fi

# Voce di menu per riaprire il kiosk dopo averlo chiuso con Alt+F4.
APPS="$KIOSK_HOME/.local/share/applications"
as_user mkdir -p "$APPS"
DESKTOP_TMP="$(mktemp)"
cat > "$DESKTOP_TMP" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Navigate Core
Comment=Apre l'infotainment di bordo a schermo intero
Exec=$LAUNCH
Icon=applications-internet
Categories=Utility;
Terminal=false
DESKTOP
sudo install -o "$KIOSK_USER" -g "$(id -gn "$KIOSK_USER")" -m 644 "$DESKTOP_TMP" "$APPS/navigate-core.desktop"
rm -f "$DESKTOP_TMP"
[ -s "$APPS/navigate-core.desktop" ] && echo "Voce di menu creata: Navigate Core (Accessori)"

# --- Controllo finale -----------------------------------------------------
say "Controllo del server"
for _ in $(seq 1 20); do
  curl -fs "http://localhost:$PORT/" >/dev/null && break
  sleep 0.5
done
if curl -fs "http://localhost:$PORT/" >/dev/null; then
  IP="$(hostname -I 2>/dev/null | awk '{print $1}')"
  echo "Interfaccia attiva:   http://localhost:$PORT"
  [ -n "$IP" ] && echo "Dal tablet (Wi-Fi):   http://$IP:$PORT"
else
  echo "Il server non risponde: controlla con  sudo journalctl -u navigate-ui -n 50" >&2
  exit 1
fi

cat <<MSG

Fatto. Al prossimo riavvio il Raspberry andrà direttamente sull'infotainment:
    sudo reboot

Per uscire dalla modalità kiosk:   Impostazioni > Esci al desktop, oppure tieni premuto
                                   il logo Navigate in alto a sinistra (o Alt+F4)
Per riaprirla:                     menu > Navigate Core
Per togliere l'avvio automatico:   ./deploy/raspberry-pi/uninstall.sh
MSG
