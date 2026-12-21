#!/usr/bin/env bash
# Satellite agent install: puts Apogee's agent, Satellite, on this Linux machine (Raspberry Pi or PC, arm64 or
# x86-64) as a systemd service and shows its name and pairing code. Everything else (access mode, game server) is
# set up from Apogee on your PC.
#
# The one command (downloads the newest release's agent for this machine; nothing else needed):
#   curl -fsSL https://raw.githubusercontent.com/malyhin/apogee/main/server/install.sh | sudo bash
#   ... | sudo bash -s -- --uninstall           remove it
#   ... | sudo SATELLITE_VERSION=v1.0.0 bash    a particular release instead of the newest
#
# From a copy of the project (server/install.sh):
#   sudo bash install.sh              install (or update the program; settings and pairings are kept)
#   sudo bash install.sh --uninstall  remove it
# There, a ready-made build in server/bin/satellite-agent-<arch> is used if present; otherwise the agent is
# compiled here from the whole Apogee folder (server/ and shared/), which needs Rust (offered below) and a few
# minutes; with neither, the newest release is downloaded as above.

# works when started with sh, or without the executable mark (as after copying from Windows)
if [ -z "${BASH_VERSION:-}" ]; then exec bash "$0" "$@"; fi
set -u
# the project's GitHub repository: where releases come from (SATELLITE_REPO=owner/name for a fork)
REPO=${SATELLITE_REPO:-malyhin/apogee}
RAW=https://raw.githubusercontent.com/$REPO/main
# run from a file (a copy of the project), or piped in from curl (then there's no folder: SRC and ROOT are unset)
if [ -n "${BASH_SOURCE[0]:-}" ] && [ -f "${BASH_SOURCE[0]}" ]; then
  PIPED=0
  SRC=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
  ROOT=$(cd "$SRC/.." && pwd) # the Apogee folder: the Rust workspace
else
  PIPED=1; SRC=/nonexistent; ROOT=/nonexistent
fi
ME="sudo bash install.sh"; [ $PIPED = 1 ] && ME="curl -fsSL $RAW/server/install.sh | sudo bash -s --"
BIN=/usr/local/bin/satellite-agent
ETC=/etc/satellite
CONF=$ETC/agent.toml
STATE=/var/lib/satellite
UNIT=/etc/systemd/system/satellite-agent.service
PORT=${SATELLITE_PORT:-47860}

say() { printf '\n\033[1;33m== %s\033[0m\n' "$*"; }
die() { printf '\033[31m!! %s\033[0m\n' "$*"; exit 1; }
# questions are read from the terminal: when piped in from curl, the script itself is on standard input. With no
# terminal at all (a script running this), the suggested answer is taken.
yesno() {
  local a='' d=$2
  { read -r -p "$1 [$( [ "$d" = y ] && echo Y/n || echo y/N )]: " a < /dev/tty; } 2>/dev/null || { a=$d; echo "$1: ${d/y/yes}" | sed 's/: n$/: no/'; }
  a=${a:-$d}; [[ $a =~ ^[Yy] ]]
}
# downloads a URL to a file, with curl or wget
fetch() {
  if command -v curl >/dev/null; then curl -fsSL --proto =https --tlsv1.2 -o "$2" "$1"
  elif command -v wget >/dev/null; then wget -q --https-only -O "$2" "$1"
  else die "this needs curl or wget to download (sudo apt install curl)"; fi
}

[ "$(uname -s)" = Linux ] || die "the agent runs on Linux"
command -v systemctl >/dev/null || die "this needs systemd (Raspberry Pi OS, Debian, Ubuntu, Fedora... all have it)"
if [ "$(id -u)" != 0 ]; then
  [ $PIPED = 1 ] && die "this needs root: put sudo before bash, as in: curl -fsSL $RAW/server/install.sh | sudo bash"
  echo "This needs root: running it again with sudo."; exec sudo -E bash "${BASH_SOURCE[0]}" "$@"
fi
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
elif [ ! -f "$ROOT/Cargo.toml" ] || [ ! -d "$ROOT/shared" ]; then
  # no build and no source here: the release's own build, checked against the project's release key
  VER=${SATELLITE_VERSION:-}
  if [ -n "$VER" ]; then URL=https://github.com/$REPO/releases/download/$VER; else URL=https://github.com/$REPO/releases/latest/download; fi
  ASSET=satellite-agent-$ARCH
  TMP=$(mktemp -d); trap 'rm -rf "$TMP"' EXIT
  echo "Downloading ${VER:-the newest release} from github.com/$REPO."
  fetch "$URL/$ASSET" "$TMP/$ASSET" || die "couldn't download $URL/$ASSET (is there a release with a build for $ARCH?)"
  fetch "$URL/$ASSET.sig" "$TMP/$ASSET.sig" || die "couldn't download its signature ($ASSET.sig)"
  # the signature: "satellite-sig-v1 <base64>" over "satellite-update-v1\n<asset>\n<sha256 hex>\n", Ed25519
  KEY=$(fetch "$RAW/server/keys/update.pub" /dev/stdout 2>/dev/null | grep -v '^#' | grep -v '^ *$' | head -1)
  if [ -z "$KEY" ] || [ "$KEY" = NONE ]; then
    die "the project has no release key yet (server/keys/update.pub), so the download can't be checked"
  elif command -v openssl >/dev/null && openssl version 2>/dev/null | grep -q '^OpenSSL [3-9]'; then
    printf 'satellite-update-v1\n%s\n%s\n' "$ASSET" "$(sha256sum "$TMP/$ASSET" | cut -d' ' -f1)" > "$TMP/msg"
    sed -n 's/^satellite-sig-v1 //p' "$TMP/$ASSET.sig" | base64 -d > "$TMP/sig" 2>/dev/null
    # the raw 32-byte public key, wrapped as the DER that openssl reads (the fixed Ed25519 header)
    { printf '\x30\x2a\x30\x05\x06\x03\x2b\x65\x70\x03\x21\x00'; echo "$KEY" | base64 -d; } > "$TMP/pub.der" 2>/dev/null
    openssl pkeyutl -verify -pubin -inkey "$TMP/pub.der" -keyform DER -rawin -in "$TMP/msg" -sigfile "$TMP/sig" >/dev/null 2>&1 \
      || die "the download's signature doesn't match the project's release key: not installing it"
    echo "Signature checked."
  else
    echo "(OpenSSL 3 isn't here to check the signature; the download came over HTTPS from GitHub.)"
  fi
  chmod +x "$TMP/$ASSET"; NEWBIN=$TMP/$ASSET
else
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
  CLONED=$(sudo -u "$BUILDER" git -C "$ROOT" remote get-url origin 2>/dev/null | sed -nE 's#^.*github\.com[:/]([^/]+/[^/]+)$#\1#p' | sed 's/\.git$//')
  REPO=${CLONED:-$REPO}
  echo "Updates will come from github.com/$REPO."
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
  echo "On your PC, open Apogee, choose Add device, pick \"$NAME\" and type the code."
  echo "The setup (access mode, game server) continues in Apogee."
else
  echo "Already paired with a manager. To add another one: sudo satellite-agent pair"
fi
echo "Log: journalctl -u satellite-agent -f"
echo "Remove: $ME --uninstall"
