#!/bin/sh
# Install chargedeck on a Raspberry Pi and start it.
#
#   sudo ./install.sh              install, or upgrade what is there
#   sudo ./install.sh --uninstall  remove it, and leave the record alone
set -eu

here=$(cd "$(dirname "$0")" && pwd)

if [ "$(id -u)" -ne 0 ]; then
    echo "Run this with sudo: sudo ./install.sh" >&2
    exit 1
fi

if [ "${1:-}" = "--uninstall" ]; then
    systemctl disable --now chargedeck.service 2>/dev/null || true
    rm -f /etc/systemd/system/chargedeck.service /usr/local/bin/chargedeck
    systemctl daemon-reload
    echo "Removed. Your charge record is still in /var/lib/chargedeck."
    exit 0
fi

# Before touching anything: a 64 bit binary on a 32 bit system fails here, and
# says so, rather than as a service that will not start.
if ! "$here/chargedeck" --version >/dev/null 2>&1; then
    echo "This download does not run on this Pi, which reports $(uname -m)." >&2
    echo "Try the other one: arm64 for 64 bit systems, armv7 for 32 bit." >&2
    exit 1
fi

if ! command -v bluetoothctl >/dev/null 2>&1; then
    echo "BlueZ is missing. Install it with: sudo apt install bluez" >&2
    exit 1
fi

id chargedeck >/dev/null 2>&1 ||
    useradd --system --no-create-home --shell /usr/sbin/nologin chargedeck

# Stop first, so the old process lets go of the charger properly.
systemctl stop chargedeck.service 2>/dev/null || true
install -m 0755 "$here/chargedeck" /usr/local/bin/chargedeck
install -m 0644 "$here/chargedeck.service" /etc/systemd/system/chargedeck.service
systemctl daemon-reload
systemctl enable --now chargedeck.service

echo "Installed $(/usr/local/bin/chargedeck --version), and it is running."
echo
echo "  journalctl -u chargedeck -f    what it is doing now"
echo "  chargedeck packs               your packs, once something has charged"
