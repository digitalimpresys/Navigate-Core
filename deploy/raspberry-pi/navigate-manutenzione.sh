#!/usr/bin/env bash
# Sistema in sola lettura (fase 7): modalità normale e modalità manutenzione.
#
#   navigate-manutenzione stato   dice in che modalità è il Pi
#   sudo navigate-manutenzione on     al prossimo riavvio il sistema è scrivibile
#                                      (per apt, Wi-Fi nuovo, install.sh, raspi-config…)
#   sudo navigate-manutenzione off    al prossimo riavvio torna in sola lettura (protetto)
#   aggiungi "--riavvia" per riavviare subito.
#
# In modalità normale il sistema (/) è in sola lettura con uno strato in RAM sopra (overlayroot):
# un blackout non lo può rovinare e quello che si cambia sparisce al riavvio. I dati di Navigate
# (waypoint, rotte, giornale, Setup, mappe, versioni, Tailscale, profilo del kiosk, registro)
# stanno nella partizione "navdata" montata in /data, sempre scrivibile.

set -euo pipefail
CMDLINE=/boot/firmware/cmdline.txt
PARAM='overlayroot=tmpfs:recurse=0'

attivo() { grep -q ' / overlay \| /media/root-ro ' /proc/mounts; }
previsto() { grep -qw "$PARAM" "$CMDLINE"; }

stato() {
  if attivo; then echo "Adesso: sola lettura (protetto)."; else echo "Adesso: MANUTENZIONE (sistema scrivibile)."; fi
  if previsto; then echo "Al prossimo riavvio: sola lettura."; else echo "Al prossimo riavvio: manutenzione."; fi
}

boot_rw() { mount -o remount,rw /boot/firmware; }
boot_ro() { sync; mount -o remount,ro /boot/firmware 2>/dev/null || true; }

case "${1:-stato}" in
  stato) stato; exit 0 ;;
  on|off) ;;
  *) sed -n '2,13p' "$0"; exit 2 ;;
esac
[ "$(id -u)" -eq 0 ] || { echo "Serve sudo: sudo $0 $*" >&2; exit 1; }
[ -f "$CMDLINE" ] || { echo "Non trovo $CMDLINE" >&2; exit 1; }

boot_rw
trap boot_ro EXIT
cp "$CMDLINE" "$CMDLINE.prima"
if [ "$1" = on ]; then
  sed -i "s/ *$PARAM//" "$CMDLINE"
  echo "Manutenzione: al prossimo riavvio il sistema sarà scrivibile."
  echo "Finito il lavoro: sudo navigate-manutenzione off --riavvia"
else
  previsto || sed -i "1s/\$/ $PARAM/" "$CMDLINE"
  echo "Protetto: al prossimo riavvio il sistema torna in sola lettura."
fi
# cmdline.txt deve restare una sola riga
[ "$(wc -l < "$CMDLINE")" -le 1 ] || { cp "$CMDLINE.prima" "$CMDLINE"; echo "cmdline.txt strano: lasciato com'era" >&2; exit 1; }
sync
[ "${2:-}" = --riavvia ] && { boot_ro; systemctl reboot; }
exit 0
