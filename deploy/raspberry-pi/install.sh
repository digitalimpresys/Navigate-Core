#!/usr/bin/env bash
# Navigate Core Major — installazione su Raspberry Pi OS (Bookworm, con desktop).
#
# Cosa fa:
#   1. copia l'interfaccia in /opt/navigate-core/ui
#   2. compila il core (se Rust è installato) e installa il servizio "navigate-core"
#      (sensori NMEA + interfaccia sulla porta 8080, parte al boot). Senza Rust
#      installa il server semplice "navigate-ui" della fase 0 (dati simulati nel browser).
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
# Con gli aggiornamenti della fase 7 /opt/navigate-core è un collegamento alla versione in uso
# (/var/lib/navigate-app/attuale): l'installazione da sorgente diventa una versione a sé,
# "locale-<commit>", e quella di prima resta come "precedente" (navigate-aggiorna --indietro).
APPROOT=/var/lib/navigate-app
# Commit della versione: da git, oppure dal file VERSION del pacchetto scaricato (senza git).
commit_breve() { git -C "$REPO" rev-parse --short=7 HEAD 2>/dev/null || head -c 40 "$REPO/VERSION" 2>/dev/null | tr -cd '0-9a-f' | grep . || echo "$1"; }
if [ -L "$PREFIX" ]; then
  LOCALE="locale-$(commit_breve x)"
  ORA="$(basename "$(readlink "$APPROOT/attuale")")"
  if [ "$ORA" != "$LOCALE" ]; then
    say "Nuova versione locale $LOCALE (la $ORA resta come precedente)"
    sudo rm -rf "$APPROOT/versioni/$LOCALE"
    sudo cp -a "$APPROOT/versioni/$ORA" "$APPROOT/versioni/$LOCALE"
    sudo rm -f "$APPROOT/versioni/$LOCALE/.sha256"
    echo "$LOCALE" | sudo tee "$APPROOT/versioni/$LOCALE/VERSION" >/dev/null
    sudo ln -sfn "versioni/$ORA" "$APPROOT/precedente.nuovo" && sudo mv -Tf "$APPROOT/precedente.nuovo" "$APPROOT/precedente"
    sudo ln -sfn "versioni/$LOCALE" "$APPROOT/attuale.nuovo" && sudo mv -Tf "$APPROOT/attuale.nuovo" "$APPROOT/attuale"
  fi
fi

say "Copia dell'interfaccia in $PREFIX/ui"
sudo mkdir -p "$PREFIX"
sudo rm -rf "$PREFIX/ui.new"
sudo cp -r "$REPO/ui" "$PREFIX/ui.new"
# Versione installata, mostrata in Impostazioni: commit, data del commit e dell'installazione.
GIT_COMMIT="$(commit_breve '?')"
GIT_DATE="$(git -C "$REPO" log -1 --format=%cI 2>/dev/null || echo '')"
GIT_DIRTY=false
[ -n "$(git -C "$REPO" status --porcelain --untracked-files=no 2>/dev/null)" ] && GIT_DIRTY=true
printf '{"commit":"%s","commitDate":"%s","installed":"%s","localChanges":%s}\n' \
  "$GIT_COMMIT" "$GIT_DATE" "$(date -Iseconds)" "$GIT_DIRTY" | sudo tee "$PREFIX/ui.new/version.json" >/dev/null
sudo rm -rf "$PREFIX/ui"
sudo mv "$PREFIX/ui.new" "$PREFIX/ui"
# Nome della versione per navigate-aggiorna: "locale-…" = installata da sorgente con questo script.
echo "locale-$GIT_COMMIT" | sudo tee "$PREFIX/VERSION" >/dev/null
sudo install -m 755 "$HERE/navigate-kiosk.sh" "$PREFIX/navigate-kiosk.sh"
# Copia di scorta su SD dal Setup (Sistema): lo script viaggia con la versione.
sudo install -d "$PREFIX/copia"
sudo install -m 755 -t "$PREFIX/copia" "$HERE/copia-su-sd.sh" "$HERE/navigate-manutenzione.sh" \
  "$HERE/navigate-aggiorna.sh" "$HERE/navigate-espandi-dati.sh"
sudo install -m 644 "$HERE/navigate-espandi-dati.service" "$PREFIX/copia/"
# Se lo script gira già come l'utente del kiosk non serve sudo (con sudo e use_pty
# l'input in pipe può andare perso e i file risultano vuoti).
as_user() { if [ "$(id -un)" = "$KIOSK_USER" ]; then "$@"; else sudo -u "$KIOSK_USER" -H "$@"; fi; }

# --- 2b. Core di bordo (Rust) ----------------------------------------------
CARGO="$(command -v cargo || true)"
[ -z "$CARGO" ] && [ -x "$KIOSK_HOME/.cargo/bin/cargo" ] && CARGO="$KIOSK_HOME/.cargo/bin/cargo"
# Pacchetto già pronto (demo da scaricare, vedi crea-installatore.sh): core compilato in bin/,
# niente Rust da installare.
PRONTO="$REPO/bin/navigate-core"
# Il pacchetto della pagina demo porta anche il core per PC/server (bin/navigate-core-x86_64):
# su un computer non Raspberry si usa quello.
[ -x "$REPO/bin/navigate-core-$(uname -m)" ] && PRONTO="$REPO/bin/navigate-core-$(uname -m)"
if [ -x "$PRONTO" ] || [ -n "$CARGO" ]; then
  if [ -x "$PRONTO" ]; then
    say "Core già compilato: $PRONTO"
    sudo install -D -m 755 "$PRONTO" "$PREFIX/bin/navigate-core"
  else
    say "Compilazione del core (la prima volta servono alcuni minuti)"
    command -v cc >/dev/null || sudo apt-get install -y build-essential
    as_user "$CARGO" build --release --locked --manifest-path "$REPO/core/Cargo.toml"
    sudo install -D -m 755 "$REPO/core/target/release/navigate-core" "$PREFIX/bin/navigate-core"
  fi
  sudo install -m 644 "$REPO/core/core.example.toml" "$PREFIX/core.example.toml"
  # configurazione di fabbrica: Setup del primo avvio (solo se manca setup.json)
  [ -f "$REPO/deploy/fabbrica/setup.json" ] && sudo install -D -m 644 "$REPO/deploy/fabbrica/setup.json" "$PREFIX/fabbrica/setup.json"
  if [ ! -f /etc/navigate/core.toml ]; then
    # Prima installazione: configurazione d'esempio (nessun sensore; la simulazione si accende dal Setup).
    sudo install -D -m 644 "$REPO/core/core.example.toml" /etc/navigate/core.toml
    echo "Configurazione creata: /etc/navigate/core.toml"
  else
    echo "Configurazione esistente lasciata com'è: /etc/navigate/core.toml"
  fi
  SERVICE=navigate-core
  sudo systemctl disable --now navigate-ui.service 2>/dev/null || true
  sudo rm -f /etc/systemd/system/navigate-ui.service
else
  echo "Rust non è installato: resta il server della fase 0 (dati simulati nel browser)."
  echo "Per il core con i sensori veri installa Rust e rilancia questo script:"
  echo "    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y"
  sudo install -m 755 "$HERE/navigate-ui-server.py" "$PREFIX/navigate-ui-server.py"
  SERVICE=navigate-ui
fi

say "Servizio $SERVICE (porta $PORT)"
# Rete NMEA 2000: se il modulo CAN è attivo (can0 esiste), lo si accende a 250 kbit/s a ogni avvio.
if [ -e /sys/class/net/can0 ]; then
  sudo install -m 644 "$HERE/navigate-can0.service" /etc/systemd/system/navigate-can0.service
  sudo systemctl daemon-reload
  sudo systemctl enable navigate-can0.service
  sudo systemctl start navigate-can0.service || echo "can0 non si accende: controlla con  ip -details link show can0" >&2
fi

# Aggiornamenti senza compilare (fase 7): navigate-aggiorna e il controllo all'accensione.
sudo install -m 755 "$HERE/navigate-aggiorna.sh" /usr/local/sbin/navigate-aggiorna
for u in navigate-aggiorna-avvio.service navigate-aggiorna.service navigate-aggiorna.path \
         navigate-copia.service navigate-copia.path; do
  sudo install -m 644 "$HERE/$u" "/etc/systemd/system/$u"
done
sudo systemctl daemon-reload
sudo systemctl enable navigate-aggiorna-avvio.service
sudo systemctl enable --now navigate-aggiorna.path
sudo systemctl enable --now navigate-copia.path

# Registro di sistema che resta dopo un riavvio o un blackout (per capire cosa è successo),
# al massimo 150 MB.
if [ ! -d /var/log/journal ]; then
  sudo mkdir -p /var/log/journal /etc/systemd/journald.conf.d
  printf '[Journal]\nStorage=persistent\nSystemMaxUse=150M\n' | sudo tee /etc/systemd/journald.conf.d/navigate.conf >/dev/null
  sudo systemctl restart systemd-journald
fi

# Modalità dello schermo (fase 7): navigate-kiosk-modo produzione|desktop.
sudo install -m 755 "$HERE/navigate-kiosk-modo.sh" /usr/local/sbin/navigate-kiosk-modo
sudo install -m 755 "$HERE/navigate-attendi-schermo.sh" /usr/local/sbin/navigate-attendi-schermo
sudo install -m 755 "$HERE/navigate-manutenzione.sh" /usr/local/sbin/navigate-manutenzione
sudo install -D -m 644 -t /usr/local/share/navigate-core \
  "$HERE/navigate-kiosk.service" "$HERE/navigate-desktop.path" "$HERE/navigate-desktop.service"
if systemctl is-enabled -q navigate-kiosk.service 2>/dev/null; then
  # già in produzione: si aggiorna il servizio dello schermo
  sed "s/@USER@/$KIOSK_USER/" "$HERE/navigate-kiosk.service" | sudo tee /etc/systemd/system/navigate-kiosk.service >/dev/null
  sudo install -m 644 "$HERE/navigate-desktop.path" "$HERE/navigate-desktop.service" /etc/systemd/system/
  sudo systemctl daemon-reload
fi

# Porta USB della Heltec V4 al gruppo dialout (su OpenPlotter è di plugdev e il core non può aprirla).
# Vale subito anche per una scheda già collegata.
sudo install -D -m 644 "$HERE/99-navigate-heltec.rules" /etc/udev/rules.d/99-navigate-heltec.rules
if command -v udevadm >/dev/null; then
  { sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=tty; } \
    || echo "Regola USB della Heltec non applicata adesso: varrà dal prossimo riavvio." >&2
fi

SUPP_GROUPS="dialout"
getent group bluetooth >/dev/null && SUPP_GROUPS="dialout bluetooth"
sed -e "s/@PORT@/$PORT/g" -e "s/@GROUPS@/$SUPP_GROUPS/g" "$HERE/$SERVICE.service" | sudo tee "/etc/systemd/system/$SERVICE.service" >/dev/null
sudo systemctl daemon-reload
sudo systemctl enable "$SERVICE.service"
sudo systemctl restart "$SERVICE.service"

# Cane da guardia del Pi: se il sistema intero si blocca (niente risposta per 15 s), il chip del
# Raspberry lo riavvia da solo. Vale dal prossimo riavvio (o subito con daemon-reexec).
if [ -e /dev/watchdog ]; then
  sudo mkdir -p /etc/systemd/system.conf.d
  printf '[Manager]\nRuntimeWatchdogSec=15s\nRebootWatchdogSec=2min\n' | sudo tee /etc/systemd/system.conf.d/navigate-watchdog.conf >/dev/null
  sudo systemctl daemon-reexec
  echo "Cane da guardia del Pi: attivo (15 s)"
fi

# --- 2c. Riconoscimento oggetti delle telecamere (acceleratore Hailo) -------
# Solo dove c'è un Hailo (/dev/hailo0) o se chiesto con NAVIGATE_VISION=1. Il software dell'Hailo
# (sudo apt install hailo-all) si installa a parte: senza, il servizio resta acceso e lo dice.
if [ "$SERVICE" = navigate-core ] && { [ "${NAVIGATE_VISION:-}" = 1 ] || [ -e /dev/hailo0 ]; }; then
  say "Riconoscimento oggetti (navigate-vision)"
  python3 -c 'import cv2, numpy' 2>/dev/null || sudo apt-get install -y python3-opencv python3-numpy
  sudo install -D -m 644 "$REPO/vision/navigate_vision.py" "$PREFIX/vision/navigate_vision.py"
  getent passwd navigate-vision >/dev/null || sudo useradd --system --no-create-home --home-dir /var/lib/navigate-vision --shell /usr/sbin/nologin navigate-vision
  # la cartella deve essere sua: HailoRT ci scrive .hailo e il suo registro
  sudo mkdir -p /var/lib/navigate-vision/models
  [ -L /var/lib/navigate-vision ] || sudo chown -R navigate-vision:navigate-vision /var/lib/navigate-vision
  sed -e "s/@PORT@/$PORT/g" "$HERE/navigate-vision.service" | sudo tee /etc/systemd/system/navigate-vision.service >/dev/null
  sudo systemctl daemon-reload
  sudo systemctl enable navigate-vision.service
  sudo systemctl restart navigate-vision.service
  [ -e /dev/hailo0 ] || echo "Nessun Hailo trovato (/dev/hailo0): il riconoscimento partirà quando ci sarà."
  python3 -c 'import hailo_platform' 2>/dev/null || echo "Manca il software dell'Hailo: sudo apt install hailo-all"
  echo "Modelli nostri (.hef + .json): /var/lib/navigate-vision/models"
fi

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

# Un solo avvio automatico: prima si tolgono tutte le voci messe da versioni
# precedenti (labwc, wayfire, LXDE, XDG), poi se ne aggiunge una per il desktop in uso.
LABWC="$KIOSK_HOME/.config/labwc/autostart"
WAYFIRE="$KIOSK_HOME/.config/wayfire.ini"
LXDE="$KIOSK_HOME/.config/lxsession/LXDE-pi/autostart"
for f in "$LABWC" "$WAYFIRE" "$LXDE"; do
  [ -f "$f" ] && as_user sed -i '/navigate-kiosk\|navigate_kiosk/d' "$f"
done
rm -f "$KIOSK_HOME"/.config/autostart/*navigate* 2>/dev/null || true

if command -v labwc >/dev/null; then
  # Desktop labwc (Raspberry Pi OS da fine 2024)
  as_user mkdir -p "$(dirname "$LABWC")"
  echo "$LAUNCH --avvio &  # navigate-kiosk" >> "$LABWC"
  echo "Avvio automatico: labwc ($LABWC)"
elif [ -f "$WAYFIRE" ]; then
  # Desktop wayfire (Raspberry Pi OS Bookworm prima di fine 2024)
  if grep -q '^\[autostart\]' "$WAYFIRE"; then
    as_user sed -i "/^\[autostart\]/a navigate_kiosk = $LAUNCH --avvio" "$WAYFIRE"
  else
    printf '\n[autostart]\nnavigate_kiosk = %s --avvio\n' "$LAUNCH" >> "$WAYFIRE"
  fi
  echo "Avvio automatico: wayfire ($WAYFIRE)"
else
  # Desktop X11/LXDE (immagini più vecchie)
  as_user mkdir -p "$(dirname "$LXDE")"
  echo "@$LAUNCH --avvio" >> "$LXDE"
  echo "Avvio automatico: LXDE ($LXDE)"
fi

# Chiude eventuali kiosk di versioni precedenti ancora in esecuzione:
# ripartirà la versione nuova al prossimo avvio (o dal menu).
pkill -u "$KIOSK_USER" -f "^(/usr/bin/)?bash $LAUNCH" 2>/dev/null || true
pkill -u "$KIOSK_USER" -f -- "--user-data-dir=$KIOSK_HOME/.config/navigate-kiosk" 2>/dev/null || true

# Voce di menu per riaprire il kiosk dopo averlo chiuso con Alt+F4.
APPS="$KIOSK_HOME/.local/share/applications"
as_user mkdir -p "$APPS"
DESKTOP_TMP="$(mktemp)"
cat > "$DESKTOP_TMP" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Navigate Core Major
Comment=Apre l'infotainment di bordo a schermo intero
Exec=$LAUNCH
Icon=$PREFIX/ui/img/icona-512.png
Categories=Utility;
Terminal=false
DESKTOP
sudo install -o "$KIOSK_USER" -g "$(id -gn "$KIOSK_USER")" -m 644 "$DESKTOP_TMP" "$APPS/navigate-core.desktop"
rm -f "$DESKTOP_TMP"
[ -s "$APPS/navigate-core.desktop" ] && echo "Voce di menu creata: Navigate Core Major (Accessori)"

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
  if [ "$SERVICE" = navigate-core ]; then
    echo "Sensori:  /etc/navigate/core.toml  (poi: sudo systemctl restart navigate-core)"
    echo "Log del core:          journalctl -u navigate-core -f"
  fi
else
  echo "Il server non risponde: controlla con  sudo journalctl -u $SERVICE -n 50" >&2
  exit 1
fi

cat <<MSG

Fatto. Al prossimo riavvio il Raspberry andrà direttamente sull'infotainment:
    sudo reboot

Per uscire dalla modalità kiosk:   Impostazioni > Esci al desktop, oppure tieni premuto
                                   il logo Navigate in alto a sinistra (o Alt+F4)
Per riaprirla:                     menu > Navigate Core Major
Per togliere l'avvio automatico:   ./deploy/raspberry-pi/uninstall.sh
MSG
