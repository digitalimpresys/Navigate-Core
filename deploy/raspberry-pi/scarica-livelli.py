#!/usr/bin/env python3
"""Prepara per una zona i livelli della carta da usare senza internet: profondità a colori e
linee di profondità (disegnate qui dai dati EMODnet Bathymetry, UE: vedi profondita.py) e
segnali, boe e fari (tasselli OpenSeaMap). Li mette in una cartella e poi, con sudo, li copia
dove li serve Navigate Core Major (/var/lib/navigate/layers/<livello>/z/x/y.png).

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

UA = "NavigateCore-offline/1.0 (uso personale, scaricamento una tantum)"




sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import profondita  # noqa: E402

# stesso elenco della carta (ui/js/map.js): id, zoom minimo, zoom massimo, indirizzo, fonte.
# Indirizzo None = livello disegnato qui (profondita.py) invece che scaricato a tasselli.
# Se la fonte cambia (un altro stile o livello), i tasselli già scaricati di quel livello si rifanno.
LAYERS = {
    "depth": (3, 11, None, profondita.FONTE),
    "contours": (8, 12, None, profondita.FONTE),
    "seamark": (9, 15, lambda z, x, y: f"https://tiles.openseamap.org/seamark/{z}/{x}/{y}.png", "openseamap"),
}

# Le fonti della prima versione dello script (3 dicembre 2026), per le cartelle senza ".fonte".
PRIMA = {"depth": "emodnet:mean_multicolour", "contours": "emodnet:contours", "seamark": "openseamap"}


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

    generati = [l for l in scelti if LAYERS[l][2] is None]
    scaricati = [l for l in scelti if LAYERS[l][2] is not None]
    zmax_of = lambda l: LAYERS[l][1] if a.zoom_max is None else min(LAYERS[l][1], a.zoom_max)  # noqa: E731

    # livelli scaricati da una fonte diversa da quella di adesso: si riscaricano tutti
    rifare = set()
    for l in scaricati:
        f = os.path.join(a.cartella, l, ".fonte")
        try:
            vecchia = open(f).read().strip()
        except OSError:
            vecchia = PRIMA.get(l)  # cartelle scaricate prima che si scrivesse la fonte
        if os.path.isdir(os.path.join(a.cartella, l)) and vecchia != LAYERS[l][3]:
            rifare.add(l)
            print(f"{l}: la fonte è cambiata, riscarico tutti i suoi tasselli")

    lavoro = []
    for l in scaricati:
        lavoro += [(l, z, x, y) for z, x, y in tiles(zona, LAYERS[l][0], zmax_of(l))]
    da_fare = [t for t in lavoro if t[0] in rifare or not os.path.exists(os.path.join(a.cartella, t[0], str(t[1]), str(t[2]), f"{t[3]}.png"))]
    minuti = len(da_fare) * (a.pausa + 0.4) / 60
    if generati:
        print(f"Da disegnare qui con i dati EMODnet: {', '.join(generati)} (qualche minuto).")
    if scaricati:
        print(f"Tasselli da scaricare: {len(lavoro)} ({len(da_fare)} mancanti), circa {minuti:.0f} minuti.")
    for l in scaricati:
        print(f"  {l}: {sum(1 for t in lavoro if t[0] == l)}")
    if len(da_fare) > 60000:
        sys.exit("Troppi tasselli: rimpicciolisci la zona o usa --zoom-max.")
    if (da_fare or generati) and not a.si and input("Procedo? [s/N] ").strip().lower() not in ("s", "si", "sì", "y"):
        return

    fatti = []
    if generati:
        ok_gen = profondita.make(
            zona, a.cartella, generati, {l: (LAYERS[l][0], zmax_of(l)) for l in generati}, UA,
            lambda z1, z2: tiles(zona, z1, z2),
        )
        if ok_gen:
            fatti += generati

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
    fatti += scaricati
    for l in fatti:
        os.makedirs(os.path.join(a.cartella, l), exist_ok=True)
        with open(os.path.join(a.cartella, l, ".fonte"), "w") as f:
            f.write(LAYERS[l][3] + "\n")
    if errori:
        print("Alcuni tasselli non sono arrivati: rilancia lo stesso comando per riprovare solo quelli.")

    if a.no_copia:
        return
    print("Copio nel Raspberry per Navigate Core Major (serve la password di sudo)...")
    subprocess.run(["sudo", "mkdir", "-p", "/var/lib/navigate/layers"], check=True)
    src = a.cartella.rstrip("/") + "/"
    subprocess.run(
        ["sudo", "rsync", "-rt", "--chmod=D755,F644", "--exclude=_dtm", src, "/var/lib/navigate/layers/"],
        check=True,
    )
    # i livelli disegnati qui si rifanno da capo: nel Raspberry non restano tasselli vecchi
    for l in [x for x in fatti if x in generati]:
        subprocess.run(
            ["sudo", "rsync", "-rt", "--delete", "--chmod=D755,F644", f"{src}{l}/", f"/var/lib/navigate/layers/{l}/"],
            check=True,
        )
    print("Fatto. In Carteggio → Mappe scegli \"Offline\" e spunta i livelli.")


if __name__ == "__main__":
    main()
