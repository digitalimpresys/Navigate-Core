#!/usr/bin/env python3
"""Scarica per una zona i livelli della carta da usare senza internet:
profondità a colori e linee di profondità (EMODnet Bathymetry, UE) e segnali, boe e fari
(OpenSeaMap). Li mette in una cartella e poi, con sudo, li copia dove li serve Navigate Core
(/var/lib/navigate/layers/<livello>/z/x/y.png).

Non sono cartografia ufficiale: servono a orientarsi, a bordo resta necessaria la carta nautica.

Esempio (Golfo di La Spezia e Cinque Terre):
    ./scarica-livelli.py --zona 43.95,9.55,44.15,10.05

Si scarica una volta sola, con calma (un tassello alla volta, una pausa tra l'uno e l'altro, per
rispetto dei server gratuiti); i tasselli già scaricati si saltano, quindi si può interrompere e
rilanciare.
"""

import argparse
import math
import os
import subprocess
import sys
import time
import urllib.error
import urllib.request

MERC = 20037508.342789244
UA = "NavigateCore-offline/1.0 (uso personale, scaricamento una tantum)"


def emodnet(layer):
    def url(z, x, y):
        s = 2 * MERC / 2**z
        bbox = ",".join(f"{v:.2f}" for v in (-MERC + x * s, MERC - (y + 1) * s, -MERC + (x + 1) * s, MERC - y * s))
        return (
            "https://ows.emodnet-bathymetry.eu/wms?service=WMS&request=GetMap&version=1.1.1"
            f"&layers={layer}&styles=&format=image/png&transparent=true&width=256&height=256"
            f"&srs=EPSG:3857&bbox={bbox}"
        )
    return url


# stesso elenco della carta (ui/js/map.js): id, zoom minimo, zoom massimo, indirizzo
LAYERS = {
    "depth": (3, 12, emodnet("emodnet:mean_multicolour")),
    "contours": (8, 13, emodnet("emodnet:contours")),
    "seamark": (9, 15, lambda z, x, y: f"https://tiles.openseamap.org/seamark/{z}/{x}/{y}.png"),
}


def tile_xy(lat, lon, z):
    n = 2**z
    x = int((lon + 180) / 360 * n)
    r = math.radians(lat)
    y = int((1 - math.log(math.tan(r) + 1 / math.cos(r)) / math.pi) / 2 * n)
    return min(max(x, 0), n - 1), min(max(y, 0), n - 1)


def tiles(zona, zmin, zmax):
    lat1, lon1, lat2, lon2 = zona
    for z in range(zmin, zmax + 1):
        xa, ya = tile_xy(max(lat1, lat2), min(lon1, lon2), z)
        xb, yb = tile_xy(min(lat1, lat2), max(lon1, lon2), z)
        for x in range(xa, xb + 1):
            for y in range(ya, yb + 1):
                yield z, x, y


def main():
    ap = argparse.ArgumentParser(description="Scarica i livelli della carta per l'uso offline.")
    ap.add_argument("--zona", required=True, help="lat1,lon1,lat2,lon2 (due angoli opposti, gradi decimali)")
    ap.add_argument("--livelli", default="depth,contours,seamark", help="quali: depth,contours,seamark")
    ap.add_argument("--zoom-max", type=int, default=None, help="limita lo zoom massimo (per zone grandi)")
    ap.add_argument("--cartella", default=os.path.expanduser("~/navigate-livelli"))
    ap.add_argument("--pausa", type=float, default=0.3, help="secondi tra un tassello e l'altro")
    ap.add_argument("--si", action="store_true", help="non chiedere conferma")
    ap.add_argument("--no-copia", action="store_true", help="non copiare in /var/lib/navigate/layers")
    a = ap.parse_args()

    try:
        zona = [float(v) for v in a.zona.split(",")]
        assert len(zona) == 4
    except (ValueError, AssertionError):
        sys.exit("--zona: servono 4 numeri, per esempio 43.95,9.55,44.15,10.05")
    scelti = [l.strip() for l in a.livelli.split(",") if l.strip()]
    for l in scelti:
        if l not in LAYERS:
            sys.exit(f"livello sconosciuto: {l} (validi: {', '.join(LAYERS)})")

    lavoro = []
    for l in scelti:
        zmin, zmax, _ = LAYERS[l]
        if a.zoom_max is not None:
            zmax = min(zmax, a.zoom_max)
        lavoro += [(l, z, x, y) for z, x, y in tiles(zona, zmin, zmax)]
    da_fare = [t for t in lavoro if not os.path.exists(os.path.join(a.cartella, t[0], str(t[1]), str(t[2]), f"{t[3]}.png"))]
    minuti = len(da_fare) * (a.pausa + 0.4) / 60
    print(f"Tasselli: {len(lavoro)} ({len(da_fare)} da scaricare), circa {minuti:.0f} minuti.")
    for l in scelti:
        print(f"  {l}: {sum(1 for t in lavoro if t[0] == l)}")
    if len(da_fare) > 60000:
        sys.exit("Troppi tasselli: rimpicciolisci la zona o usa --zoom-max.")
    if da_fare and not a.si and input("Procedo? [s/N] ").strip().lower() not in ("s", "si", "sì", "y"):
        return

    ok = vuoti = errori = 0
    for i, (l, z, x, y) in enumerate(da_fare, 1):
        url = LAYERS[l][2](z, x, y)
        dest = os.path.join(a.cartella, l, str(z), str(x), f"{y}.png")
        try:
            req = urllib.request.Request(url, headers={"User-Agent": UA})
            with urllib.request.urlopen(req, timeout=30) as r:
                data = r.read()
            if not data.startswith(b"\x89PNG"):
                # il server ha risposto con un errore (testo o XML) invece di un'immagine
                errori += 1
                if errori <= 3:
                    print(f"\n{l} {z}/{x}/{y}: risposta non è un'immagine: {data[:120]!r}")
            else:
                os.makedirs(os.path.dirname(dest), exist_ok=True)
                with open(dest + ".tmp", "wb") as f:
                    f.write(data)
                os.replace(dest + ".tmp", dest)
                ok += 1
        except urllib.error.HTTPError as e:
            if e.code == 404:
                vuoti += 1  # OpenSeaMap: nessun segnale in quel tassello
            else:
                errori += 1
                if errori <= 3:
                    print(f"\n{l} {z}/{x}/{y}: errore {e.code}")
        except Exception as e:  # rete lenta o interrotta: si riprova rilanciando
            errori += 1
            if errori <= 3:
                print(f"\n{l} {z}/{x}/{y}: {e}")
        print(f"\r{i}/{len(da_fare)}  scaricati {ok}  vuoti {vuoti}  errori {errori}", end="", flush=True)
        time.sleep(a.pausa)
    print()
    if errori:
        print("Alcuni tasselli non sono arrivati: rilancia lo stesso comando per riprovare solo quelli.")

    if a.no_copia:
        return
    print("Copio nel Raspberry per Navigate Core (serve la password di sudo)...")
    subprocess.run(["sudo", "mkdir", "-p", "/var/lib/navigate/layers"], check=True)
    subprocess.run(
        ["sudo", "rsync", "-rt", "--chmod=D755,F644", a.cartella.rstrip("/") + "/", "/var/lib/navigate/layers/"],
        check=True,
    )
    print("Fatto. In Rotte → Mappe scegli \"Offline\" e spunta i livelli.")


if __name__ == "__main__":
    main()
