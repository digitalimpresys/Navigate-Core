#!/usr/bin/env bash
# Come parte lo schermo di bordo (fase 7).
#
#   navigate-kiosk-modo                stato
#   sudo navigate-kiosk-modo produzione   all'accensione solo Navigate a schermo intero, senza
#                                         desktop (più veloce); "Esci al desktop" apre il desktop
#   sudo navigate-kiosk-modo desktop      come prima: desktop con Navigate aperto sopra
# Vale dal prossimo riavvio ("--riavvia" per riavviare subito).
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SRC="${NAVIGATE_DEPLOY:-$HERE}"
[ -f "$SRC/navigate-kiosk.service" ] || SRC=/usr/local/share/navigate-core

stato() {
  if systemctl is-enabled -q navigate-kiosk.service 2>/dev/null; then
    echo "Modalità: produzione (solo Navigate, senza desktop)"
  else
    echo "Modalità: desktop"
  fi
}
case "${1:-}" in
  ''|stato) stato; exit 0 ;;
  produzione|desktop) ;;
  *) sed -n '2,9p' "$0"; exit 2 ;;
esac
[ "$(id -u)" -eq 0 ] || { echo "Serve sudo: sudo $0 $*" >&2; exit 1; }

if [ "$1" = produzione ]; then
  USR="${SUDO_USER:-}"
  [ -n "$USR" ] && [ "$USR" != root ] || USR="$(getent passwd 1000 | cut -d: -f1)"
  command -v cage >/dev/null || { apt-get update; apt-get install -y cage; }
  sed "s/@USER@/$USR/" "$SRC/navigate-kiosk.service" > /etc/systemd/system/navigate-kiosk.service
  install -m 644 "$SRC/navigate-desktop.path" "$SRC/navigate-desktop.service" /etc/systemd/system/
  systemctl daemon-reload
  systemctl disable lightdm.service 2>/dev/null || true
  systemctl enable navigate-kiosk.service navigate-desktop.path
  systemctl set-default graphical.target >/dev/null
  echo "Produzione: al prossimo avvio parte solo Navigate (utente $USR)."
  echo "Per tornare indietro: sudo navigate-kiosk-modo desktop"
else
  systemctl disable navigate-kiosk.service navigate-desktop.path 2>/dev/null || true
  systemctl enable lightdm.service
  systemctl set-default graphical.target >/dev/null
  echo "Desktop: al prossimo avvio torna il desktop con Navigate sopra."
fi
[ "${2:-}" = --riavvia ] && systemctl reboot
exit 0
