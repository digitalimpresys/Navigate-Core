#!/bin/sh
# Prima accensione di una SD scritta da un'immagine (copia-su-sd.sh --immagine): la partizione
# dati (navdata, montata in /data) si allarga a tutto lo spazio libero della scheda. Poi si
# toglie /data/.espandi e non si rifà più.
set -e
PART="$(findmnt -no SOURCE /data)"
DISK="/dev/$(lsblk -no PKNAME "$PART")"
N="$(cat "/sys/class/block/$(basename "$PART")/partition")"
echo ", +" | sfdisk --no-reread --no-tell-kernel -N "$N" "$DISK"
partx -u --nr "$N" "$DISK"
resize2fs "$PART"
rm -f /data/.espandi
sync
echo "Partizione dati allargata: $(df -h --output=size /data | tail -1)"
