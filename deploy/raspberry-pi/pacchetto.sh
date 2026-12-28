#!/usr/bin/env bash
# Prepara il pacchetto di aggiornamento di Navigate Core Major (core già compilato + interfaccia):
#   navigate-core-arm64.tar.gz  e  navigate-core-arm64.tar.gz.sha256
# Lo usa GitHub (CI) per le versioni da scaricare; sul Pi lo installa navigate-aggiorna.sh.
# Uso:  pacchetto.sh <binario navigate-core> <cartella di uscita>
set -euo pipefail
BIN="$1"; OUT="$2"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$HERE/../.." && pwd)"
COMMIT="$(git -C "$REPO" rev-parse --short=7 HEAD)"
DATE="$(git -C "$REPO" log -1 --format=%cI)"
STAGE="$(mktemp -d)/navigate-core"
mkdir -p "$STAGE/bin" "$OUT"
install -m 755 "$BIN" "$STAGE/bin/navigate-core"
cp -r "$REPO/ui" "$STAGE/ui"
# riconoscimento oggetti (servizio navigate-vision, parte da /opt/navigate-core/vision)
install -D -m 644 "$REPO/vision/navigate_vision.py" "$STAGE/vision/navigate_vision.py"
# "installed" lo riscrive l'aggiornamento sul Pi con la data vera dell'installazione.
printf '{"commit":"%s","commitDate":"%s","installed":"","localChanges":false}\n' "$COMMIT" "$DATE" > "$STAGE/ui/version.json"
install -m 644 "$REPO/core/core.example.toml" "$STAGE/core.example.toml"
install -m 755 "$HERE/navigate-kiosk.sh" "$STAGE/navigate-kiosk.sh"
# lo script di aggiornamento viaggia con la versione e si aggiorna da solo
install -m 755 "$HERE/navigate-aggiorna.sh" "$STAGE/navigate-aggiorna.sh"
# copia di scorta su SD (Setup → Sistema): lo script e quello che mette sulla scheda nuova
install -d "$STAGE/copia"
install -m 755 -t "$STAGE/copia" "$HERE/copia-su-sd.sh" "$HERE/navigate-manutenzione.sh" \
  "$HERE/navigate-aggiorna.sh" "$HERE/navigate-espandi-dati.sh"
install -m 644 "$HERE/navigate-espandi-dati.service" "$STAGE/copia/"
# configurazione di fabbrica (Setup del primo avvio, senza account né segreti)
[ -f "$REPO/deploy/fabbrica/setup.json" ] && install -D -m 644 "$REPO/deploy/fabbrica/setup.json" "$STAGE/fabbrica/setup.json"
echo "$COMMIT" > "$STAGE/VERSION"
tar -C "$(dirname "$STAGE")" --owner=0 --group=0 -czf "$OUT/navigate-core-arm64.tar.gz" navigate-core
( cd "$OUT" && sha256sum navigate-core-arm64.tar.gz > navigate-core-arm64.tar.gz.sha256 )
echo "Pacchetto $COMMIT pronto in $OUT"
