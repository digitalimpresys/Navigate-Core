#!/usr/bin/env bash
# Aggiornamento di Navigate Core senza compilare sul Pi (fase 7).
#
#   sudo navigate-aggiorna.sh                 ultima versione del canale in uso (all'inizio main)
#   sudo navigate-aggiorna.sh --ramo NOME     ultima versione di un ramo (prove); il ramo diventa
#                                             il canale per i prossimi aggiornamenti (anche dal Setup)
#   sudo navigate-aggiorna.sh --versione v0.2.0
#   sudo navigate-aggiorna.sh --file /media/gianni/USB/navigate-core-arm64.tar.gz
#                                             da chiavetta (serve anche il .sha256 accanto)
#   sudo navigate-aggiorna.sh --controlla     dice solo se c'è una versione nuova
#   sudo navigate-aggiorna.sh --indietro      torna alla versione di prima
#   sudo navigate-aggiorna.sh --avvio         (lo usa systemd all'accensione: vedi sotto)
#   navigate-aggiorna.sh --richiesta FILE     (lo usa systemd quando si tocca un pulsante in
#                                             Setup → Sistema: riga "<azione> [ramo]")
#
# Le versioni stanno in $APP/versioni/<commit>; /opt/navigate-core punta a quella in uso
# ($APP/attuale). Il cambio è una rinomina: o vale la vecchia o la nuova, mai metà.
# Dopo il cambio si riavvia il core e si aspetta che risponda con la versione nuova: se entro
# $ATTESA secondi non succede, si torna da soli alla versione di prima. Se manca la corrente
# proprio durante la prova, all'accensione (--avvio) si torna alla versione di prima.
#
# Lo stato dell'ultimo aggiornamento è in $STATO (JSON), letto dal Setup.

set -euo pipefail

REPO_GH="${NAVIGATE_REPO:-digitalimpresys/navigate-core}"
APP="${NAVIGATE_APP:-/var/lib/navigate-app}"
PREFIX="${NAVIGATE_PREFIX:-/opt/navigate-core}"
PORT="${NAVIGATE_PORT:-8080}"
ATTESA="${NAVIGATE_ATTESA:-60}"
STATO="$APP/stato.json"
PROVA="$APP/in-prova"         # c'è solo mentre si prova una versione nuova
TENERE=3                      # versioni vecchie da tenere

die() { stato errore "$*"; echo "ERRORE: $*" >&2; exit 1; }
say() { echo "==> $*"; }
json_str() { python3 -c 'import json,sys; print(json.dumps(sys.argv[1]))' "$1"; }
stato() { # stato <fase> <messaggio> [versione]
  mkdir -p "$APP"
  printf '{"fase":"%s","messaggio":%s,"versione":"%s","quando":"%s"}\n' \
    "$1" "$(json_str "$2")" "${3:-}" "$(date -Iseconds)" > "$STATO.tmp"
  mv -f "$STATO.tmp" "$STATO"
}
versione_di() { cat "$1/VERSION" 2>/dev/null || python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("commit","?"))' "$1/ui/version.json" 2>/dev/null || echo '?'; }
in_uso() { [ -L "$APP/attuale" ] && basename "$(readlink "$APP/attuale")" || echo ''; }
# Punta un collegamento in modo atomico (ln + rinomina) e lo scrive su disco.
punta() { ln -sfn "$2" "$1.nuovo" && mv -Tf "$1.nuovo" "$1" && sync -f "$APP"; }

[ "$(id -u)" -eq 0 ] || [ -n "${NAVIGATE_PROVA:-}" ] || { echo "Serve sudo: sudo $0 $*" >&2; exit 1; }
mkdir -p "$APP/versioni"
exec 8>"$APP/.lock"
flock -n 8 || { echo "Un aggiornamento è già in corso." >&2; exit 1; }

# --- Prima volta: la copia installata da install.sh diventa la prima versione ------------
prepara() {
  if [ -L "$PREFIX" ]; then return; fi
  if [ -d "$PREFIX" ]; then
    local v; v="$(versione_di "$PREFIX")"; [ "$v" = '?' ] && v=installata
    say "Prima volta: la versione installata ($v) passa in $APP/versioni/$v"
    rm -rf "$APP/versioni/$v"
    cp -a "$PREFIX" "$APP/versioni/$v"
    punta "$APP/attuale" "versioni/$v"
    mv "$PREFIX" "$PREFIX.vecchia" && ln -s "$APP/attuale" "$PREFIX" && rm -rf "$PREFIX.vecchia"
  else
    ln -s "$APP/attuale" "$PREFIX"
  fi
  # navigate-aggiorna.sh resta raggiungibile anche dopo i cambi di versione
  install -m 755 "${BASH_SOURCE[0]}" /usr/local/sbin/navigate-aggiorna 2>/dev/null || true
}

servito() { curl -fs --max-time 3 "http://127.0.0.1:$PORT/version.json" 2>/dev/null \
  | python3 -c 'import json,sys; print(json.load(sys.stdin).get("commit",""))' 2>/dev/null || true; }

riavvia_kiosk() {
  # Le pagine si ricaricano da sole quando cambia version.json (ui/js/version-watch.js), sul Pi
  # e sui tablet: qui non serve chiudere Chromium.
  :
}

# Prova la versione $1 (già in versioni/): cambio, riavvio, attesa; se va male torna a $2.
prova() {
  local nuova="$1" vecchia="$2"
  echo "$vecchia" > "$PROVA.tmp" && mv -f "$PROVA.tmp" "$PROVA" && sync -f "$APP"
  punta "$APP/attuale" "versioni/$nuova"
  stato prova "Prova della versione $nuova" "$nuova"
  say "Riavvio del core con la versione $nuova (attesa massima $ATTESA s)"
  systemctl restart navigate-core.service || true
  # versione che l'interfaccia deve mostrare (le copie "locale-…" hanno il commit puro)
  local attesa; attesa="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("commit",""))' "$APP/versioni/$nuova/ui/version.json" 2>/dev/null || echo "$nuova")"
  local t=0
  while [ "$t" -lt "$ATTESA" ]; do
    if [ "$(servito)" = "$attesa" ] && systemctl is-active -q navigate-core.service; then
      rm -f "$PROVA"; sync -f "$APP"
      [ -n "$vecchia" ] && punta "$APP/precedente" "versioni/$vecchia"
      stato fatto "Versione $nuova installata" "$nuova"
      # lo script di aggiornamento della versione nuova prende il posto di questo
      [ -f "$APP/versioni/$nuova/navigate-aggiorna.sh" ] \
        && install -m 755 "$APP/versioni/$nuova/navigate-aggiorna.sh" /usr/local/sbin/navigate-aggiorna 2>/dev/null || true
      say "Fatto: Navigate Core $nuova è in uso."
      riavvia_kiosk
      return 0
    fi
    sleep 2; t=$((t + 2))
  done
  say "La versione $nuova non risponde: torno alla $vecchia"
  if [ -n "$vecchia" ]; then
    punta "$APP/attuale" "versioni/$vecchia"
    systemctl restart navigate-core.service || true
  fi
  rm -f "$PROVA"; sync -f "$APP"
  stato errore "La versione $nuova non partiva: rimessa la $vecchia" "$vecchia"
  riavvia_kiosk
  return 1
}

pulisci() {
  local tieni_a tieni_b; tieni_a="$(in_uso)"
  tieni_b="$([ -L "$APP/precedente" ] && basename "$(readlink "$APP/precedente")" || true)"
  # dalla più vecchia; si tengono attuale, precedente e le ultime $TENERE
  ls -1t "$APP/versioni" | tail -n +$((TENERE + 1)) | while read -r v; do
    [ "$v" = "$tieni_a" ] || [ "$v" = "$tieni_b" ] || rm -rf "${APP:?}/versioni/$v"
  done
  rm -rf "$APP"/versioni/*.parziale "$APP"/scarico
}

# --- Opzioni -------------------------------------------------------------------------------
# Canale: da dove arrivano gli aggiornamenti senza --ramo/--versione (ultimo scelto).
CANALE="$APP/canale"
TAG="$(cat "$CANALE" 2>/dev/null || true)"; [[ "$TAG" =~ ^[A-Za-z0-9._-]{1,90}$ ]] || TAG=navigate-main
SORGENTE=rete; FILE=''; AZIONE=installa; SCELTO=
# Richiesta dal Setup: si legge e si cancella subito; azione e ramo si controllano qui.
if [ "${1:-}" = --richiesta ]; then
  RICH="${2:-}"; riga="$(head -c 200 "$RICH" 2>/dev/null | head -n1 || true)"; rm -f "$RICH"
  read -r az ramo _ <<< "$riga" || true
  [[ "${ramo:-}" =~ ^[A-Za-z0-9._/-]{1,80}$ ]] && [[ "$ramo" != -* ]] && [[ "$ramo" != *..* ]] || ramo=''
  SCELTA=()
  if [ -n "$ramo" ]; then
    # i tag di versione (v0.2.0) non hanno il prefisso navigate-
    if [[ "$ramo" =~ ^v[0-9] ]]; then SCELTA=(--versione "$ramo"); else SCELTA=(--ramo "$ramo"); fi
  fi
  case "${az:-}" in
    controlla) set -- "${SCELTA[@]}" --controlla ;;
    installa) set -- "${SCELTA[@]}" ;;
    indietro) set -- --indietro ;;
    *) die "Richiesta sconosciuta dal Setup: $riga" ;;
  esac
fi
while [ $# -gt 0 ]; do
  case "$1" in
    --ramo) TAG="navigate-${2//\//-}"; SCELTO=1; shift ;;
    --versione) TAG="$2"; SCELTO=1; shift ;;
    --file) SORGENTE="file"; FILE="$2"; shift ;;
    --controlla) AZIONE=controlla ;;
    --indietro) AZIONE=indietro ;;
    --avvio) AZIONE=avvio ;;
    --prepara) AZIONE=prepara ;;
    -h|--help) sed -n '2,20p' "$0"; exit 0 ;;
    *) echo "Opzione sconosciuta: $1" >&2; exit 2 ;;
  esac
  shift
done

# All'accensione: se un aggiornamento era a metà della prova (blackout), torna indietro.
if [ "$AZIONE" = avvio ]; then
  if [ -f "$PROVA" ]; then
    v="$(cat "$PROVA")"
    if [ -n "$v" ] && [ -d "$APP/versioni/$v" ]; then
      punta "$APP/attuale" "versioni/$v"
      stato errore "Corrente mancata durante la prova di una versione nuova: rimessa la $v" "$v"
    fi
    rm -f "$PROVA"; sync -f "$APP"
  fi
  exit 0
fi

prepara
[ "$AZIONE" = prepara ] && { echo "Versioni pronte in $APP (in uso: $(in_uso))."; exit 0; }

if [ "$AZIONE" = indietro ]; then
  [ -L "$APP/precedente" ] || die "Non c'è una versione precedente."
  v="$(basename "$(readlink "$APP/precedente")")"
  prova "$v" "$(in_uso)"
  exit $?
fi

# --- Scarica (o prende dalla chiavetta) e controlla ----------------------------------------
DL="$APP/scarico"; rm -rf "$DL"; mkdir -p "$DL"
if [ "$SORGENTE" = file ]; then
  [ -f "$FILE" ] || die "File non trovato: $FILE"
  [ -f "$FILE.sha256" ] || die "Manca $FILE.sha256 accanto al pacchetto."
  cp "$FILE" "$DL/navigate-core-arm64.tar.gz"
  cp "$FILE.sha256" "$DL/navigate-core-arm64.tar.gz.sha256"
else
  URL="https://github.com/$REPO_GH/releases/download/$TAG"
  stato scarico "Scarico la versione da $TAG"
  say "Scarico da $URL"
  curl -fsSL --retry 3 --max-time 30 -o "$DL/navigate-core-arm64.tar.gz.sha256" "$URL/navigate-core-arm64.tar.gz.sha256" \
    || die "Non riesco a scaricare $TAG da GitHub (manca Internet, o quella versione non esiste)."
  if [ "$AZIONE" = controlla ]; then
    # Il pacchetto non si scarica: basta confrontare con quello installato.
    if [ -f "$APP/attuale/.sha256" ] && [ "$(cut -d' ' -f1 "$APP/attuale/.sha256")" = "$(cut -d' ' -f1 "$DL/navigate-core-arm64.tar.gz.sha256")" ]; then
      stato aggiornato "Nessuna versione nuova" "$(in_uso)"; echo "Nessuna versione nuova."
    else
      stato disponibile "C'è una versione nuova su $TAG" "$(in_uso)"; echo "C'è una versione nuova."
    fi
    rm -rf "$DL"; exit 0
  fi
  curl -fSL --retry 3 --max-time 600 -o "$DL/navigate-core-arm64.tar.gz" "$URL/navigate-core-arm64.tar.gz" \
    || die "Download interrotto."
fi
( cd "$DL" && sha256sum -c --quiet navigate-core-arm64.tar.gz.sha256 ) || die "Il pacchetto è rovinato (controllo sha256 sbagliato)."

tar -C "$DL" -xzf "$DL/navigate-core-arm64.tar.gz" || die "Il pacchetto non si apre."
NUOVA="$(versione_di "$DL/navigate-core")"
[ "$NUOVA" != '?' ] && [ -x "$DL/navigate-core/bin/navigate-core" ] || die "Il pacchetto non contiene Navigate Core."
"$DL/navigate-core/bin/navigate-core" --help >/dev/null 2>&1 || die "Il core del pacchetto non parte su questo Pi."
VECCHIA="$(in_uso)"
if [ "$NUOVA" = "$VECCHIA" ]; then
  [ -n "$SCELTO" ] && [ "$SORGENTE" = rete ] && echo "$TAG" > "$CANALE"
  stato aggiornato "La versione $NUOVA è già in uso" "$NUOVA"
  echo "La versione $NUOVA è già in uso."; rm -rf "$DL"; exit 0
fi

sed -i "s/\"installed\":\"[^\"]*\"/\"installed\":\"$(date -Iseconds)\"/" "$DL/navigate-core/ui/version.json"
cp "$DL/navigate-core-arm64.tar.gz.sha256" "$DL/navigate-core/.sha256"
rm -rf "$APP/versioni/$NUOVA" "$APP/versioni/$NUOVA.parziale"
mv "$DL/navigate-core" "$APP/versioni/$NUOVA.parziale"
sync -f "$APP"
mv "$APP/versioni/$NUOVA.parziale" "$APP/versioni/$NUOVA"
sync -f "$APP"

rc=0
prova "$NUOVA" "$VECCHIA" || rc=1
# Il canale scelto a mano diventa quello dei prossimi aggiornamenti.
[ $rc -eq 0 ] && [ -n "$SCELTO" ] && [ "$SORGENTE" = rete ] && { echo "$TAG" > "$CANALE"; sync -f "$APP"; }
pulisci
exit $rc
