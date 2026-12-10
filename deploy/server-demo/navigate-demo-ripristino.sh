#!/usr/bin/env bash
# SOLO per il server demo pubblico (es. ArubaCloud): ogni notte rimette le impostazioni del
# Setup, l'account e la password com'erano nella "fotografia" fatta dall'amministratore, così
# se un visitatore cambia password o sposta tutto, il giorno dopo la demo è di nuovo integra.
# Non fa parte di install.sh e non va mai installato su un Raspberry o su una barca vera.
#
#   sudo navigate-demo-ripristino salva        fotografa le impostazioni di adesso (da rifare
#                                              ogni volta che si cambia la demo "originale")
#   sudo navigate-demo-ripristino ripristina   rimette la fotografia (lo fa il timer di notte)
#
# Si salvano e si rimettono i dati del core (/var/lib/private/navigate) tranne mappe, livelli,
# registrazioni e meteo scaricato, che restano come sono.
set -euo pipefail

DATI="${NAVIGATE_DATI:-/var/lib/private/navigate}"
FOTO="/var/lib/navigate-demo-originale"
SEGNO="/etc/navigate/server-demo"   # c'è solo sul server demo: senza, lo script non tocca niente
ESCLUDI=(--exclude=/tiles/ --exclude=/layers/ --exclude='/*.pmtiles' --exclude=/recordings/ --exclude=/meteo/)

[ "$(id -u)" = 0 ] || { echo "Lancialo con sudo." >&2; exit 1; }
command -v rsync >/dev/null || { echo "Manca rsync: sudo apt install -y rsync" >&2; exit 1; }
[ -d "$DATI" ] || { echo "Non trovo i dati del core in $DATI." >&2; exit 1; }

case "${1:-}" in
  salva)
    mkdir -p "$FOTO" /etc/navigate
    systemctl stop navigate-core
    rsync -a --delete "${ESCLUDI[@]}" "$DATI/" "$FOTO/"
    systemctl start navigate-core
    echo "Questo è il server demo: ogni notte si torna a questa fotografia." > "$SEGNO"
    echo "Fotografia salvata in $FOTO. Da adesso il ripristino notturno rimette queste impostazioni."
    ;;
  ripristina)
    [ -f "$SEGNO" ] || { echo "Non è segnato come server demo ($SEGNO manca): non tocco niente." >&2; exit 1; }
    [ -f "$FOTO/setup.json" ] || { echo "Manca la fotografia: prima sudo navigate-demo-ripristino salva" >&2; exit 1; }
    systemctl stop navigate-core
    rsync -a --delete "${ESCLUDI[@]}" "$FOTO/" "$DATI/"
    systemctl start navigate-core
    echo "Demo rimessa com'era nella fotografia ($(date '+%d/%m %H:%M'))."
    ;;
  *) sed -n '2,12p' "$0"; exit 1 ;;
esac
