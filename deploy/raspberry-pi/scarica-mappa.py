#!/usr/bin/env python3
"""Scarica la mappa vettoriale per l'uso senza internet: un solo file .pmtiles con i dati
OpenStreetMap preparati da Protomaps (costa, terra, porti, strade, nomi), ritagliato sulla zona.
Poi, con sudo, lo copia dove lo legge Navigate Core Major (/var/lib/navigate/mappa.pmtiles).

Non è cartografia ufficiale: serve a orientarsi, a bordo resta necessaria la carta nautica.

Esempi:
    ./scarica-mappa.py                                   # Adriatico, zoom fino a 14
    ./scarica-mappa.py --zona 44.35,12.15,45.80,13.95    # solo Trieste–Ravenna
    ./scarica-mappa.py --prova                           # dice quanto pesa, non scarica

Come funziona: usa il programma "pmtiles" di Protomaps (lo scarica da GitHub la prima volta, in
~/.cache/navigate) e prende dal file del mondo intero di build.protomaps.com solo i pezzi della
zona. Se si interrompe, si rilancia: riparte da capo ma il file in uso non si tocca finché il
nuovo non è finito.
"""

import argparse
import datetime
import json
import os
import platform
import shutil
import subprocess
import sys
import tarfile
import urllib.error
import urllib.request

UA = "NavigateCore-offline/1.0 (uso personale, scaricamento una tantum)"
CACHE = os.path.expanduser("~/.cache/navigate")
LAVORO = os.path.expanduser("~/navigate-mappe")
DEST = "/var/lib/navigate/mappa.pmtiles"
ADRIATICO = "39.9,12.0,46.1,20.2"
BUILDS = "https://build.protomaps.com"
BUILDS_LIST = "https://build-metadata.protomaps.dev/builds.json"
RELEASES = "https://api.github.com/repos/protomaps/go-pmtiles/releases/latest"


def get(url, timeout=30):
    req = urllib.request.Request(url, headers={"User-Agent": UA})
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return r.read()


def exists(url):
    req = urllib.request.Request(url, method="HEAD", headers={"User-Agent": UA})
    try:
        with urllib.request.urlopen(req, timeout=20) as r:
            return r.status == 200
    except (urllib.error.URLError, TimeoutError):
        return False


def pmtiles_bin():
    """Il programma pmtiles: quello installato, o quello già scaricato, o lo scarica da GitHub."""
    found = shutil.which("pmtiles")
    if found:
        return found
    mine = os.path.join(CACHE, "pmtiles")
    if os.access(mine, os.X_OK):
        return mine
    arch = {"aarch64": "arm64", "arm64": "arm64", "x86_64": "x86_64", "amd64": "x86_64"}.get(platform.machine().lower())
    if not arch:
        raise SystemExit(f"Non so quale programma pmtiles serve per {platform.machine()}: installalo a mano da github.com/protomaps/go-pmtiles")
    print("Scarico il programma pmtiles di Protomaps (una volta sola)...")
    rel = json.loads(get(RELEASES))
    asset = next((a for a in rel.get("assets", []) if a["name"].endswith(f"_Linux_{arch}.tar.gz")), None)
    if not asset:
        raise SystemExit(f"Nell'ultima versione di go-pmtiles ({rel.get('tag_name')}) non trovo il pacchetto Linux_{arch}")
    os.makedirs(CACHE, exist_ok=True)
    tgz = os.path.join(CACHE, asset["name"])
    with open(tgz, "wb") as f:
        f.write(get(asset["browser_download_url"], timeout=300))
    with tarfile.open(tgz) as t:
        m = next((m for m in t.getmembers() if os.path.basename(m.name) == "pmtiles" and m.isfile()), None)
        if not m:
            raise SystemExit(f"Nel pacchetto {asset['name']} non c'è il programma pmtiles")
        src = t.extractfile(m)
        with open(mine, "wb") as f:
            shutil.copyfileobj(src, f)
    os.chmod(mine, 0o755)
    os.remove(tgz)
    print(f"  {rel.get('tag_name')} in {mine}")
    return mine


def latest_build():
    """L'ultimo file del mondo pubblicato da Protomaps (ne esce uno quasi ogni giorno)."""
    try:
        builds = json.loads(get(BUILDS_LIST))
        keys = sorted(b["key"] for b in builds if str(b.get("key", "")).endswith(".pmtiles"))
        if keys:
            return f"{BUILDS}/{keys[-1]}"
    except (urllib.error.URLError, TimeoutError, ValueError, KeyError, TypeError):
        pass
    today = datetime.date.today()
    for back in range(0, 30):
        name = (today - datetime.timedelta(days=back)).strftime("%Y%m%d") + ".pmtiles"
        if exists(f"{BUILDS}/{name}"):
            return f"{BUILDS}/{name}"
    raise SystemExit(f"Non trovo nessun file recente su {BUILDS}: controlla la connessione a internet")


def main():
    ap = argparse.ArgumentParser(description="Scarica la mappa vettoriale offline per Navigate Core Major.")
    ap.add_argument("--zona", default=ADRIATICO, help=f"lat1,lon1,lat2,lon2 (predefinita: Adriatico {ADRIATICO})")
    ap.add_argument("--zoom-max", type=int, default=14, choices=range(8, 16),
                    help="dettaglio massimo (14 basta: oltre la carta ingrandisce gli stessi dati)")
    ap.add_argument("--fonte", help="file .pmtiles del mondo da cui ritagliare (predefinito: l'ultimo di Protomaps)")
    ap.add_argument("--prova", action="store_true", help="dice solo quanto pesa, senza scaricare")
    ap.add_argument("--non-copiare", action="store_true", help=f"lascia il file in {LAVORO} senza copiarlo in {DEST}")
    a = ap.parse_args()

    try:
        lat1, lon1, lat2, lon2 = (float(v) for v in a.zona.split(","))
    except ValueError:
        raise SystemExit("--zona va scritta lat1,lon1,lat2,lon2 (per esempio 44.35,12.15,45.80,13.95)")
    if not (-85 < lat1 < 85 and -85 < lat2 < 85 and -180 <= lon1 <= 180 and -180 <= lon2 <= 180):
        raise SystemExit("--zona: latitudine prima, poi longitudine (gradi decimali)")
    bbox = f"{min(lon1, lon2)},{min(lat1, lat2)},{max(lon1, lon2)},{max(lat1, lat2)}"

    exe = pmtiles_bin()
    src = a.fonte or latest_build()
    print(f"Fonte: {src}")
    print(f"Zona: {min(lat1, lat2)}–{max(lat1, lat2)} N, {min(lon1, lon2)}–{max(lon1, lon2)} E, zoom fino a {a.zoom_max}")

    os.makedirs(LAVORO, exist_ok=True)
    out = os.path.join(LAVORO, "mappa.pmtiles")
    tmp = out + ".nuovo"
    cmd = [exe, "extract", src, tmp, f"--bbox={bbox}", f"--maxzoom={a.zoom_max}", "--download-threads=4"]
    if a.prova:
        cmd.append("--dry-run")
    print("Ritaglio la zona dal file del mondo (ci vuole un po': scarica solo i pezzi che servono)...")
    r = subprocess.run(cmd)
    if r.returncode != 0:
        raise SystemExit("pmtiles non è riuscito: rilancia lo script (riparte da capo)")
    if a.prova:
        return
    os.replace(tmp, out)
    mb = os.path.getsize(out) / 1048576
    print(f"Fatto: {out} ({mb:.0f} MB)")

    if a.non_copiare:
        print(f"Non copiato. Per usarlo: sudo install -m 644 {out} {DEST}")
        return
    print(f"Copio in {DEST} per Navigate Core Major (serve la password di sudo)...")
    subprocess.run(["sudo", "mkdir", "-p", os.path.dirname(DEST)], check=True)
    subprocess.run(["sudo", "install", "-m", "644", out, DEST + ".nuovo"], check=True)
    subprocess.run(["sudo", "mv", "-f", DEST + ".nuovo", DEST], check=True)
    print("Fatto. In Carteggio → Mappe scegli \"Vettoriale\"; lo stato del file è in Setup → Mappe.")
    print(f"Il file in {LAVORO} si può cancellare se serve spazio.")


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        sys.exit("\nInterrotto: il file in uso non è stato toccato.")
