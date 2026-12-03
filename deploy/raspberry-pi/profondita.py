"""Profondità per acque basse, disegnata da noi a partire dai dati EMODnet Bathymetry (UE).

I livelli già colorati di EMODnet sono pensati per gli oceani (scala 0-6000 m, linee da 50 m in
giù): in un mare basso come l'Alto Adriatico sono tutti rossi e senza linee. Qui si scarica una
volta la griglia delle profondità della zona (WCS, GeoTIFF, circa 115 m per cella) e si fanno i
tasselli:
  - depth: fasce di colore 0-2, 2-5, 5-10, 10-20, 20-30, 30-50, 50-100, 100-200, oltre 200 m
    (come sulle carte: più scuro dove è basso);
  - contours: linee a 2, 5, 10, 20, 30, 50 m (più spesse a 5, 10, 20, 50).
Solo libreria standard di Python, così gira sul Raspberry senza installare niente.

Non è cartografia ufficiale: la griglia è di circa 100 m, in laguna, nei canali e vicino agli
scogli è solo indicativa.
"""

import array
import math
import os
import struct
import sys
import time
import urllib.error
import urllib.request
import zlib

STEP = 1 / 960  # griglia EMODnet DTM: 1/16 di primo d'arco
CHUNK = 0.5  # gradi per richiesta: pezzi piccoli, gentili col server
FONTE = "emodnet-dtm-v1"

BANDS = [  # (fino a metri, RGBA)
    (2, (70, 145, 205, 210)),
    (5, (105, 170, 220, 195)),
    (10, (140, 192, 232, 180)),
    (20, (172, 211, 240, 165)),
    (30, (200, 226, 246, 150)),
    (50, (222, 238, 250, 135)),
    (100, (236, 245, 252, 115)),
    (200, (244, 249, 253, 95)),
    (1e9, (250, 252, 254, 80)),
]
LEVELS = [2, 5, 10, 20, 30, 50]
MAJOR = {5, 10, 20, 50}
LINE = (20, 70, 150, 235)


# ---------------------------------------------------------------- scaricamento

def wcs_urls(lat1, lon1, lat2, lon2):
    w, h = max(1, round((lon2 - lon1) / STEP)), max(1, round((lat2 - lat1) / STEP))
    yield (
        "https://ows.emodnet-bathymetry.eu/wcs?service=WCS&version=1.0.0&request=GetCoverage"
        f"&coverage=emodnet:mean&crs=EPSG:4326&bbox={lon1:.6f},{lat1:.6f},{lon2:.6f},{lat2:.6f}"
        f"&format=image/tiff&width={w}&height={h}"
    )
    yield (
        "https://ows.emodnet-bathymetry.eu/wcs?service=WCS&version=2.0.1&request=GetCoverage"
        f"&coverageId=emodnet__mean&format=image/tiff"
        f"&subset=Lat({lat1:.6f},{lat2:.6f})&subset=Long({lon1:.6f},{lon2:.6f})"
    )


def download(zona, cartella, ua, pausa=1.0):
    """Scarica la griglia della zona a pezzi (salvati in <cartella>/_dtm, riusati se ci sono)."""
    lat1, lon1, lat2, lon2 = min(zona[0], zona[2]), min(zona[1], zona[3]), max(zona[0], zona[2]), max(zona[1], zona[3])
    lat1, lon1 = math.floor(lat1 / CHUNK) * CHUNK, math.floor(lon1 / CHUNK) * CHUNK
    lat2, lon2 = math.ceil(lat2 / CHUNK) * CHUNK, math.ceil(lon2 / CHUNK) * CHUNK
    d = os.path.join(cartella, "_dtm")
    os.makedirs(d, exist_ok=True)
    pezzi = []
    la = lat1
    while la < lat2 - 1e-9:
        lo = lon1
        while lo < lon2 - 1e-9:
            pezzi.append((la, lo, la + CHUNK, lo + CHUNK))
            lo += CHUNK
        la += CHUNK
    files = []
    for i, (a, b, c, e) in enumerate(pezzi, 1):
        f = os.path.join(d, f"{a:.2f}_{b:.2f}.tif")
        files.append(((a, b, c, e), f))
        if os.path.exists(f):
            continue
        print(f"\rDati di profondità: pezzo {i}/{len(pezzi)}", end="", flush=True)
        last = None
        for url in wcs_urls(a, b, c, e):
            try:
                req = urllib.request.Request(url, headers={"User-Agent": ua})
                with urllib.request.urlopen(req, timeout=120) as r:
                    data = r.read()
            except urllib.error.HTTPError as ex:
                last = f"errore {ex.code}: {ex.read()[:200]!r}"
                continue
            except Exception as ex:  # rete
                last = str(ex)
                continue
            if data[:4] in (b"II*\0", b"MM\0*"):
                with open(f + ".tmp", "wb") as out:
                    out.write(data)
                os.replace(f + ".tmp", f)
                last = None
                break
            last = f"risposta non è un GeoTIFF: {data[:200]!r}"
        if last:
            print(f"\nPezzo {a:.2f},{b:.2f}: {last}")
        time.sleep(pausa)
    print()
    return lat1, lon1, lat2, lon2, files


# ---------------------------------------------------------------- GeoTIFF minimo

def _lzw(data):
    out = bytearray()
    table = [bytes([i]) for i in range(256)] + [b"", b""]
    bits, pos, n = 9, 0, len(data) * 8
    prev = None
    while pos + bits <= n:
        i = pos >> 3
        chunk = int.from_bytes(data[i:i + 4].ljust(4, b"\0"), "big")
        code = (chunk >> (32 - (pos & 7) - bits)) & ((1 << bits) - 1)
        pos += bits
        if code == 256:
            table = table[:258]
            bits, prev = 9, None
            continue
        if code == 257:
            break
        if prev is None:
            entry = table[code]
        elif code < len(table):
            entry = table[code]
            table.append(prev + entry[:1])
        else:
            entry = prev + prev[:1]
            table.append(entry)
        out += entry
        prev = entry
        if len(table) + 1 >= (1 << bits) and bits < 12:
            bits += 1
    return bytes(out)


def read_tiff(path):
    """(larghezza, altezza, valori float riga per riga, nodata, (lon0, lat0, dx, dy) o None)."""
    b = open(path, "rb").read()
    e = "<" if b[:2] == b"II" else ">"
    (ifd,) = struct.unpack(e + "I", b[4:8])
    (n,) = struct.unpack(e + "H", b[ifd:ifd + 2])
    sizes = {1: 1, 2: 1, 3: 2, 4: 4, 5: 8, 6: 1, 7: 1, 8: 2, 9: 4, 10: 8, 11: 4, 12: 8, 16: 8}
    fmts = {1: "B", 2: "s", 3: "H", 4: "I", 5: "II", 6: "b", 8: "h", 9: "i", 11: "f", 12: "d", 16: "Q"}
    tags = {}
    for k in range(n):
        o = ifd + 2 + k * 12
        tag, typ, cnt = struct.unpack(e + "HHI", b[o:o + 8])
        size = sizes.get(typ, 1) * cnt
        off = o + 8 if size <= 4 else struct.unpack(e + "I", b[o + 8:o + 12])[0]
        raw = b[off:off + size]
        if typ == 2:
            tags[tag] = raw.rstrip(b"\0").decode("latin-1")
        elif typ in fmts:
            f = fmts[typ]
            vals = struct.unpack(e + f * cnt if typ != 5 else e + "II" * cnt, raw)
            if typ == 5:
                vals = tuple(vals[i] / vals[i + 1] for i in range(0, len(vals), 2))
            tags[tag] = vals
    w, h = tags[256][0], tags[257][0]
    bps = tags.get(258, (32,))[0]
    comp = tags.get(259, (1,))[0]
    pred = tags.get(317, (1,))[0]
    sfmt = tags.get(339, (1,))[0]
    if tags.get(277, (1,))[0] != 1:
        raise ValueError("GeoTIFF con più bande")
    code = {(3, 32): "f", (3, 64): "d", (2, 16): "h", (2, 32): "i", (1, 16): "H", (1, 32): "I", (2, 8): "b", (1, 8): "B"}[(sfmt, bps)]
    bpp = bps // 8
    if 322 in tags:
        tw, th = tags[322][0], tags[323][0]
        offs, cnts = tags[324], tags[325]
    else:
        tw, th = w, tags.get(278, (h,))[0]
        offs, cnts = tags[273], tags[279]
    tiles_across = (w + tw - 1) // tw
    out = array.array("f", bytes(4 * w * h))
    for t, (o, c) in enumerate(zip(offs, cnts)):
        raw = b[o:o + c]
        if comp == 5:
            raw = _lzw(raw)
        elif comp in (8, 32946):
            raw = zlib.decompress(raw)
        elif comp != 1:
            raise ValueError(f"compressione TIFF {comp} non gestita")
        rows = len(raw) // (tw * bpp)
        raw = bytearray(raw[:rows * tw * bpp])
        if pred == 3:  # virgola mobile: byte divisi per piano e differenziati
            rb = tw * bpp
            for r in range(rows):
                seg = raw[r * rb:(r + 1) * rb]
                for i in range(1, rb):
                    seg[i] = (seg[i] + seg[i - 1]) & 0xFF
                un = bytearray(rb)
                for k in range(tw):
                    for j in range(bpp):
                        un[k * bpp + j] = seg[j * tw + k]
                if e == "<":  # i piani vanno dal byte più significativo
                    for k in range(tw):
                        un[k * bpp:(k + 1) * bpp] = un[k * bpp:(k + 1) * bpp][::-1]
                raw[r * rb:(r + 1) * rb] = un
            vals = array.array(code, bytes(raw))
            if e == ">" and sys.byteorder == "little":
                vals.byteswap()
        else:
            vals = array.array(code, bytes(raw))
            if (e == ">") != (sys.byteorder == "big"):
                vals.byteswap()
            if pred == 2:
                for r in range(rows):
                    for k in range(1, tw):
                        vals[r * tw + k] += vals[r * tw + k - 1]
        tx, ty = (t % tiles_across) * tw, (t // tiles_across) * th
        for r in range(rows):
            y = ty + r
            if y >= h:
                break
            n_ = min(tw, w - tx)
            out[y * w + tx:y * w + tx + n_] = array.array("f", vals[r * tw:r * tw + n_])
    nodata = None
    if 42113 in tags:
        try:
            nodata = float(tags[42113])
        except ValueError:
            pass
    geo = None
    if 33550 in tags and 33922 in tags:
        sx, sy = tags[33550][0], tags[33550][1]
        tp = tags[33922]
        geo = (tp[3] - tp[0] * sx, tp[4] + tp[1] * sy, sx, sy)
    return w, h, out, nodata, geo


class Grid:
    """La griglia delle profondità (metri, positivi in mare; None a terra o senza dati)."""

    def __init__(self, lat1, lon1, lat2, lon2):
        self.lon0, self.lat0 = lon1, lat2
        self.w = round((lon2 - lon1) / STEP)
        self.h = round((lat2 - lat1) / STEP)
        self.d = array.array("f", [math.nan]) * (self.w * self.h)

    def paste(self, path, bbox):
        w, h, vals, nodata, geo = read_tiff(path)
        if geo:
            lon0, lat0, dx, dy = geo
        else:
            lat1, lon1, lat2, lon2 = bbox
            lon0, lat0, dx, dy = lon1, lat2, (lon2 - lon1) / w, (lat2 - lat1) / h
        # al centro di ogni cella della nostra griglia, il valore più vicino del pezzo
        c0 = max(0, round((lon0 - self.lon0) / STEP))
        r0 = max(0, round((self.lat0 - lat0) / STEP))
        c1 = min(self.w, round((lon0 + w * dx - self.lon0) / STEP))
        r1 = min(self.h, round((self.lat0 - (lat0 - h * dy)) / STEP))
        for r in range(r0, r1):
            lat = self.lat0 - (r + 0.5) * STEP
            sr = int((lat0 - lat) / dy)
            if not 0 <= sr < h:
                continue
            base = sr * w
            for c in range(c0, c1):
                sc = int((self.lon0 + (c + 0.5) * STEP - lon0) / dx)
                if 0 <= sc < w:
                    v = vals[base + sc]
                    if v != v or (nodata is not None and v == nodata) or v < -12000 or v > 9000:
                        continue
                    self.d[r * self.w + c] = -v  # elevazione negativa in mare -> profondità positiva


# ---------------------------------------------------------------- tasselli

def png(path, rgba_rows):
    raw = b"".join(b"\0" + r for r in rgba_rows)

    def chunk(t, data):
        return struct.pack(">I", len(data)) + t + data + struct.pack(">I", zlib.crc32(t + data) & 0xFFFFFFFF)

    data = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 256, 256, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw, 6)) + chunk(b"IEND", b""))
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path + ".tmp", "wb") as f:
        f.write(data)
    os.replace(path + ".tmp", path)


def lon_of(px, z):
    return px / (256 * 2**z) * 360 - 180


def lat_of(py, z):
    n = math.pi - 2 * math.pi * py / (256 * 2**z)
    return math.degrees(math.atan(math.sinh(n)))


def world_px(lon, lat, z):
    s = 256 * 2**z
    r = math.radians(lat)
    return (lon + 180) / 360 * s, (1 - math.log(math.tan(r) + 1 / math.cos(r)) / math.pi) / 2 * s


def depth_tiles(g, tiles, cartella):
    """Fasce di colore. Restituisce quanti tasselli con mare sono stati scritti."""
    pal = [bytes(c) for _, c in BANDS] + [b"\0\0\0\0"]
    band = bytearray(len(g.d))
    lim = [m for m, _ in BANDS]
    for i, v in enumerate(g.d):
        if v != v or v <= 0:
            band[i] = len(BANDS)
            continue
        k = 0
        while v > lim[k]:
            k += 1
        band[i] = k
    empty = pal[-1] * 256
    n = 0
    for z, x, y in tiles:
        cols = [int((lon_of(x * 256 + px + 0.5, z) - g.lon0) / STEP) for px in range(256)]
        cols = [c if 0 <= c < g.w else -1 for c in cols]
        rows, water = [], False
        for py in range(256):
            r = int((g.lat0 - lat_of(y * 256 + py + 0.5, z)) / STEP)
            if not 0 <= r < g.h:
                rows.append(empty)
                continue
            br = band[r * g.w:(r + 1) * g.w]
            line = b"".join(pal[br[c]] if c >= 0 else pal[-1] for c in cols)
            water = water or line != empty
            rows.append(line)
        if water:
            png(os.path.join(cartella, str(z), str(x), f"{y}.png"), rows)
            n += 1
    return n


def contour_segments(g):
    """Segmenti delle linee di profondità: (livello, lon1, lat1, lon2, lat2)."""
    segs = []
    d, w, h = g.d, g.w, g.h
    lo, hi = LEVELS[0], LEVELS[-1]
    for r in range(h - 1):
        a_row, b_row = r * w, (r + 1) * w
        for c in range(w - 1):
            tl, tr, br, bl = d[a_row + c], d[a_row + c + 1], d[b_row + c + 1], d[b_row + c]
            mn, mx = min(tl, tr, br, bl), max(tl, tr, br, bl)
            if mn != mn or mx != mx or mx < lo or mn > hi:
                continue  # senza dati, o tutta fuori dalle linee
            if tl != tl or tr != tr or br != br or bl != bl:
                continue
            for L in LEVELS:
                if not (mn < L <= mx):
                    continue
                pts = []
                # lati: alto (tl-tr), destra (tr-br), basso (bl-br), sinistra (tl-bl); coordinate cella (x, y)
                for (v1, v2, p1, p2) in ((tl, tr, (0, 0), (1, 0)), (tr, br, (1, 0), (1, 1)),
                                         (bl, br, (0, 1), (1, 1)), (tl, bl, (0, 0), (0, 1))):
                    if (v1 < L) != (v2 < L):
                        t = (L - v1) / (v2 - v1)
                        pts.append((p1[0] + (p2[0] - p1[0]) * t, p1[1] + (p2[1] - p1[1]) * t))
                for i in range(0, len(pts) - 1, 2):
                    (x1, y1), (x2, y2) = pts[i], pts[i + 1]
                    # centri delle celle: c + 0.5
                    segs.append((L, g.lon0 + (c + 0.5 + x1) * STEP, g.lat0 - (r + 0.5 + y1) * STEP,
                                 g.lon0 + (c + 0.5 + x2) * STEP, g.lat0 - (r + 0.5 + y2) * STEP))
    return segs


def _plot(buf, x, y, col):
    if 0 <= x < 256 and 0 <= y < 256:
        i = (y * 256 + x) * 4
        buf[i:i + 4] = col


def contour_tiles(segs, z, wanted, cartella):
    by_tile = {}
    for L, lo1, la1, lo2, la2 in segs:
        X1, Y1 = world_px(lo1, la1, z)
        X2, Y2 = world_px(lo2, la2, z)
        for key in {(int(X1) >> 8, int(Y1) >> 8), (int(X2) >> 8, int(Y2) >> 8)}:
            if key in wanted:
                by_tile.setdefault(key, []).append((L, X1, Y1, X2, Y2))
    col = bytes(LINE)
    for (x, y), lines in by_tile.items():
        buf = bytearray(256 * 256 * 4)
        ox, oy = x * 256, y * 256
        for L, X1, Y1, X2, Y2 in lines:
            ax, ay, bx, by = X1 - ox, Y1 - oy, X2 - ox, Y2 - oy
            steps = int(max(abs(bx - ax), abs(by - ay))) + 1
            thick = L in MAJOR and z >= 10
            for s in range(steps + 1):
                t = s / steps
                px, py = int(ax + (bx - ax) * t), int(ay + (by - ay) * t)
                _plot(buf, px, py, col)
                if thick:
                    _plot(buf, px + 1, py, col)
                    _plot(buf, px, py + 1, col)
        png(os.path.join(cartella, str(z), str(x), f"{y}.png"),
            [bytes(buf[r * 1024:(r + 1) * 1024]) for r in range(256)])
    return len(by_tile)


def make(zona, cartella, scelti, zoom, ua, tile_list):
    """Scarica i dati (se mancano) e disegna i livelli scelti tra depth e contours.
    zoom: {id: (zmin, zmax)}; tile_list(zmin, zmax) -> elenco (z, x, y) della zona."""
    lat1, lon1, lat2, lon2, files = download(zona, cartella, ua)
    if not any(os.path.exists(f) for _, f in files):
        print("Nessun dato di profondità scaricato: riprova più tardi.")
        return False
    print("Preparo la griglia delle profondità…", flush=True)
    g = Grid(lat1, lon1, lat2, lon2)
    for bbox, f in files:
        if os.path.exists(f):
            try:
                g.paste(f, bbox)
            except Exception as ex:
                print(f"{os.path.basename(f)}: non riesco a leggerlo ({ex}); lo cancello, rilancia per riscaricarlo")
                os.remove(f)
    import shutil

    def clear(l):  # si rifà da capo: niente tasselli vecchi (per esempio quelli rossi di prima)
        d = os.path.join(cartella, l)
        if os.path.isdir(d):
            for e in os.listdir(d):
                if e.isdigit():
                    shutil.rmtree(os.path.join(d, e))

    if "depth" in scelti:
        clear("depth")
        zmin, zmax = zoom["depth"]
        t = list(tile_list(zmin, zmax))
        print(f"Profondità a colori: {len(t)} tasselli…", flush=True)
        n = depth_tiles(g, t, os.path.join(cartella, "depth"))
        print(f"  {n} con il mare")
    if "contours" in scelti:
        print("Calcolo le linee di profondità…", flush=True)
        segs = contour_segments(g)
        clear("contours")
        zmin, zmax = zoom["contours"]
        tot = 0
        for z in range(zmin, zmax + 1):
            wanted = {(x, y) for zz, x, y in tile_list(z, z)}
            tot += contour_tiles(segs, z, wanted, os.path.join(cartella, "contours"))
        print(f"Linee di profondità: {tot} tasselli")
    return True
