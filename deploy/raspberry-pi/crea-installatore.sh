#!/usr/bin/env bash
# Prepara l'installatore di Navigate Core Major per un Raspberry Pi 5 nuovo, senza compilare:
#   navigate-core-pi.tar.gz  (+ .sha256)
# Dentro: core già compilato (bin/), interfaccia, script di installazione, configurazione di
# fabbrica. Chi lo riceve:
#   tar xzf navigate-core-pi.tar.gz && cd navigate-core-pi && ./deploy/raspberry-pi/install.sh
# Senza codice di attivazione Navigate Core Major resta in dimostrazione.
# Uso:  crea-installatore.sh <binario navigate-core arm64> <cartella di uscita> [binario x86_64]
# Il terzo, facoltativo, è il core per PC/server (es. il server demo): install.sh lo sceglie da
# solo su x86_64. Compilarlo con una glibc vecchia così parte anche su Ubuntu 20.04/22.04:
#   cargo zigbuild --release --locked --target x86_64-unknown-linux-gnu.2.31   (in core/)
set -euo pipefail
BIN="$1"; OUT="$2"; BIN_X86="${3:-}"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$HERE/../.." && pwd)"
ST="$(mktemp -d)/navigate-core-pi"
mkdir -p "$ST/bin" "$ST/core" "$ST/deploy" "$ST/vision" "$OUT"
install -m 755 "$BIN" "$ST/bin/navigate-core"
[ -n "$BIN_X86" ] && install -m 755 "$BIN_X86" "$ST/bin/navigate-core-x86_64"
cp -r "$REPO/ui" "$ST/ui"
cp -r "$REPO/deploy/raspberry-pi" "$ST/deploy/raspberry-pi"
[ -d "$REPO/deploy/fabbrica" ] && cp -r "$REPO/deploy/fabbrica" "$ST/deploy/fabbrica"
install -m 644 "$REPO/core/core.example.toml" "$ST/core/core.example.toml"
install -m 644 "$REPO/vision/navigate_vision.py" "$ST/vision/navigate_vision.py"
COMMIT="$(git -C "$REPO" rev-parse --short=7 HEAD 2>/dev/null || echo '?')"
echo "$COMMIT" > "$ST/VERSION"
cat > "$ST/LEGGIMI.txt" <<TXT
Navigate Core Major $COMMIT per Raspberry Pi 5 (Raspberry Pi OS Bookworm con desktop, 64 bit).

  cd navigate-core-pi
  ./deploy/raspberry-pi/install.sh
  ./deploy/raspberry-pi/scarica-mappa.py --zona 45.40,13.05,45.85,13.95   (mappa del Golfo di Trieste)
  sudo reboot

Al riavvio si apre Navigate Core Major a schermo intero, in modalità dimostrazione.
TXT
[ -n "$BIN_X86" ] && cat >> "$ST/LEGGIMI.txt" <<TXT

Su un PC o server Linux x86_64 (Ubuntu 20.04 o più nuovo) basta install.sh: usa da solo il core
per PC. Per aggiornare: riscaricare questo pacchetto, scompattarlo e rilanciare install.sh
(le impostazioni restano).
TXT
tar -C "$(dirname "$ST")" --owner=0 --group=0 -czf "$OUT/navigate-core-pi.tar.gz" navigate-core-pi
( cd "$OUT" && sha256sum navigate-core-pi.tar.gz > navigate-core-pi.tar.gz.sha256 )
echo "Installatore $COMMIT pronto in $OUT"
