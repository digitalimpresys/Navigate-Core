#!/usr/bin/env python3
"""Controlla la cartella delle mappe offline (z/x/y.jpg) e dice dove mancano tasselli.

Legge e basta: non scarica né cambia niente. Un tassello "manca" se a quello zoom ci sono i
suoi fratelli (gli altri tre figli dello stesso tassello dello zoom più basso) ma lui no:
è il buco tipico di uno scaricamento interrotto. Scrive l'elenco in un file di testo.

Esempio:
    sudo ./controlla-mappe.py                  # /var/lib/navigate/tiles (è del servizio)
    ./controlla-mappe.py --cartella /un/altra/cartella
"""

import argparse
import math
import os


def lat_of(y, z):
    return math.degrees(math.atan(math.sinh(math.pi * (1 - 2 * y / 2**z))))


def lon_of(x, z):
    return x / 2**z * 360 - 180


def main():
    ap = argparse.ArgumentParser(description="Trova i tasselli mancanti nelle mappe offline.")
    ap.add_argument("--cartella", default="/var/lib/navigate/tiles")
    ap.add_argument("--elenco", default="/tmp/tasselli-mancanti.txt")
    a = ap.parse_args()

    try:
        os.listdir(a.cartella)
    except PermissionError:
        raise SystemExit(f"{a.cartella} è del servizio Navigate Core Major: lancia lo script con sudo davanti.")
    have = {}
    for zs in sorted(os.listdir(a.cartella), key=lambda s: int(s) if s.isdigit() else -1):
        if not zs.isdigit():
            continue
        z = int(zs)
        s = set()
        for xs in os.listdir(os.path.join(a.cartella, zs)):
            if not xs.isdigit():
                continue
            for f in os.listdir(os.path.join(a.cartella, zs, xs)):
                y, _, ext = f.partition(".")
                if y.isdigit() and ext in ("jpg", "jpeg", "png"):
                    s.add((int(xs), int(y)))
        have[z] = s
    if not have:
        print(f"Nessuna mappa in {a.cartella}")
        return

    missing = []
    print(f"Mappe in {a.cartella}")
    for z in sorted(have):
        s = have[z]
        xs, ys = [x for x, _ in s], [y for _, y in s]
        box = f"{lat_of(max(ys) + 1, z):.3f}…{lat_of(min(ys), z):.3f} N, {lon_of(min(xs), z):.3f}…{lon_of(max(xs) + 1, z):.3f} E" if s else ""
        # figli attesi: dove a questo zoom c'è almeno un fratello
        parents = {(x // 2, y // 2) for x, y in s}
        holes = [(z, 2 * px + dx, 2 * py + dy) for px, py in parents for dx in (0, 1) for dy in (0, 1)
                 if (2 * px + dx, 2 * py + dy) not in s]
        # zone dello zoom più basso senza nessun figlio a questo zoom (scaricamento fermato prima)
        empty_parents = 0
        if z - 1 in have:
            empty_parents = sum(1 for p in have[z - 1] if p not in parents)
        missing += holes
        print(f"  zoom {z:2d}: {len(s):7d} tasselli  buchi {len(holes):5d}  zone senza tasselli {empty_parents:6d}   {box}")
    with open(a.elenco, "w") as f:
        for z, x, y in sorted(missing):
            f.write(f"{z}/{x}/{y}\n")
    print(f"\nBuchi in tutto: {len(missing)}. Elenco in {a.elenco}")
    print("\"Zone senza tasselli\": tasselli dello zoom precedente senza nessun figlio a questo zoom;"
          " spesso è mare aperto o terra lontana non scaricata apposta, non per forza un errore.")


if __name__ == "__main__":
    main()
