#!/usr/bin/env bash
# Installa il ripristino notturno della demo. SOLO sul server demo pubblico, mai su un Raspberry
# di bordo. Prima sistema la demo come deve restare (account, password, Setup), poi:
#   ./deploy/server-demo/installa.sh
set -euo pipefail
QUI="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
read -r -p "Questo è il server demo pubblico e la demo adesso è come deve restare? Scrivi si: " r
[ "$r" = si ] || { echo "Niente fatto."; exit 1; }
command -v rsync >/dev/null || sudo apt-get install -y rsync
sudo install -m 755 "$QUI/navigate-demo-ripristino.sh" /usr/local/sbin/navigate-demo-ripristino
sudo install -m 644 "$QUI/navigate-demo-ripristino.service" "$QUI/navigate-demo-ripristino.timer" /etc/systemd/system/
sudo navigate-demo-ripristino salva
sudo systemctl daemon-reload
sudo systemctl enable --now navigate-demo-ripristino.timer
echo "Fatto: ogni notte alle 4 la demo torna a queste impostazioni."
echo "Prossimo ripristino: $(systemctl show -p NextElapseUSecRealtime --value navigate-demo-ripristino.timer)"
