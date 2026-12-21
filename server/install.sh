#!/usr/bin/env bash
# Satellite agent install: puts Apogee's agent, Satellite, on this Linux machine (Raspberry Pi or PC, arm64 or
# x86-64) as a systemd service and shows its name and pairing code. Everything else (access mode, game server) is
# set up from Apogee on your PC.
#
#   sudo bash install.sh              install (or update the program; settings and pairings are kept)
#   sudo bash install.sh --uninstall  remove it
#
# It's in the server folder of Apogee. If server/bin/satellite-agent-<arch> exists (a ready-made build), it's
# used, and the server folder alone is enough; otherwise the agent is compiled here from the whole Apogee folder
# (server/ and shared/): that needs Rust (offered below) and a few minutes.

# works when started with sh, or without the executable mark (as after copying from Windows)
if [ -z "${BASH_VERSION:-}" ]; then exec bash "$0" "$@"; fi
set -u
SRC=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$SRC/.." && pwd) # the Apogee folder: the Rust workspace
BIN=/usr/local/bin/satellite-agent
ETC=/etc/satellite
CONF=$ETC/agent.toml
STATE=/var/lib/satellite
UNIT=/etc/systemd/system/satellite-agent.service
PORT=${SATELLITE_PORT:-47860}

say() { printf '\n\033[1;33m== %s\033[0m\n' "$*"; }
die() { printf '\033[31m!! %s\033[0m\n' "$*"; exit 1; }
yesno() { local a d=$2; read -r -p "$1 [$( [ "$d" = y ] && echo Y/n || echo y/N )]: " a; a=${a:-$d}; [[ $a =~ ^[Yy] ]]; }

[ "$(uname -s)" = Linux ] || die "the agent runs on Linux"
command -v systemctl >/dev/null || die "this needs systemd (Raspberry Pi OS, Debian, Ubuntu, Fedora... all have it)"
if [ "$(id -u)" != 0 ]; then echo "This needs root: running it again with sudo."; exec sudo -E bash "$0" "$@"; fi
INVOKER=${SUDO_USER:-root}

if [ "${1:-}" = --uninstall ]; then
  say "Removing the Satellite agent"
  systemctl disable --now satellite-agent 2>/dev/null
  rm -f "$UNIT" "$BIN"; systemctl daemon-reload
  if yesno "Also delete its settings and identity ($ETC, $STATE)? Managers would have to pair again" n; then rm -rf "$ETC" "$STATE"; fi
  echo "Removed. Game servers and their files are untouched."
  exit 0
fi

ARCH=$(uname -m)
case $ARCH in aarch64|arm64) ARCH=aarch64 ;; x86_64|amd64) ARCH=x86_64 ;; *) die "unsupported CPU: $ARCH (arm64 and x86-64 are supported)" ;; esac

# ---------------- the program ----------------
say "Satellite agent for $ARCH"
PREBUILT=$SRC/bin/satellite-agent-$ARCH
if [ -f "$PREBUILT" ]; then
  echo "Using the ready-made build in server/bin/."
  chmod +x "$PREBUILT"; NEWBIN=$PREBUILT
else
  [ -f "$ROOT/Cargo.toml" ] && [ -d "$ROOT/shared" ] || die "no ready-made build in server/bin/, and not the whole Apogee folder to compile from (it needs shared/ too)"
  echo "Compiling it here (once; a few minutes on a Raspberry Pi)."
  BUILDER=$INVOKER; [ "$BUILDER" = root ] && BUILDER=$(stat -c %U "$ROOT")
  BHOME=$(getent passwd "$BUILDER" | cut -d: -f6)
  CARGO="$BHOME/.cargo/bin/cargo"
  if ! command -v cc >/dev/null; then
    yesno "A C compiler is needed. Install build-essential with apt?" y || die "can't compile without one"
    apt-get update -qq && apt-get install -y -qq build-essential curl || die "apt failed"
  fi
  if [ ! -x "$CARGO" ]; then
    yesno "Rust isn't installed for $BUILDER. Install it (rustup, into $BHOME/.cargo, about 400 MB)?" y || die "can't compile without Rust"
    sudo -u "$BUILDER" -H bash -c 'curl --proto =https --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal' || die "rustup failed"
  fi
  # a clone of a GitHub repository: the agent checks that repository's releases for updates
  REPO=$(sudo -u "$BUILDER" git -C "$ROOT" remote get-url origin 2>/dev/null | sed -nE 's#^.*github\.com[:/]([^/]+/[^/]+)$#\1#p' | sed 's/\.git$//')
  [ -n "$REPO" ] && echo "Updates will come from github.com/$REPO."
  sudo -u "$BUILDER" -H bash -c "cd '$ROOT' && SATELLITE_REPO='$REPO' '$CARGO' build --release -p satellite-agent 2>&1 | tail -3" || die "the build failed"
  NEWBIN=$ROOT/target/release/satellite-agent
  [ -x "$NEWBIN" ] || die "the build didn't produce $NEWBIN"
fi
"$NEWBIN" version >/dev/null || die "the program doesn't run on this machine"

# ---------------- install ----------------
systemctl stop satellite-agent 2>/dev/null
install -m 755 "$NEWBIN" "$BIN"
mkdir -p "$ETC" "$STATE"
if [ -f "$CONF" ]; then
  echo "Already set up: the program is updated, settings and pairings are kept."
else
  printf '# Satellite agent settings. Setup (mode, server) is done from a manager.\nlisten = "0.0.0.0:%s"\nstate_dir = "%s"\nannounce = true\n' "$PORT" "$STATE" > "$CONF"
  chmod 640 "$CONF"; chmod 700 "$STATE"
  # a fresh install runs as root until setup in the manager decides the mode
  "$BIN" --config "$CONF" print-unit root > "$UNIT"
fi
[ -f "$UNIT" ] || "$BIN" --config "$CONF" print-unit root > "$UNIT"
# the services that install signed agent updates and roll back one that doesn't start; older units also get
# what they lack (Delegate=yes for instance limits, the rollback on repeated failures)
"$BIN" --config "$CONF" install-units >/dev/null || die "couldn't write the update services"

if systemctl is-enabled ferrite-server >/dev/null 2>&1; then
  if yesno "The older 'ferrite-server' service is enabled. Satellite will run the server instead: disable the old one?" y; then
    systemctl disable --now ferrite-server
  fi
fi
if command -v ufw >/dev/null && ufw status 2>/dev/null | grep -q 'Status: active'; then
  NET=$(ip -o -f inet addr show scope global | awk '{print $4}' | head -1)
  if [ -n "$NET" ] && yesno "The firewall (ufw) is on. Allow Satellite's port $PORT from your local network ($NET) only?" y; then
    ufw allow from "$NET" to any port "$PORT" proto tcp comment satellite-agent
  fi
fi

systemctl daemon-reload
systemctl enable --now satellite-agent >/dev/null 2>&1 || die "the service didn't start: journalctl -u satellite-agent"
for _ in 1 2 3 4 5; do sleep 1; "$BIN" --config "$CONF" code 2>/dev/null | grep -q 'code:' && break; done
systemctl is-active --quiet satellite-agent || { journalctl -u satellite-agent -n 20 --no-pager; die "the service stopped; see above"; }

NAME=$("$BIN" --config "$CONF" code | sed -n 's/^Device: \(.*\)   (ID.*/\1/p')
CODE=$("$BIN" --config "$CONF" code | sed -n 's/^Pairing code: \([A-Z0-9-]*\).*/\1/p')
IP=$(hostname -I 2>/dev/null | awk '{print $1}')
echo
printf '\033[1m'
echo "   ┌───────────────────────────────────────────┐"
printf '   │  Device   %-31s │\n' "$NAME"
if [ -n "$CODE" ]; then printf '   │  Code     %-31s │\n' "$CODE"; else printf '   │  %-40s │\n' "(already paired)"; fi
printf '   │  Address  %-31s │\n' "${IP:-this machine}:$PORT"
echo "   └───────────────────────────────────────────┘"
printf '\033[0m'
echo
if [ -n "$CODE" ]; then
  echo "On your PC, open Satellite, choose Add device, pick \"$NAME\" and type the code."
  echo "The setup (access mode, game server) continues in the manager."
else
  echo "Already paired with a manager. To add another one: sudo satellite-agent pair"
fi
echo "Log: journalctl -u satellite-agent -f      Remove: sudo bash install.sh --uninstall"
