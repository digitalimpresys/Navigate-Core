#!/usr/bin/env bash
# Copia questo Raspberry su una SD (o SSD) nuova, pronta per la barca (fase 7).
#
#   sudo ./deploy/raspberry-pi/copia-su-sd.sh            mostra i dischi USB collegati
#   sudo ./deploy/raspberry-pi/copia-su-sd.sh /dev/sda   copia su quel disco (lo CANCELLA)
#   sudo ./deploy/raspberry-pi/copia-su-sd.sh --immagine /home/gianni/navigate-sd.img.gz
#                                     senza lettore USB: crea un file immagine da scrivere sulla
#                                     SD con Raspberry Pi Imager (anche dall'iMac). Alla prima
#                                     accensione la partizione dati si allarga a tutta la scheda.
#                                     Serve anche come immagine per un Pi di scorta.
#   ... --escludi /home/gianni/vecchio --escludi /var/lib/navplotter
#                                     lascia fuori dalla copia cartelle che in barca non servono
#   ... --si --dati-a-caldo --esclusioni-salvate --stato FILE
#                                     come lo usa Setup → Sistema → Copia di scorta: niente domande,
#                                     Navigate resta acceso, cartelle escluse = l'ultima volta a mano
#   ... --richiesta FILE              (navigate-copia.service) legge il disco chiesto dal Setup
# Restano sempre fuori: file di compilazione (*/target del core), cache (anche di apt), swap.
#
# La scheda nuova va in un lettore USB collegato al Pi. Il risultato:
#   1 bootfs   512 MB  FAT32   avvio (in sola lettura durante l'uso)
#   2 rootfs   sistema ext4    in sola lettura, con uno strato in RAM sopra (overlayroot):
#                              un blackout non lo può rovinare
#   3 navdata  il resto, ext4  montata in /data: dati di Navigate, sempre scrivibile
# Nella partizione dati vanno (e restano collegati al loro posto di sempre):
#   dati del core (waypoint, rotte, giornale, Setup, mappe), versioni di Navigate,
#   /etc/navigate, modelli Hailo, Tailscale, Bluetooth, profilo del kiosk, registro di sistema.
# La SD di adesso non viene toccata: resta la scorta. Non tenere accesi due Pi con le due
# schede insieme (stesso nome, stessa identità Tailscale).
# Per cambiare il sistema sulla scheda nuova: sudo navigate-manutenzione on --riavvia.

set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
say() { printf '\n\033[1;36m==> %s\033[0m\n' "$*"; stato lavoro "$*"; }
STATO=''
json_str() { python3 -c 'import json,sys; print(json.dumps(sys.argv[1]))' "$1"; }
stato() { [ -n "$STATO" ] || return 0
  printf '{"fase":"%s","messaggio":%s,"quando":"%s"}\n' "$1" "$(json_str "$2")" "$(date -Iseconds)" > "$STATO.tmp" \
    && mv -f "$STATO.tmp" "$STATO"; }
die() { echo "ERRORE: $*" >&2; stato errore "$*"; exit 1; }
[ "$(id -u)" -eq 0 ] || die "Serve sudo: sudo $0 $*"
trap 'stato errore "Copia interrotta (riga $LINENO): guarda journalctl -u navigate-copia"' ERR

# Richiesta dal Setup: nel file c'è solo il nome del disco (es. "sda"), da ricontrollare qui.
if [ "${1:-}" = --richiesta ]; then
  STATO=/var/lib/navigate-app/copia-stato.json
  d="$(head -c 40 "${2:-/nessuno}" 2>/dev/null | tr -d '[:space:]')"
  rm -f "${2:-/nessuno}"
  [[ "$d" =~ ^sd[a-z]{1,2}$ ]] || die "Disco non valido: $d"
  exec "$0" "/dev/$d" --si --dati-a-caldo --esclusioni-salvate --stato "$STATO"
fi
# Una copia alla volta.
exec 9>/run/navigate-copia.lock
flock -n 9 || die "C'è già una copia in corso."

ROOTDEV="$(findmnt -no SOURCE /)"
ROOTDISK="/dev/$(lsblk -no PKNAME "$ROOTDEV")"
KIOSK_USER="${SUDO_USER:-$(id -nu 1000 2>/dev/null || echo gianni)}"
KIOSK_HOME="$(getent passwd "$KIOSK_USER" | cut -d: -f6)"

IMG=''
if [ $# -eq 0 ]; then
  echo "Dischi USB collegati (la scheda nuova deve essere uno di questi):"
  lsblk -dno NAME,SIZE,TRAN,MODEL | awk '$3=="usb"{print "  /dev/"$0}'
  echo; echo "Sistema attuale su $ROOTDISK (non si tocca)."
  echo "Poi:  sudo $0 /dev/sdX      oppure, senza lettore:  sudo $0 --immagine FILE.img.gz"
  exit 0
fi

if [ "$1" = --immagine ]; then
  IMG="${2:-}"; [[ "$IMG" == *.img.gz ]] || die "Il file immagine deve finire in .img.gz"
  IMG="$(realpath -m "$IMG")"; shift 2; DEV=''
else
  DEV="$1"; shift
fi
ESCLUDI=(); SI=''; A_CALDO=''; SALVATE=''
SALVA_ESCL=/var/lib/navigate-app/copia-escludi
while [ $# -gt 0 ]; do
  case "$1" in
    --escludi) [ -e "${2:-}" ] || die "Non esiste: ${2:-}"; ESCLUDI+=("$(realpath "$2")"); shift 2 ;;
    --si) SI=1; shift ;;
    --dati-a-caldo) A_CALDO=1; shift ;;
    --esclusioni-salvate) SALVATE=1; shift ;;
    --stato) STATO="${2:-}"; shift 2 ;;
    *) die "Opzione sconosciuta: $1" ;;
  esac
done
if [ -n "$SALVATE" ]; then
  while IFS= read -r l; do [ -e "$l" ] && ESCLUDI+=("$l"); done < "$SALVA_ESCL" 2>/dev/null || true
elif [ ${#ESCLUDI[@]} -gt 0 ]; then
  mkdir -p "$(dirname "$SALVA_ESCL")"; printf '%s\n' "${ESCLUDI[@]}" > "$SALVA_ESCL"
fi
# Sistema protetto (overlayroot attivo): si copia il sistema "vero" sotto lo strato in RAM.
SRC=/
if findmnt -no TARGET /media/root-ro >/dev/null 2>&1; then SRC=/media/root-ro/; fi
# Sempre fuori: compilazioni del core (si rifanno o arrivano da GitHub) e cache.
for d in "$KIOSK_HOME"/navigate-core/core/target "$KIOSK_HOME"/.cache /root/.cache; do
  [ -e "$d" ] && ESCLUDI+=("$d")
done
if [ -z "$IMG" ]; then
  [ -b "$DEV" ] || die "$DEV non è un disco."
  [ "$(lsblk -dno TYPE "$DEV")" = disk ] || die "Indica il disco intero (es. /dev/sda), non una partizione."
  [ "$DEV" != "$ROOTDISK" ] || die "$DEV è il disco da cui sta girando il Pi!"
  [ "$(lsblk -dno TRAN "$DEV")" = usb ] || die "$DEV non è un disco USB: per sicurezza copio solo su dischi USB."
  SIZE=$(( $(blockdev --getsize64 "$DEV") ))
  [ "$SIZE" -ge $((15 * 1024 ** 3)) ] || die "$DEV è troppo piccolo (servono almeno 16 GB)."
fi

# --- Cosa va nella partizione dati ----------------------------------------------------------
# Percorsi veri (senza collegamenti), solo quelli che esistono.
CANDIDATI=(/var/lib/private/navigate /var/lib/navigate /var/lib/navigate-app /var/lib/navigate-vision
  /etc/navigate /var/lib/tailscale /var/lib/bluetooth "$KIOSK_HOME/.config/navigate-kiosk")
PERSIST=()
for p in "${CANDIDATI[@]}"; do
  [ -e "$p" ] || continue
  r="$(realpath "$p")"
  case " ${PERSIST[*]:-} " in *" $r "*) continue ;; esac
  # niente percorsi uno dentro l'altro
  skip=0; for q in "${PERSIST[@]:-}"; do [ -n "$q" ] && case "$r/" in "$q"/*) skip=1 ;; esac; done
  [ $skip -eq 0 ] && PERSIST+=("$r")
done

# --- Controlli prima di cancellare -----------------------------------------------------------
command -v rsync >/dev/null || apt-get install -y rsync
command -v sfdisk >/dev/null || die "Manca sfdisk (pacchetto fdisk)."
command -v mkfs.vfat >/dev/null || apt-get install -y dosfstools
say "Calcolo lo spazio"
USED_ROOT=$(( $(df -B1 --output=used "$SRC" | tail -1) ))
USED_DATA=0
# Spazio vero occupato sul disco (non la somma delle dimensioni: migliaia di tasselli piccoli
# occupano molto di più) e senza fermarsi ai confini di -x (dati in sottocartelle montate).
for p in "${PERSIST[@]}"; do USED_DATA=$(( USED_DATA + $(du -sB1 "$p" | cut -f1) )); done
USED_ESCL=0
for p in "${ESCLUDI[@]:-}"; do [ -n "$p" ] && USED_ESCL=$(( USED_ESCL + $(du -sxb "$p" | cut -f1) )); done
GB=$((1024 ** 3))
# Con la sola lettura attiva i dati stanno già in /data, non nel sistema.
if [ "$SRC" = / ]; then SYS=$(( USED_ROOT - USED_DATA - USED_ESCL )); else SYS=$(( USED_ROOT - USED_ESCL )); fi
ROOT_GB=$(( SYS * 13 / 10 / GB + 4 ))   # 30% di margine + 4 GB
[ "$ROOT_GB" -lt 12 ] && ROOT_GB=12
if [ -n "$IMG" ]; then
  # Immagine piccola quanto basta: la partizione dati si allarga alla prima accensione.
  DATA_GB=$(( USED_DATA * 15 / 10 / GB + 4 ))
  SIZE=$(( (ROOT_GB + DATA_GB + 1) * GB ))
  [ "$SIZE" -le $((57 * GB)) ] || die "L'immagine verrebbe $((SIZE / GB)) GB: non entra in una SD da 64 GB. Escludi altre cartelle con --escludi."
  FREE=$(( $(df -B1 --output=avail "$(dirname "$IMG")" | tail -1) ))
  [ "$FREE" -gt $(( (SYS + USED_DATA) * 16 / 10 )) ] || die "Poco spazio libero in $(dirname "$IMG") per creare l'immagine."
  echo "Immagine: $IMG  (scheda da almeno 64 GB)"
else
  DATA_GB=$(( SIZE / GB - ROOT_GB - 1 ))
  [ "$DATA_GB" -gt $(( USED_DATA * 3 / 2 / GB + 2 )) ] || die "La scheda è troppo piccola: sistema $ROOT_GB GB + dati $((USED_DATA / GB)) GB."
  echo "Scheda nuova: $DEV  $(lsblk -dno SIZE,MODEL "$DEV")"
fi
echo "  sistema  $ROOT_GB GB  (da copiare: $(( SYS / GB )) GB; lasciati fuori: $(( USED_ESCL / GB )) GB)"
echo "  dati     ~$DATA_GB GB  (in uso adesso: $(( USED_DATA / 1024 ** 2 )) MB)"
echo "  nella partizione dati:"; printf '    %s\n' "${PERSIST[@]}"
echo
if [ -n "$SI" ]; then
  :
elif [ -z "$IMG" ]; then
  echo "TUTTO quello che c'è su $DEV verrà cancellato. La SD di adesso non si tocca."
  read -r -p "Per continuare scrivi il nome del disco ($(basename "$DEV")): " ok
  [ "$ok" = "$(basename "$DEV")" ] || die "Annullato."
else
  echo "Ci vuole circa un'ora. Il Pi resta usabile, ma per qualche minuto il core si ferma (copia dei dati)."
  read -r -p "Continuo? (si/no) " ok
  [ "$ok" = si ] || die "Annullato."
fi

# --- 1. Sistema di partenza pronto per la sola lettura ---------------------------------------
say "Preparo questo sistema (overlayroot, aggiornamenti, manutenzione)"
if ! dpkg -s overlayroot >/dev/null 2>&1; then
  [ "$SRC" = / ] || die "Manca overlayroot: passa in manutenzione (navigate-manutenzione on)."
  apt-get install -y overlayroot   # da solo non cambia niente: serve il parametro in cmdline.txt
fi
ls /boot/firmware/initramfs* >/dev/null 2>&1 || die "Manca l'initramfs in /boot/firmware: serve per la sola lettura."
install -m 755 "$HERE/navigate-manutenzione.sh" /usr/local/sbin/navigate-manutenzione
install -m 755 "$HERE/navigate-aggiorna.sh" /usr/local/sbin/navigate-aggiorna
/usr/local/sbin/navigate-aggiorna --prepara >/dev/null 2>&1 || true

# --- 2. Partizioni ---------------------------------------------------------------------------
if [ -n "$IMG" ]; then
  RAW="${IMG%.gz}"
  rm -f "$RAW"; truncate -s "$SIZE" "$RAW"
  DEV="$(losetup -fP --show "$RAW")"
fi
say "Partizioni su $DEV"
P() { if [[ "$DEV" =~ [0-9]$ ]]; then echo "${DEV}p$1"; else echo "$DEV$1"; fi; }
# Il desktop può montare da solo le partizioni del disco appena collegato (o appena create).
smonta() { for m in $(lsblk -lno MOUNTPOINT "$DEV" | grep -v '^$' || true); do umount "$m"; done; }
smonta
# Via anche le firme delle vecchie partizioni, poi la tabella nuova.
for q in $(lsblk -lnpo NAME,TYPE "$DEV" | awk '$2=="part"{print $1}'); do wipefs -aq "$q" || true; done
wipefs -aq "$DEV"
# Inizi scritti per esteso (settori da 512 byte): senza, sfdisk mette la terza partizione nel
# buco libero prima della prima (3 MB) invece che dopo il sistema.
[ "$(blockdev --getss "$DEV")" = 512 ] || die "$DEV usa settori da $(blockdev --getss "$DEV") byte: non previsto."
P2=$(( 8192 + 1048576 )); P3=$(( P2 + ROOT_GB * 2097152 ))
sfdisk --quiet --wipe always --wipe-partitions always "$DEV" <<EOF
label: dos
start=8192, size=1048576, type=c
start=$P2, size=$(( ROOT_GB * 2097152 )), type=83
start=$P3, type=83
EOF
# Il kernel deve vedere le partizioni nuove, non quelle di prima.
for _ in 1 2 3 4 5; do
  udevadm settle; smonta
  blockdev --rereadpt "$DEV" 2>/dev/null && break
  partx -u "$DEV" 2>/dev/null && break
  sleep 2
done
udevadm settle; sleep 1; smonta
ATTESO=$(( (SIZE - ROOT_GB * GB) / GB - 2 ))
VISTO=$(( $(lsblk -bdno SIZE "$(P 3)" 2>/dev/null || echo 0) / GB ))
[ "$VISTO" -ge "$ATTESO" ] || die "Il sistema vede ancora le vecchie partizioni di $DEV (dati: $VISTO GB invece di ~$ATTESO). Stacca e riattacca il disco e rilancia."
mkfs.vfat -F 32 -n bootfs "$(P 1)" >/dev/null
mkfs.ext4 -q -F -L rootfs "$(P 2)"
mkfs.ext4 -q -F -m 1 -i 8192 -L navdata "$(P 3)"   # molti file piccoli (tasselli)
PTUUID="$(sfdisk --disk-id "$DEV" | sed 's/^0x//')"
[[ "$PTUUID" =~ ^[0-9a-f]{8}$ ]] || die "Identificativo del disco strano: $PTUUID"

T="$(mktemp -d /tmp/nuova-sd.XXXX)"
mount "$(P 2)" "$T"
mkdir -p "$T/boot/firmware" "$T/data"
mount "$(P 1)" "$T/boot/firmware"
mount "$(P 3)" "$T/data"
FERMATI=()
pulisci() {
  for s in "${FERMATI[@]:-}"; do [ -n "$s" ] && systemctl start "$s"; done; FERMATI=()
  sync; umount -R "$T" 2>/dev/null || true; rmdir "$T" 2>/dev/null || true
  [ -n "$IMG" ] && losetup -d "$DEV" 2>/dev/null || true
  # immagine a metà: via, occupa decine di GB
  [ -n "$IMG" ] && [ -z "${TIENI_RAW:-}" ] && rm -f "${IMG%.gz}" || true
}
trap pulisci EXIT
LIBERO=$(( $(df -B1 --output=avail "$T/data" | tail -1) ))
[ "$LIBERO" -gt $(( USED_DATA * 11 / 10 )) ] || die "Partizione dati troppo piccola: $((LIBERO / 1024 ** 2)) MB liberi, servono $((USED_DATA / 1024 ** 2)) MB."

# --- 3. Sistema ------------------------------------------------------------------------------
say "Copia del sistema (qualche minuto)"
EXCL=(--exclude=/proc/* --exclude=/sys/* --exclude=/dev/* --exclude=/run/* --exclude=/tmp/*
  --exclude=/mnt/* --exclude=/media/* --exclude=/lost+found --exclude=/boot/firmware/*
  --exclude=/data/* --exclude=/var/swap --exclude=/var/tmp/* --exclude=/var/cache/apt/*)
for p in "${PERSIST[@]}"; do EXCL+=("--exclude=$p/*"); done
for p in "${ESCLUDI[@]:-}"; do [ -n "$p" ] && EXCL+=("--exclude=$p"); done
[ -n "$IMG" ] && EXCL+=("--exclude=$RAW" "--exclude=$IMG")
# 24 = file spariti durante la copia (registri, file temporanei): normale a sistema acceso.
rsync -aHAXx --numeric-ids --info=progress2 "${EXCL[@]}" "$SRC" "$T/" || [ $? -eq 24 ]
rsync -rt --modify-window=2 /boot/firmware/ "$T/boot/firmware/"

# --- 4. Dati (con i servizi fermi, così sono coerenti) ---------------------------------------
say "Copia dei dati di Navigate"
# Dal Setup Navigate resta acceso: i suoi file si scrivono sempre interi (temporaneo + rinomina).
[ -n "$A_CALDO" ] || for s in navigate-core navigate-vision tailscaled; do
  systemctl is-active -q "$s" && { systemctl stop "$s"; FERMATI+=("$s"); }
done
for p in "${PERSIST[@]}"; do
  mkdir -p "$T/data/persist$p"
  rsync -aHAX --numeric-ids "$p/" "$T/data/persist$p/" || [ $? -eq 24 ]
  mkdir -p "$T$p"
done
for s in "${FERMATI[@]:-}"; do [ -n "$s" ] && systemctl start "$s"; done
mkdir -p "$T/data/persist/var/log/journal" "$T/var/log/journal"

# --- 5. Avvio della scheda nuova -------------------------------------------------------------
say "Configurazione della scheda nuova"
# cmdline.txt: root sulla nuova partizione, sola lettura attiva, niente ridimensionamento.
C="$T/boot/firmware/cmdline.txt"
sed -i -E "s#root=[^ ]+#root=PARTUUID=$PTUUID-02#; s# init=/usr/lib/raspberrypi-sys-mods/firstboot##; s# *overlayroot=[^ ]*##" "$C"
sed -i "1s/\$/ overlayroot=tmpfs:recurse=0/" "$C"

F="$T/etc/fstab"
cp "$F" "$F.prima-di-navigate"
awk '$2!="/" && $2!="/boot/firmware" && $2!="/data" && $0!~/navigate: dati/' "$F.prima-di-navigate" > "$F"
{
  echo "PARTUUID=$PTUUID-01  /boot/firmware  vfat  defaults,ro,noatime  0  2"
  echo "PARTUUID=$PTUUID-02  /               ext4  defaults,noatime  0  1"
  echo "PARTUUID=$PTUUID-03  /data           ext4  defaults,noatime,commit=5  0  2"
  echo "# navigate: dati sempre scrivibili, collegati al loro posto"
  for p in "${PERSIST[@]}" /var/log/journal; do
    echo "/data/persist$p  $p  none  bind,x-systemd.requires-mounts-for=/data  0  0  # navigate: dati"
  done
} >> "$F"

# Registro di sistema nella partizione dati (per capire cosa è successo dopo un blackout).
mkdir -p "$T/etc/systemd/journald.conf.d"
printf '[Journal]\nStorage=persistent\nSystemMaxUse=150M\n' > "$T/etc/systemd/journald.conf.d/navigate.conf"
# Niente file di swap sul sistema in sola lettura: solo zram (in RAM).
ln -sf /dev/null "$T/etc/systemd/system/dphys-swapfile.service"     # Bookworm
if [ -d "$T/etc/rpi" ] || [ -e "$T/usr/lib/systemd/system/rpi-swap.service" ] || ls "$T"/usr/lib/systemd/system/rpi-*swap* >/dev/null 2>&1; then
  mkdir -p "$T/etc/rpi/swap.conf.d"                               # Trixie (rpi-swap)
  printf '[Main]\nMechanism=zram\n' > "$T/etc/rpi/swap.conf.d/60-navigate-zram.conf"
fi
# cloud-init serve solo al primo avvio di un'immagine nuova.
[ -d "$T/etc/cloud" ] && touch "$T/etc/cloud/cloud-init.disabled"
# fsck sistemi da solo gli errori all'avvio, senza fermarsi a chiedere.
grep -q 'fsck.repair' "$C" || sed -i '1s/$/ fsck.repair=yes/' "$C"

# Immagine: alla prima accensione la partizione dati si allarga a tutta la scheda.
if [ -n "$IMG" ]; then
  install -m 755 "$HERE/navigate-espandi-dati.sh" "$T/usr/local/sbin/navigate-espandi-dati"
  install -m 644 "$HERE/navigate-espandi-dati.service" "$T/etc/systemd/system/"
  mkdir -p "$T/etc/systemd/system/multi-user.target.wants"
  ln -sf /etc/systemd/system/navigate-espandi-dati.service "$T/etc/systemd/system/multi-user.target.wants/"
  touch "$T/data/.espandi"
fi

[ "$(wc -l < "$C")" -le 1 ] || die "cmdline.txt della scheda nuova non è più una sola riga"
echo "cmdline.txt: $(cat "$C")"
sync

if [ -n "$IMG" ]; then
  TIENI_RAW=1; pulisci; trap - EXIT
  say "Compressione dell'immagine"
  command -v pigz >/dev/null || apt-get install -y pigz >/dev/null 2>&1 || true
  if command -v pigz >/dev/null; then pigz -1 -c "$RAW" > "$IMG.tmp"; else gzip -1 -c "$RAW" > "$IMG.tmp"; fi
  mv "$IMG.tmp" "$IMG"; rm -f "$RAW"
  chown "$KIOSK_USER": "$IMG" 2>/dev/null || true
  say "Fatto"
  cat <<MSG
Immagine pronta: $IMG  ($(du -h "$IMG" | cut -f1))
  1. copiala sull'iMac, ad esempio dal Terminale dell'iMac:
       scp $KIOSK_USER@$(hostname):$IMG ~/Desktop/
  2. Raspberry Pi Imager → Scegli sistema operativo → Usa file personalizzato → il file .img.gz
     → scegli la microSD → NON usare le "personalizzazioni" (nome, Wi-Fi…: sono già dentro) → Scrivi
  3. spegni il Pi (sudo poweroff), metti la SD nuova, riaccendi: al primo avvio la parte dati
     si allarga da sola. La SD di adesso tienila come scorta.
MSG
  exit 0
fi
say "Fatto"
stato fatto "Copia di scorta pronta su $DEV ($(date '+%d/%m %H:%M'))"
cat <<MSG
La scheda nuova è pronta. Adesso:
  1. sudo poweroff
  2. togli la SD di adesso (tienila da parte: è la scorta) e metti quella nuova nello slot;
     se hai copiato su un disco USB (SSD o disco fisso), lascialo collegato e togli solo la SD:
     senza SD il Pi 5 parte da solo dal disco USB
  3. riaccendi: Navigate parte come prima, ma il sistema è protetto
Controllo dopo l'avvio:   navigate-manutenzione stato    e    df -h /data
Per installare o cambiare il sistema:  sudo navigate-manutenzione on --riavvia
MSG
