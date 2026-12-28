#!/usr/bin/env bash
# Toglie l'avvio automatico di Navigate Core Major (servizio web e kiosk).
set -euo pipefail
KIOSK_USER="${SUDO_USER:-$USER}"
KIOSK_HOME="$(getent passwd "$KIOSK_USER" | cut -d: -f6)"

/opt/navigate-core/navigate-kiosk.sh stop 2>/dev/null || true
sudo /usr/local/sbin/navigate-kiosk-modo desktop 2>/dev/null || true
sudo rm -f /etc/systemd/system/navigate-kiosk.service /etc/systemd/system/navigate-desktop.path /etc/systemd/system/navigate-desktop.service /usr/local/sbin/navigate-kiosk-modo /usr/local/sbin/navigate-attendi-schermo /usr/local/sbin/navigate-manutenzione
sudo rm -rf /usr/local/share/navigate-core
for p in navigate-aggiorna navigate-copia; do
  sudo systemctl disable --now "$p.path" 2>/dev/null || true
  sudo rm -f "/etc/systemd/system/$p.path"
done
for svc in navigate-vision navigate-core navigate-ui navigate-aggiorna-avvio navigate-aggiorna navigate-copia; do
  sudo systemctl disable --now "$svc.service" 2>/dev/null || true
  sudo rm -f "/etc/systemd/system/$svc.service"
done
sudo rm -f /etc/systemd/system.conf.d/navigate-watchdog.conf
sudo rm -f /etc/udev/rules.d/99-navigate-heltec.rules
sudo systemctl daemon-reload

for f in "$KIOSK_HOME/.config/labwc/autostart" "$KIOSK_HOME/.config/wayfire.ini" "$KIOSK_HOME/.config/lxsession/LXDE-pi/autostart"; do
  [ -f "$f" ] && sudo -u "$KIOSK_USER" sed -i '/navigate-kiosk\|navigate_kiosk/d' "$f"
done
sudo rm -rf /opt/navigate-core /usr/local/sbin/navigate-aggiorna
echo "Le versioni scaricate restano in /var/lib/navigate-app (cancellale a mano se non servono)."
echo "La configurazione dei sensori resta in /etc/navigate/core.toml (cancellala a mano se non serve)."
echo "Avvio automatico rimosso. Il login automatico al desktop resta attivo (si cambia con raspi-config)."
