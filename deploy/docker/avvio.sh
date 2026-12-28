#!/bin/sh
# Avvio di Navigate Core Major in Docker. La prima volta mette la mappa del Golfo di Trieste dove il
# core la cerca (si può sostituire con un'altra: /var/lib/navigate/mappa.pmtiles).
set -e
D=/var/lib/navigate
mkdir -p "$D"
if [ ! -e "$D/mappa.pmtiles" ] && [ -f /opt/navigate-core/mappe/golfo-trieste.pmtiles ]; then
  ln -s /opt/navigate-core/mappe/golfo-trieste.pmtiles "$D/mappa.pmtiles"
fi
exec /opt/navigate-core/bin/navigate-core --config /etc/navigate/core.toml "$@"
