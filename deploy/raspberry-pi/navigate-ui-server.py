#!/usr/bin/env python3
"""Navigate Core Major - server dell'interfaccia (fase 0).

Serve i file statici della UI e un solo comando di sistema:
  POST /api/v1/kiosk/exit   chiede al kiosk di chiudere Chromium e tornare al desktop.
Il comando è accettato solo dal Raspberry stesso (localhost), non dai tablet in rete.
In fase 1 questo ruolo passa al core.
"""

import argparse
import functools
import http.server
import os
import time

EXIT_FILE = os.path.join(os.environ.get("RUNTIME_DIRECTORY", "/run/navigate"), "kiosk-exit")


class Handler(http.server.SimpleHTTPRequestHandler):
    def do_POST(self):
        if self.path != "/api/v1/kiosk/exit":
            self.send_error(404)
            return
        if self.client_address[0] not in ("127.0.0.1", "::1", "::ffff:127.0.0.1"):
            self.send_error(403, "Solo dallo schermo di bordo")
            return
        with open(EXIT_FILE, "w") as f:
            f.write(str(time.time()))
        self.send_response(204)
        self.end_headers()

    def end_headers(self):
        # Dopo un aggiornamento il kiosk deve vedere subito i file nuovi.
        self.send_header("Cache-Control", "no-cache")
        super().end_headers()

    def log_message(self, fmt, *args):
        pass


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=8080)
    ap.add_argument("--dir", default="/opt/navigate-core/ui")
    a = ap.parse_args()
    handler = functools.partial(Handler, directory=a.dir)
    http.server.ThreadingHTTPServer.allow_reuse_address = True
    with http.server.ThreadingHTTPServer(("", a.port), handler) as srv:
        srv.serve_forever()


if __name__ == "__main__":
    main()
