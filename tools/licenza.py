#!/usr/bin/env python3
"""Codici di attivazione di Navigate Core Major (per chi vende: si usa sul proprio computer).

Serve solo Python 3 (niente da installare). La chiave privata resta su questo computer:
chi ce l'ha può creare codici, quindi non va mai messa nel repository né mandata a nessuno.

  python3 tools/licenza.py nuova-chiave
        crea la chiave (una volta sola) in ~/.navigate-licenze/chiave-privata e stampa la chiave
        pubblica da mettere in core/src/licenza.rs (PUBKEYS)

  python3 tools/licenza.py crea --pi ABCD-EFGH --mesi 12 --cliente "Mario Rossi, Stella Maris"
        crea il codice per quel Raspberry; durata con --mesi N, --giorni N o --fino aaaa-mm-gg.
        Ogni codice ha un numero progressivo ed è scritto in ~/.navigate-licenze/registro.csv

  python3 tools/licenza.py leggi CODICE
        dice per quale Pi è, quando è stato fatto, quando scade e se la firma è nostra

Il codice del Pi il cliente lo legge in Setup → Attivazione (o con
`/opt/navigate-core/bin/navigate-core codice-pi`). Per il rinnovo automatico si pubblica il
codice nuovo come <indirizzo di rinnovo>/<CODICE-PI>.txt (opzione --file-rinnovo CARTELLA).
"""

import argparse
import csv
import datetime as dt
import hashlib
import os
import sys
from pathlib import Path

DIR = Path(os.environ.get("NAVIGATE_LICENZE", Path.home() / ".navigate-licenze"))
MAGIC = b"NAVLIC1"
EPOCH = dt.date(2026, 1, 1)
CROCKFORD = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"

# --- Ed25519 (RFC 8032, versione di riferimento: lenta ma basta per pochi codici) ----------
p = 2**255 - 19
L = 2**252 + 27742317777372353535851937790883648493
d = -121665 * pow(121666, p - 2, p) % p
I = pow(2, (p - 1) // 4, p)


def _xrecover(y):
    xx = (y * y - 1) * pow(d * y * y + 1, p - 2, p)
    x = pow(xx, (p + 3) // 8, p)
    if (x * x - xx) % p != 0:
        x = (x * I) % p
    if x % 2 != 0:
        x = p - x
    return x


_By = 4 * pow(5, p - 2, p) % p
B = (_xrecover(_By), _By, 1, _xrecover(_By) * _By % p)


def _add(P, Q):
    A = (P[1] - P[0]) * (Q[1] - Q[0]) % p
    Bv = (P[1] + P[0]) * (Q[1] + Q[0]) % p
    C = 2 * P[3] * Q[3] * d % p
    D = 2 * P[2] * Q[2] % p
    E, F, G, H = Bv - A, D - C, D + C, Bv + A
    return (E * F % p, G * H % p, F * G % p, E * H % p)


def _mul(s, P):
    Q = (0, 1, 1, 0)
    while s > 0:
        if s & 1:
            Q = _add(Q, P)
        P = _add(P, P)
        s >>= 1
    return Q


def _enc(P):
    zi = pow(P[2], p - 2, p)
    x, y = P[0] * zi % p, P[1] * zi % p
    return int.to_bytes(y | ((x & 1) << 255), 32, "little")


def _dec(s):
    y = int.from_bytes(s, "little")
    sign = y >> 255
    y &= (1 << 255) - 1
    x = _xrecover(y)
    if (x & 1) != sign:
        x = p - x
    return (x, y, 1, x * y % p)


def _h(m):
    return int.from_bytes(hashlib.sha512(m).digest(), "little")


def _expand(seed):
    h = hashlib.sha512(seed).digest()
    a = int.from_bytes(h[:32], "little")
    a &= (1 << 254) - 8
    a |= 1 << 254
    return a, h[32:]


def public_key(seed):
    a, _ = _expand(seed)
    return _enc(_mul(a, B))


def sign(seed, msg):
    a, prefix = _expand(seed)
    A = _enc(_mul(a, B))
    r = _h(prefix + msg) % L
    R = _enc(_mul(r, B))
    k = _h(R + A + msg) % L
    return R + int.to_bytes((r + k * a) % L, 32, "little")


def verify(pub, msg, sig):
    R, S = sig[:32], int.from_bytes(sig[32:], "little")
    if S >= L:
        return False
    k = _h(R + pub + msg) % L
    left = _mul(S, B)
    right = _add(_dec(R), _mul(k, _dec(pub)))
    return _enc(left) == _enc(right)


# --- Codici ----------------------------------------------------------------------------------
def b32e(b):
    out, acc, bits = [], 0, 0
    for x in b:
        acc = (acc << 8) | x
        bits += 8
        while bits >= 5:
            bits -= 5
            out.append(CROCKFORD[(acc >> bits) & 31])
    if bits:
        out.append(CROCKFORD[(acc << (5 - bits)) & 31])
    return "".join(out)


def b32d(s):
    out, acc, bits = bytearray(), 0, 0
    for c in s.upper():
        if c.isspace() or c == "-":
            continue
        c = {"O": "0", "I": "1", "L": "1"}.get(c, c)
        if c not in CROCKFORD:
            raise SystemExit(f"Carattere non valido nel codice: {c!r}")
        acc = ((acc << 5) | CROCKFORD.index(c)) & 0xFFFF
        bits += 5
        if bits >= 8:
            bits -= 8
            out.append((acc >> bits) & 0xFF)
    return bytes(out)


def group(s, n):
    return "-".join(s[i:i + n] for i in range(0, len(s), n))


def make_code(seed, pi, issued, expires, serial):
    day = lambda x: (x - EPOCH).days
    if not (0 <= day(issued) <= day(expires) < 65536):
        raise SystemExit("Date fuori dal possibile")
    payload = bytes([1]) + pi + day(issued).to_bytes(2, "big") + day(expires).to_bytes(2, "big") \
        + serial.to_bytes(2, "big")
    return group(b32e(payload + sign(seed, MAGIC + payload)), 5)


def read_code(code):
    b = b32d(code)
    if len(b) != 76:
        raise SystemExit(f"Codice incompleto ({len(b)} byte invece di 76)")
    pl, sig = b[:12], b[12:]
    return {
        "pi": group(b32e(pl[1:6]), 4),
        "emesso": EPOCH + dt.timedelta(days=int.from_bytes(pl[6:8], "big")),
        "scade": EPOCH + dt.timedelta(days=int.from_bytes(pl[8:10], "big")),
        "numero": int.from_bytes(pl[10:12], "big"),
        "_msg": MAGIC + pl,
        "_sig": sig,
    }


def load_seed():
    f = DIR / "chiave-privata"
    if not f.exists():
        raise SystemExit(f"Manca la chiave privata {f}: creala con  python3 {sys.argv[0]} nuova-chiave")
    return bytes.fromhex(f.read_text().strip())


def rust_array(b):
    return "[" + ", ".join(f"0x{x:02x}" for x in b) + "]"


def add_months(day, months):
    y, m = divmod(day.month - 1 + months, 12)
    y += day.year
    m += 1
    for dd in (day.day, 30, 29, 28):
        try:
            return dt.date(y, m, dd)
        except ValueError:
            pass


def main():
    ap = argparse.ArgumentParser(description="Codici di attivazione di Navigate Core Major")
    sub = ap.add_subparsers(dest="cmd", required=True)
    sub.add_parser("nuova-chiave", help="crea la chiave privata (una volta sola)")
    sub.add_parser("chiave-pubblica", help="stampa la chiave pubblica da mettere nel core")
    c = sub.add_parser("crea", help="crea un codice di attivazione")
    c.add_argument("--pi", required=True, help="codice del Pi (es. ABCD-EFGH)")
    g = c.add_mutually_exclusive_group(required=True)
    g.add_argument("--mesi", type=int)
    g.add_argument("--giorni", type=int)
    g.add_argument("--fino", help="aaaa-mm-gg")
    c.add_argument("--cliente", default="", help="nome del cliente e della barca (solo nel registro)")
    c.add_argument("--file-rinnovo", help="scrive anche CARTELLA/<CODICE-PI>.txt per il rinnovo automatico")
    r = sub.add_parser("leggi", help="legge un codice")
    r.add_argument("codice", nargs="+")
    a = ap.parse_args()

    if a.cmd == "nuova-chiave":
        f = DIR / "chiave-privata"
        if f.exists():
            raise SystemExit(f"La chiave esiste già in {f}: non la rifaccio (i codici dati smetterebbero di valere).")
        DIR.mkdir(mode=0o700, parents=True, exist_ok=True)
        seed = os.urandom(32)
        fd = os.open(f, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(fd, "w") as fh:
            fh.write(seed.hex() + "\n")
        print(f"Chiave privata salvata in {f}. Fanne una copia di scorta (chiavetta in un cassetto):")
        print("se si perde non si possono più fare codici per i Pi già venduti.\n")
        a.cmd = "chiave-pubblica"
    if a.cmd == "chiave-pubblica":
        pub = public_key(load_seed())
        print("Chiave pubblica (questa si può mandare, va in core/src/licenza.rs):")
        print(pub.hex())
        print(rust_array(pub))
        return

    if a.cmd == "leggi":
        info = read_code("".join(a.codice))
        pub_ok = None
        if (DIR / "chiave-privata").exists():
            pub_ok = verify(public_key(load_seed()), info["_msg"], info["_sig"])
        print(f"Pi: {info['pi']}  numero: {info['numero']}")
        print(f"emesso il {info['emesso']}, scade il {info['scade']}")
        print({True: "firma: nostra", False: "firma: NON nostra", None: "firma: non controllata (manca la chiave)"}[pub_ok])
        return

    seed = load_seed()
    pi_raw = b32d(a.pi)
    if len(pi_raw) != 5 or len(a.pi.replace("-", "").strip()) != 8:
        raise SystemExit("Il codice del Pi ha 8 caratteri, es. ABCD-EFGH")
    today = dt.date.today()
    if a.mesi:
        until = add_months(today, a.mesi)
    elif a.giorni:
        until = today + dt.timedelta(days=a.giorni)
    else:
        until = dt.date.fromisoformat(a.fino)
    reg = DIR / "registro.csv"
    serial = 1
    if reg.exists():
        with reg.open() as fh:
            nums = [int(r["numero"]) for r in csv.DictReader(fh) if r.get("numero", "").isdigit()]
        serial = max(nums, default=0) + 1
    code = make_code(seed, pi_raw, today, until, serial)
    new = not reg.exists()
    with reg.open("a", newline="") as fh:
        w = csv.writer(fh)
        if new:
            w.writerow(["numero", "pi", "cliente", "emesso", "scade", "codice"])
        w.writerow([serial, group(b32e(pi_raw), 4), a.cliente, today, until, code])
    if a.file_rinnovo:
        out = Path(a.file_rinnovo) / f"{group(b32e(pi_raw), 4)}.txt"
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(code + "\n")
        print(f"(scritto anche {out})")
    print(f"Codice n. {serial} per il Pi {group(b32e(pi_raw), 4)}, valido fino al {until}:\n")
    print(code)


if __name__ == "__main__":
    main()
