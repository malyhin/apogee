# Security design

## What it protects against
- **Other devices on the same network.** Phones, TVs, guests, a compromised laptop. They can see the agent's port
  and its mDNS announcement, but can't pair without the code, can't log in without pairing, and can't read the
  traffic.
- **Someone pretending to be your device or your manager.** Both sides pin each other's certificate fingerprint
  after pairing. A replaced device, or a machine in the middle, fails the TLS check, and the manager says the
  device's identity changed.
- **A stolen manager password on its own.** It's useless without the manager's private key, which never leaves
  the PC. A stolen password together with the PC is the case to watch: then `sudo satellite-agent forget-managers`
  on the device revokes everything.
- **Escalation through the manager.** The access mode is chosen once, during setup, by the first manager that pairs
  (with the code shown on the device). After that the agent refuses every setup operation; only
  `sudo satellite-agent reset-setup` on the device reopens it. In server-only mode the agent runs as an ordinary
  user, with `NoNewPrivileges` and a read-only system.
- **A fake device.** Before you type the code, the manager shows the device's two-word name, which is made from the
  device's key; the same name is printed on the device. The pairing itself (SPAKE2, bound to both TLS keys) fails
  if anything sits in between.
- **Before setup** the agent runs as root and accepts only pairing, login and the setup steps (listing users,
  receiving and unpacking the server package into a folder owned by the chosen user, switching the Pi kernel).
  It accepts the package only after login, checks its SHA-256, refuses archives with absolute paths or `..`,
  and unpacks without keeping the archive's owners.

It does not protect against someone with root on the device itself, or with control of your PC.

## Pairing in detail
1. The agent creates an Ed25519 key and a self-signed certificate on first start. The device ID is the SHA-256
   of that certificate.
2. Pairing opens with a code: 8 characters from a 32-character alphabet (40 bits). It's valid for 24 hours on a
   new device, 15 minutes when made with `satellite-agent pair`, and for one successful pairing.
3. The manager connects with TLS 1.3, accepting whatever certificate the device presents and recording it. The
   device always asks for the manager's certificate, and TLS proves the manager holds its key.
4. SPAKE2 (Ed25519 group): both sides derive a key from the code. The code itself never crosses the network, and
   each attempt allows exactly one online guess.
5. Key confirmation: each side sends `HMAC-SHA256(key, role ‖ device fingerprint ‖ manager fingerprint)`, using
   the fingerprints *as it saw them in TLS*. A machine in the middle would present different certificates to each
   side, so the MACs wouldn't match. Five wrong codes invalidate the code.
6. On success the device stores the manager's fingerprint, and the manager stores the device's. A new device then
   gets its account, created over the same connection.

## Sessions
- TLS 1.3 only; rustls with the *ring* provider.
- **Before login, only pairing is accepted.** Anything else closes the connection, and unauthenticated
  connections are dropped after 2 minutes.
- **Passwords:** Argon2id (19 MiB, 2 passes), checked in constant work whether or not the user exists. They need
  at least 8 characters. Failures are throttled per address.
- **Every action is recorded** in `/var/lib/satellite/audit.log`: pairings, logins (failed ones too),
  start/stop/kill, file writes, terminals, password changes and power.

## The game servers (instances)
- **Never root.** Each instance runs as its configured user; the agent refuses `run_as = "root"`, and refuses to
  start an instance as root. In server-only mode every instance runs as the agent's own user, and its folder must
  be inside the server folder.
- **Ports.** An instance doesn't start while another running instance uses one of its ports, or while the port
  can't be bound on the device; ports below 1024 are refused.
- **Limits.** With `Delegate=yes`, systemd hands the agent's service its own cgroup subtree: the agent moves itself
  into `agent/` and puts each instance in `i-<id>/` with `memory.max` and `cpu.max`. The new process joins its
  group itself before it switches user or runs anything, so the limit covers all it starts. The agent can only
  manage groups under its own service; nothing else on the device.
- **RCON is local.** For Rust, the agent passes `FERRITE_RCON_IP=127.0.0.1` and a 128-bit random password
  (`/var/lib/satellite/rcon.secret`, mode 0600). `start.sh` uses them, so RCON listens on the loopback interface
  only.
- **The native Rust server (x86-64)** gets the same three variables; its `start.sh` passes them to
  `RustDedicated` as `+rcon.ip`/`+rcon.port`/`+rcon.password`. Command lines are visible to other accounts on the
  device (`ps`), so another local user could read the RCON password; it still only works from the device itself.
- **SteamCMD** (x86-64 setup) is downloaded from Valve's CDN into the server user's home and runs as that user,
  never as root. The agent only runs `apt-get install lib32gcc-s1` as root, and only during setup.
- **Files:**
  - in server-only mode, every path is resolved (symlinks included) and must stay inside the server folder;
  - text edits keep the original file's owner and permissions;
  - new files and folders, uploads, copies and unpacked archives belong to the owner of the folder they land in
    (when the agent runs as root), not to root;
  - deleting moves to a `.satellite-trash` folder; only items already in a trash can be deleted for good, and the
    server folder itself (server mode) or `/` can't be moved or deleted;
  - unpacking checks every entry first and refuses archives with absolute paths or `..`; links inside zip files are
    skipped, and tar runs with `--no-same-owner`;
  - downloads are files only, sent in pieces with a SHA-256 the manager checks; every download, upload, rename,
    move, copy, unpack and deletion is in the audit log.

## Mods

- **Plugins are programs.** Carbon and its plugins run inside the game server, as the server's user, with everything
  that user can reach: the server's folder, its RCON password, the network. Never root, and in full mode not the
  rest of the device beyond that user's rights; but in server-only mode the agent runs as the same user, so a
  hostile plugin could read the agent's own files too. Only add plugins you trust.
- **Carbon isn't signed.** The device downloads it over HTTPS from Carbon's GitHub releases and checks the SHA-256
  GitHub gives for it. That catches a broken download, not a release someone else put there. Once installed, Carbon
  updates itself from its own servers when the server starts, unless that's switched off in its settings; Apogee doesn't
  check those updates.
- **What the agent accepts:** the archive's entries are checked before anything is unpacked (only Carbon's own
  names, no links, no absolute paths or `..`). Files are written as the server's user, also when the agent runs as
  root, so a link planted in the server's folder can't lead a write elsewhere. Plugin names can't contain a path.
- Installing, removing, plugin changes and settings are in the audit log.

## Transfers between devices

Copying or moving an instance to another device goes straight from one agent to the other; the manager only
introduces them, over the two connections it already has (each pinned and logged in):
1. The receiving agent is told (`PeerReceive`) to expect a connection from the sending device's certificate
   fingerprint, with a random token of at least 32 characters, within 15 minutes. It checks the game fits its
   architecture, the ports and the folder (new, and allowed in its mode) first.
2. The sending agent is told (`PeerSend`) to connect to the receiving device's addresses, pinning its fingerprint,
   with its own device certificate as the TLS client certificate.
3. The receiving agent accepts that connection only for the expected fingerprint and token, once; nothing else is
   allowed on it but the transfer. The folder comes as a tar stream (unpacked with `--no-same-owner` into a new
   folder, then given to the instance's user), followed by its SHA-256, which must match before the instance is
   added. A failed or refused transfer removes what was unpacked.

Both sides write the transfer to their audit logs. A stolen token is useless without the sending device's private
key, and a manager can only start a transfer between devices it's logged in to.

## Agent updates

- **Only signed builds.** The release key's public half is built into the agent (`server/keys/update.pub`); the private
  half is a GitHub secret used by the release workflow. The signature covers the build's name and SHA-256, so a
  build for one CPU can't pass for another. An agent built without a key refuses every update.
- **No root for the agent.** The agent only checks a build and leaves it in `<state>/update/`. A root service
  (`satellite-agent-update`, started by a systemd path unit) runs the *installed* agent as `apply-update`: it
  copies the build where only root can write, checks the signature again on that copy (the agent's user can't
  swap it after the check), keeps the current program as `.old` and swaps the new one in.
- **Rollback.** If the new agent fails to start five times within five minutes, systemd runs
  `satellite-agent-rollback`, which restores `.old`, only within 15 minutes of an update.
- **Sent by the manager.** For a device without internet, the manager downloads the release on the PC and
  uploads it; the device checks the signature the same way, so a PC can't install anything unsigned either.
- **Where it comes from.** Downloads come from `github.com/<repo>/releases` over HTTPS (the repository is built
  into the agent, or named by the manager); the signature is what's trusted, not the download.

## App updates

- **Only signed builds.** The app checks `Apogee.exe` from a release like the agent checks its own: the same
  release key (its public half is built into the app too), over the file's name and SHA-256, so an agent's build
  can't pass for the app. Nothing is written to disk before the signature is good, and it's checked once more right
  before the new file takes the old one's place.
- **Only the version you asked for.** The signature doesn't cover the version, so an old release is validly signed as
  well. The app asks the checked build for its version: an update must be newer than the app itself, and going back
  must give exactly the version you chose. It never goes back past 1.0.2.
- **Rollback.** The old version stays until the new one's window is up (a minute at most), and goes back if it isn't.
- **What it doesn't protect from.** The app runs as you, from a folder you can write to: a program already running
  as you could replace `Apogee.exe` with or without updates.

## Outside connections

The app connects to your devices, and to GitHub when you check for or install an update.

The agent connects out only for these, each when asked or set up: GitHub (agent updates, Carbon), Steam's CDN and
SteamCMD (installing and updating the game), `api.ipify.org` or `icanhazip.com` and Steam's web API
(reachability), and the webhook addresses in the alert settings. Webhook addresses are secrets (anyone with one
can post to that channel): the manager only ever sees them shortened. Alerts carry the device's and instances'
names and the message, nothing else.

A server with Carbon also connects by itself: to Carbon's servers and GitHub for its updates, and to send usage statistics
(they can be switched off in the Mods tab). Plugins connect wherever they like.

## RCON commands and players

Player actions, messages and any RCON command from the manager are written to the audit log. Players' IP
addresses (from `playerlist`) go to the manager only when it asks, as the game shows them.

## Files on the device

| path | contents | permissions |
|---|---|---|
| `/etc/satellite/agent.toml` | settings | root, readable by the agent's group (640) |
| `/var/lib/satellite/identity.key` | the device's private key | agent user only (600) |
| `/var/lib/satellite/managers.json` | paired manager fingerprints | 600 |
| `/var/lib/satellite/users.json` | account and Argon2id hash | 600 |
| `/var/lib/satellite/pairing.json` | current pairing code | 600 |
| `/var/lib/satellite/rcon.secret` | local RCON password | 600 |
| `/var/lib/satellite/instances.json` | the instances: folders, commands, users, ports, limits | 600 |
| `/var/lib/satellite/history/` | one-minute stats averages, a file a day | 700 (files 600) |
| `/var/lib/satellite/logs/<instance>/` | console logs, a file a day: everything the server printed, which can include player names, chat and IPs | 700 (files 600) |
| `/var/lib/satellite/history.json` | how long stats and logs are kept | 600 |
| `/var/lib/satellite/schedules.json` | schedules | 600 |
| `/var/lib/satellite/alerts.json` | alert settings, webhook addresses included | 600 |
| `/var/lib/satellite/alerts.jsonl` | the last 300 alerts | 644 (in a 700 folder) |
| `/var/lib/satellite/update/` | an update being installed, and the last one's result | 755 (in a 700 folder) |
| `<instances>/.backups/<identity>/` | backups and their descriptions | owned by the instance's user |
| `/var/lib/satellite/audit.log` | the audit trail | 600 |
