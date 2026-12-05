#!/usr/bin/env python3
"""Nave AIS finta in rotta di collisione, per provare a banco allarme e telecamera.

Legge posizione, prua e velocità della barca dal core (/api/v1/state), mette una nave a
circa 1,2 miglia sul lato scelto e la fa venire verso il punto dove sarà la barca fra
qualche minuto, mandando frasi !AIVDM (tipo 1) in UDP alla porta 10110 del Raspberry.
Solo libreria standard di Python 3. Mai usare sulla rete di bordo in navigazione.

    python3 ais-finto.py --pi raspi-5.local            # 6 minuti, nave a 45° a dritta
    python3 ais-finto.py --pi raspi-5.local --lato -60 --minuti 3
"""
import argparse
import json
import math
import socket
import time
import urllib.request

NM = 1852.0


def armor(bits):
    bits += "0" * (-len(bits) % 6)
    out = ""
    for i in range(0, len(bits), 6):
        v = int(bits[i:i + 6], 2)
        out += chr(v + 48 + (8 if v > 39 else 0))
    return out


def u(v, n):
    return format(v & ((1 << n) - 1), f"0{n}b")


def type1(mmsi, lat, lon, sog_kn, cog_deg):
    b = u(1, 6) + u(0, 2) + u(mmsi, 30) + u(0, 4) + u(-128, 8)
    b += u(round(sog_kn * 10), 10) + u(1, 1)
    b += u(round(lon * 600000), 28) + u(round(lat * 600000), 27)
    b += u(round(cog_deg * 10) % 3600, 12) + u(round(cog_deg) % 360, 9)
    b += u(int(time.time()) % 60, 6) + u(0, 2) + u(0, 3) + u(0, 1) + u(0, 19)
    body = f"AIVDM,1,1,,A,{armor(b)},0"
    cs = 0
    for c in body:
        cs ^= ord(c)
    return f"!{body}*{cs:02X}\r\n"


def state(pi, port):
    with urllib.request.urlopen(f"http://{pi}:{port}/api/v1/state", timeout=5) as r:
        v = json.load(r)["values"]
    g = lambda k: (v.get(k) or {}).get("value")
    pos = g("nav.position")
    if not pos:
        raise SystemExit("Il core non ha la posizione della barca")
    hdg = g("nav.heading")
    if hdg is None:
        hdg = g("nav.cog") or 0.0
    sog = g("nav.sog") or 0.0
    return pos["lat"], pos["lon"], math.degrees(hdg) % 360, sog * 3600 / NM


def move(lat, lon, brg_deg, dist_m):
    b = math.radians(brg_deg)
    dlat = dist_m * math.cos(b) / 111320.0
    dlon = dist_m * math.sin(b) / (111320.0 * math.cos(math.radians(lat)))
    return lat + dlat, lon + dlon


def bearing(lat1, lon1, lat2, lon2):
    dy = (lat2 - lat1) * 111320.0
    dx = (lon2 - lon1) * 111320.0 * math.cos(math.radians(lat1))
    return math.degrees(math.atan2(dx, dy)) % 360, math.hypot(dx, dy)


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("--pi", default="raspi-5.local")
    a.add_argument("--porta-core", type=int, default=8080)
    a.add_argument("--porta-ais", type=int, default=10110)
    a.add_argument("--lato", type=float, default=45.0, help="gradi dalla prua (+ dritta, - sinistra)")
    a.add_argument("--miglia", type=float, default=1.2)
    a.add_argument("--nodi", type=float, default=14.0)
    a.add_argument("--minuti", type=float, default=6.0)
    a.add_argument("--mmsi", type=int, default=247999001)
    o = a.parse_args()

    blat, blon, bhdg, bsog = state(o.pi, o.porta_core)
    lat, lon = move(blat, blon, bhdg + o.lato, o.miglia * NM)
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    dest = (socket.gethostbyname(o.pi), o.porta_ais)
    print(f"Barca {blat:.5f} {blon:.5f} prua {bhdg:.0f}° {bsog:.1f} kn; nave finta MMSI {o.mmsi} a {o.miglia} NM, {o.lato:+.0f}°")
    t0 = last = time.time()
    cog = 0.0
    next_aim = 0.0
    while time.time() - t0 < o.minuti * 60:
        now = time.time()
        if now >= next_aim:
            # Punta dove sarà la barca quando la nave la raggiunge.
            try:
                blat, blon, bhdg, bsog = state(o.pi, o.porta_core)
            except Exception as e:  # il core può non rispondere un attimo
                print("core:", e)
            _, d = bearing(lat, lon, blat, blon)
            eta = d / max(o.nodi * NM / 3600, 0.1)
            tlat, tlon = move(blat, blon, bhdg, bsog * NM / 3600 * eta)
            cog, _ = bearing(lat, lon, tlat, tlon)
            next_aim = now + 20
        lat, lon = move(lat, lon, cog, o.nodi * NM / 3600 * (now - last))
        last = now
        sock.sendto(type1(o.mmsi, lat, lon, o.nodi, cog).encode(), dest)
        _, d = bearing(lat, lon, blat, blon)
        print(f"\rdistanza {d / NM:5.2f} NM  rotta {cog:5.1f}°   ", end="", flush=True)
        time.sleep(2)
    print("\nFine.")


if __name__ == "__main__":
    main()
