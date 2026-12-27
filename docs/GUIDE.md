# Apogee guide

Everything in detail: installing, setting up, using the app, and building. Apogee is the Windows app (called "the
manager" below); Satellite is its agent on each device. For the short version, see the
[README](../README.md). For how it's kept safe, see [SECURITY.md](SECURITY.md).

- [How it fits together](#how-it-fits-together)
- [Security in short](#security-in-short)
- [The agent on a device](#the-agent-on-a-device)
- [The Windows manager](#the-windows-manager)
- [Adding and setting up a device](#adding-and-setting-up-a-device)
- [Using it](#using-it)
- [Instances](#instances): [sandbox or process](#sandbox-or-process), [an address of its own](#an-address-of-its-own),
  [limits](#limits), [Rust on ARM](#rust-on-arm)
- [Mods: Carbon and plugins](#mods-carbon-and-plugins)
- [Files and the editor](#files-and-the-editor)
- [App settings](#app-settings)
- [Custom themes](#custom-themes)
- [Updating](#updating)
- [Building and testing](#building-and-testing)
- [Next](#next)

## How it fits together

- **Agent** (Satellite, `satellite-agent`): a single small program on the device. It runs the game server, keeps its console,
  measures the machine, and answers paired managers. About **5 MB of RAM**, idle or busy.
- **Manager** (Apogee, for Windows): a desktop app. It finds devices on your network, pairs with them, and
  shows the server, its console, a system terminal, files, live stats and the server's settings.

```
 ┌──────────── Windows PC ────────────┐        ┌────────────── Raspberry Pi ──────────────┐
 │ Apogee (Tauri app)                  │  TLS   │ satellite-agent  (systemd service)        │
 │  devices · overview · console ·     │◀──────▶│  ├─ game server on a pseudo-terminal      │
 │  terminal · files · settings        │ 47860  │  ├─ RCON → 127.0.0.1 only (game figures)  │
 └─────────────────────────────────────┘        │  └─ /proc, /sys (system figures)          │
                 ▲  mDNS: "_satellite._tcp"      └──────────────────────────────────────────┘
                 └───────────── finds devices on the local network
```

## Security in short

Built to be safe on a network you don't fully trust, your own LAN included. [SECURITY.md](SECURITY.md) has the
details.

- **Pairing needs the device.** A new agent shows a one-time code (`sudo satellite-agent code`) that the manager
  has to type. SPAKE2 turns it into a key without sending it, bound to both TLS certificates: an eavesdropper
  learns nothing, a guesser gets 5 tries, and a machine in the middle is detected.
- **Both sides pin each other's identity.** TLS 1.3 with Ed25519 certificates; a different device or manager is
  refused.
- **Paired device plus password.** Passwords are Argon2id hashes. Failed attempts are slowed down per address (up
  to 15 minutes), and everything is recorded in `/var/lib/satellite/audit.log`.
- **RCON never leaves the device.** It's bound to `127.0.0.1` with a password only the agent knows.
- **Servers in a sandbox.** A server that's broken into reaches its own folder and the internet, not the rest of the
  device or your network ([more](#sandbox-or-process)).
- **Two access modes, chosen once:**
  - *Server only*: the agent runs as the server's user, files are limited to the server folder, no system
    terminal or power actions.
  - *Full system*: the agent runs as root: files anywhere, system terminals (logged in as the user you choose, not
    root), restart and shut down. Choosing it takes one command on the device itself, with its sudo password.

  After setup no manager can change the mode, even with a stolen login: only `sudo satellite-agent reset-setup` on
  the device itself reopens the setup.

## The agent on a device

One command on the device downloads the newest release's agent, checks its signature against the project's
release key, and installs it:
```bash
curl -fsSL https://raw.githubusercontent.com/malyhin/apogee/main/server/install.sh | sudo bash
```
`... | sudo bash -s -- --uninstall` removes it; `... | sudo SATELLITE_VERSION=v1.0.0 bash` installs a particular
release. Running it again updates the program and keeps the setup.

Or, from a copy of the project (copied over, or `git clone`d), which also works without releases:
```bash
cd apogee
sudo bash server/install.sh
```
Use `bash`: copying from Windows loses the file's "executable" flag, so `./server/install.sh` says
"command not found". (The script also restarts itself in bash if started with `sh`.) With a ready-made build in
`server/bin/`, the `server` folder alone is enough; compiling needs `shared/` too.

The script only installs the agent:
- If `server/bin/satellite-agent-<arch>` exists, it's used; it comes from a release, together with its signature
  (`satellite-agent-<arch>.sig`), and without a good signature nothing is installed. Otherwise it's compiled on the
  device, and the script offers to install Rust: a few minutes on a Raspberry Pi, once.
- It offers to install `nftables` and `iproute2` if they're missing: servers need them to run in a sandbox.
- It installs and starts the `satellite-agent` service, and offers to open the port (47860) in `ufw` for your
  local network only.

At the end it shows the device's **name**, two Latin words such as *Aquila Ferox* (made from its key, so it's
always the same for that device), and the **pairing code**. Everything else happens in the manager.

`sudo satellite-agent uninstall` removes it, and so does `sudo bash server/install.sh --uninstall`. Running the install
again keeps the setup, the pairings and the account.

| command on the device | does |
|---|---|
| `sudo satellite-agent code` | the device's name and the current pairing code |
| `sudo satellite-agent new-code [MINUTES]` | a new pairing code (15 minutes, unless you say), to add another manager; `pair` is the same |
| `sudo satellite-agent status` | name, device ID, version, whether it runs, mode, paired managers, account, servers |
| `satellite-agent check-update` | looks for a newer release |
| `sudo satellite-agent update` | installs the newest release ([more](#agent-updates)) |
| `sudo satellite-agent start`, `stop`, `restart` | the agent, and its servers with it: they save and stop first. After `stop` it starts again with the device |
| `sudo satellite-agent logs` | the agent's log, the last 200 lines; `logs -f` follows it |
| `sudo -k satellite-agent allow-full` | allows full-system mode, for one setup within 15 minutes (`-k` has sudo ask for the password) |
| `sudo satellite-agent reset-setup` | forgets the mode and server choice; the next manager to connect sets it up again. Coming from server-only mode, managers have to pair again too |
| `sudo satellite-agent forget-managers` | unpairs every manager, and ends their connections |
| `sudo satellite-agent forget-manager ID` | the same for one of them (`status` lists them) |
| `sudo satellite-agent allow-addresses RANGE [VLAN]` | server-only mode: which addresses sandboxed servers may have, like `192.168.88.21-192.168.88.29`; without a range it lists them, `none` forgets them |
| `sudo satellite-agent reset-account` | deletes the account; the next pairing creates a new one |
| `sudo satellite-agent reset-all` | deletes everything the agent was told or remembers, and starts over |
| `sudo satellite-agent uninstall` | removes the agent; `--purge` deletes its settings too |

`update`, `reset-all` and `uninstall` ask before they do anything; in a script, `-y` answers yes.

**What `reset-all` deletes:** the access mode, paired managers, the account, the list of servers, schedules, alerts and
webhooks, the addresses allowed for sandboxes, the history, the console logs and the audit log. The device also gets a
new key, and with it a new two-word name: remove the old one in Apogee and add it again with the code shown. The port
stays. To only choose the mode and the server again, use `reset-setup`.

**What stays**, also with `uninstall --purge`: the servers' folders with their backups, and what's in the trash. If
backups or a trash are in the agent's own folder (`/var/lib/satellite`), it says so and leaves them there. A server that
was on the device is added again as *Rust already on the device* or *Another program*. A firewall rule the installer
added to `ufw` stays too.

## The Windows manager

Build it once (PowerShell). You need [Rust](https://rustup.rs) and the *Desktop development with C++* workload
from Visual Studio Build Tools. Windows 10/11 already have WebView2.
```powershell
cd $HOME\Documents\Projects\apogee\manager\src-tauri
cargo build --release
.\target\release\apogee.exe
```
The first build takes several minutes. It's a single `.exe`: copy it anywhere, or pin it. Its identity, paired
devices, settings and themes are kept in `%APPDATA%\dev.apogee.manager` (on its first start it takes the settings
and themes from Satellite's old folder, `dev.satellite.manager`; devices are added again). The first time it looks
for devices, Windows may ask whether to allow Apogee on private networks: allow it, or devices aren't found (typing the
address still works).

Icons, in `manager/src-tauri/icons/` (the drawings are in `source/`):
- `window-white.png` and `window-black.png`: the window's icon, which follows the taskbar: white on a dark taskbar,
  black on a light one (Windows' own mode, under *Settings → Personalization → Colors*).
- `icon.ico` (16 to 256 px) and `icon.png` (1024 px): the `.exe`'s own icon, shown in Explorer and when pinned.
  Windows can't switch this one with the theme, so it's the white version.

The logo in the sidebar is the SVG in `manager/ui/index.html`.

## Adding and setting up a device

1. **Add device:** pick it from the list (or type its address). Check that the manager shows the same two-word name
   the device showed, type the pairing code, create the account, and optionally give it a description (a note for
   you, kept only in this manager; it can be changed later on its connect page or in its Settings tab).
2. **Setup** (only the first time):
   1. *Welcome:* the device's details. On a Raspberry Pi still on a 16 KB-page kernel, a button switches it to the 4 KB
      kernel the Rust server needs (then restart the device and connect again).
   2. *Access:* server only or full system. Full system is confirmed in the last step, on the device.
   3. *Game server:* the choices follow the device's processor.
      - **Install Rust from Steam:** the device downloads the official Linux server with SteamCMD
        (about 10 GB; SteamCMD goes into the server user's `~/steamcmd`, and on Debian/Ubuntu the agent installs
        the 32-bit runtime it needs, `lib32gcc-s1`). The folder gets a `start.sh` and a `server.env` (name,
        players, map size, seed).
      - **Rust already on the device:** a folder with `RustDedicated`; it gets a `start.sh` and `server.env` if
        it has none.
      - **Another program:** a folder and a command.
      - **None** (full mode only).

      Then: the user it runs as (never root), whether it starts with the device, whether it restarts after a crash, and
      whether it runs in a sandbox (suggested) or as a process.
   4. *This device:* the name shown in the manager and, in full mode, the user the terminals log in as.
   5. *Finish:* for full system, run the command shown (`sudo -k satellite-agent allow-full`) on the device; the button
      unlocks a moment later. Then the agent writes its settings, restarts in the chosen mode, and the manager
      reconnects by itself.

## Using it

Clicking **Apogee** at the top of the sidebar always goes back to the dashboard. In the sidebar, a connected
device lists its **instances** under it, with a running one's FPS. An instance's Settings (**In the sidebar**) choose
what's shown there: FPS, players, uptime, memory, CPU and entities, as many as you like.

The device itself has four tabs:
1. **Overview:** a card for each instance (state, ports, players, a Start or Stop button; click one to open it),
   **New instance**, and the system's CPU, memory, swap, temperature, network and disks, every 2 seconds. Point at a
   chart to read a moment. **Details** expands it: average, highest and lowest, each CPU thread, the load, and which
   instances use how much.
2. **System terminal** (full mode): login shells on the device, in tabs. **+** adds one (numbered from the lowest
   free number), **×** closes one.
3. **Files:** see below.
4. **Settings:** change the password, the device's description and details, restart or shut down the device
   (full mode), and forget the device.

Each instance has its own four:
1. **Overview:** start, stop, restart or kill it (with a confirmation, which can be turned off), whether it starts
   with the device and restarts after a crash; one chart (server FPS, CPU or memory) beside its figures (players,
   entities, memory, CPU, threads, uptime); its ports and folder.
2. **Console:** the server's own console, scrollback included. Typing works while it runs.
3. **Files:** the device's Files tab, opened at the instance's folder.
4. **Settings:** name, description, command, user, ports, security, `server.env`, copying and moving, deleting. **Save**
   is greyed out until something changes. Leaving with unsaved changes (another tab, instance or device, the
   dashboard, the app settings, disconnecting, or copying, moving or deleting) asks first: save, discard or stay.

## Instances

An instance is one game server: a folder, the command that starts it, the user it runs as, and its ports. It has a
**name** (anything, shown everywhere) and an **identity**: lowercase letters, digits and dashes, unique on the
device, like `weekly-wipe`. The identity names its folder (a new instance's folder is `<location>/<identity>`), its
console logs and its settings on the device, and shows beside the name at the top of its page. It follows the name
as you type until you type it yourself. It can change in the instance's Settings while the instance is stopped:
the folder is renamed with it (if the folder had a name of its own, you're asked whether to rename it), and its
console logs move along. A
device runs as many as its memory allows. The server set up with the device becomes the first instance (devices
set up before instances existed are converted on the agent's first start, with their ports read from
`server.env`). The list is kept in `/var/lib/satellite/instances.json`.

**New instance** (device overview) asks for a name, its identity, the game and a location:
- **Rust:** download it from Steam into the folder, or use a folder that's already there. (On ARM: see
  [Rust on ARM](#rust-on-arm).)
- **Another program:** any server started with a command. A folder that doesn't exist yet is made empty.

Folders go next to the first instance's folder by default; in server-only mode they must be inside it.

Installing (downloading from Steam) runs in the background: **Continue in the background**
closes the progress window, and the install shows under the device in the sidebar and as a card on its overview,
with its progress. Clicking either opens the window again. It shows the latest line; **Show details** shows the
whole log. When it's done, the instance is added and a message offers to open it; if it fails, the window says why
and **Change and try again** reopens the form as you filled it in. Disconnecting stops the manager following an
install (the device may still finish it; add the folder as an instance afterwards).

**Ports.** Each instance has its own: for Rust a game, RCON, query and Rust+ app port (28015, 28016, 28017, 28082
by default). You type them yourself; **Pick free ports** asks the device for a set that no instance has and
nothing on the device is using right now (Rust's step by 100: 28115, 28215, …). The window warns when two
instances share a port, and the device refuses to start an instance while another running one uses its ports,
or while anything else on the device holds them. Rust starts with these, whatever `server.env` says; its
`SERVER_PORT` only counts when you run `start.sh` by hand. Any program also gets them as `SATELLITE_PORT_GAME` and
so on. (Up to 1.0.2 a Rust server used the game and query ports from `server.env` instead. A `start.sh` from then is
corrected at the next start, and the console says so: check that the ports in Settings are the ones you want. If you
wrote `start.sh` yourself with a port in it, the console tells you what to put there.)

**Copy** (instance settings) makes a full copy on the same device: the whole folder, map and saves included, as a
new instance with its own name, folder and ports. It has to be stopped first.

**Copy to another device / Move to another device** sends the instance to another device this manager is
connected to. The manager introduces the two devices: it tells the receiving device to expect the sending
device's ID with a one-time token (valid 15 minutes), then tells the sending device to connect to it. The sending
device connects to the receiving device's agent port directly, over TLS with both devices' certificates pinned,
and streams the folder; the receiving device checks a SHA-256 of everything before adding the instance. The files
never pass through the PC. A move removes the instance from the first device afterwards (its folder goes to the
trash there). An ARM device only takes Rust on a branch that has a server for it (see [Rust on ARM](#rust-on-arm));
another program can go anywhere (it's up to you whether it runs there). Moved and copied instances arrive with "start
when the device starts" off.

Deleting an instance (it has to be stopped) either keeps its folder or moves it to the trash.

### Sandbox or process

Each instance runs in one of two ways, chosen when it's made and in its Settings, under **Security**:
- **Sandbox** (suggested): the server reaches its own folder and the internet. If someone breaks into it, they don't get
  at the rest of the device, nor at other machines on your network. Players connect as usual, also from your own network.
- **Process:** an ordinary program of the user it runs as. It can reach everything that user can, and your network. Choose
  it for a server that needs something outside its folder, such as a database on another machine.

Stop the server to switch; it works both ways, as often as you like, and its files stay as they are. Instances made
before Apogee had sandboxes stay processes until you switch them. Going back to a process asks first: if the server was broken into
meanwhile, what was left in its folder gets that wider reach.

Good to know:
- Inside, the server's folder is `/server`. Paths in the instance's command are translated; ones written into the
  server's own settings have to be relative, or start with `/server`.
- The folder needs to be the server's own (not a home folder, nor one with another instance in it), without links that
  lead out of it. If there are any, the console names them at the start.
- It needs Linux 5.12 or newer, cgroup v2, `nftables` and `iproute2`: Debian 12 and 13, Ubuntu 22.04 and newer and
  Raspberry Pi OS 12 and newer do. If something's missing, the choice says what.

How it works, and what it doesn't protect from: [SECURITY.md](SECURITY.md#the-sandbox).

### An address of its own

A sandboxed server normally shares the device's address. It can have **one of its own** instead, so that each server is
its own machine on your network: its own line in the router's list, the usual ports for every server (all its ports are
its own), and rules for just that one. You don't need a DMZ or VLANs for it.

In the instance's Settings, under Security, choose **Address: One of its own** and type an address that:
- is on the device's own network (if the device is `192.168.88.20`, something like `192.168.88.21`);
- nothing else uses, and the router doesn't hand out by itself: outside its DHCP pool (MikroTik: `/ip pool print`).

Then forward the server's ports to that address on the router, instead of to the device's. In server-only mode the device
has to allow the address first; the page shows the command to run there. You can allow a whole range at once.

- The device needs a cable: Wi-Fi lets a machine have only one address. On Wi-Fi, the choice says so.
- The device itself can't connect to the server's address (that's how such addresses work); everything else can.
  Apogee's console, RCON, players and reachability work as usual.
- A copy of the instance starts out with the device's address, as two can't share one.

With a VLAN number under **Advanced**, the server is on that VLAN instead: for a network the router keeps apart from
yours, a DMZ. [DMZ.md](DMZ.md) has the steps, for MikroTik in particular.

### Limits

Each instance can have a memory limit (in GB) and a CPU limit (in CPU threads: 2.5 is two and a half threads'
worth), in its Settings; both are off by default and apply at the next start. The limit covers the server and
everything it starts. Past the memory limit the device swaps the server's memory out, and stops the server if that
isn't enough (with "restart after a crash" on, it comes back); the CPU limit only slows it down. The console says at
each start which limits apply.

Limits use the kernel's control groups (cgroup v2): the agent's service manages the groups under its own
(`Delegate=yes` in its systemd unit, added by server/install.sh), one per instance. Where that isn't possible, the
instance's Settings say why and the instance runs without limits:
- an older system with cgroup v1;
- a kernel with the memory controller turned off: on a Raspberry Pi, add `cgroup_enable=memory` to
  `/boot/firmware/cmdline.txt` and restart;
- the agent not running as its service.

### Rust on ARM

Facepunch's new engine has a server for 64-bit ARM, and Apogee installs it from Steam as on any PC. What's different:
- **The branch:** the normal game has no server for ARM yet, `new-engine-release` has, so an ARM device gets that one.
  Players need the same branch of the game to join.
- **The processor** has to be ARMv8.1 or newer, as in a Raspberry Pi 5: Steam's own programs don't run on older ones,
  such as a Pi 4's.
- **The kernel** has to use 4 KB memory pages. Raspberry Pi OS uses 16 KB ones on a Pi 5; the first step of the setup
  offers to switch.
- **Moving a server from a PC:** switch it to `new-engine-release` there first, then copy or move it.

Up to 1.2.1, Apogee ran Rust on ARM from a package made on a PC (`ferrite-arm64.tar.gz`). That's gone: install the
server from Steam as a new instance.

## History

Each device keeps, for as long as its Settings say (**History on this device**: off, 1 day, 3 days, 1 week,
2 weeks, 1 month or 3 months; 1 week to start with):
- **Stats:** the system's CPU, memory, temperature and network, and each running instance's CPU, memory, server
  FPS and players, as one-minute averages (about 0.3 MB a day). The charts on the overviews then offer 1 h, 6 h,
  24 h, 7 days, 30 days and 90 days next to Live, as far back as stats are kept. Gaps are times the device or the
  instance was off.
- **Console logs:** everything each instance's console shows, one file a day (at most 256 MB a day). In an
  instance's Console tab, **Logs** lists the days: read one (the end first, **Load earlier** for more), search
  every day at once, or save a day to the PC as a text file. Colour codes are taken out, a line that redraws
  itself shows as it last looked, and the status Rust keeps redrawing (fps, entities, bandwidth) is left out.

Lowering either setting, or turning it off, deletes what's older at once (it asks first); otherwise older days go
every hour. Deleting an instance deletes its logs. Days are the device's own (its time zone).

## Looking after servers

The device does all of this on its own (schedules and alerts run whether the manager is open or not); the manager
shows it. Each instance has **Players**, **Backups** and **Schedules** tabs (and [**Mods**](#mods-carbon-and-plugins)), and its Overview has **Game
version**, **Wipe** and **Can players reach it?**. Each device has an **Alerts** tab, and its Settings have
**Agent updates** and **Diagnostics**. Long jobs (backups, restores, updates, wipes) show in Activity at the bottom
of the sidebar and on the instance's own pages. The requests behind them: [AGENT-API.md](AGENT-API.md) (also
usable with `satellite-cli do`). An agent from before this doesn't have them: the manager hides these tabs and
says to reinstall the agent once.

- **Backups** in `.backups/<identity>/` beside the instances (so they show in Files and can be downloaded). A
  running Rust server saves first and keeps running. "Saves" holds the world, player data, plugins and settings;
  "full" the whole folder. Restoring takes a "before-restore" backup first. The newest 10 automatic backups are
  kept per instance (changeable; manual ones are never deleted automatically).
- **Game updates** for Rust through SteamCMD, on a branch of your choice per instance (public,
  staging, aux…), with an "is there an update?" check that lists every branch and its latest build. **New instance** can install from
  any branch too (**Show all branches** asks Steam for the list). With **Check for updates before starting** (in
  New instance and the instance's Settings), each start asks Steam first and installs what's new; Stop cancels
  it, and without an answer from Steam the installed build starts. Restarts after a crash don't check.
- **Wipes:** the map (and its entities and player positions), optionally blueprints, optionally a new seed.
  Player identities, Rust+ pairings and the server's cfg/ stay.
- **Schedules** run by the device: restart, start, stop, backup, update (optionally only when there's a new
  build), check for updates, wipe (optionally updating first), or a command. Daily, on chosen weekdays, on the
  n-th weekday of the month (Rust's forced wipe: the first Thursday), or every few hours; in the device's local
  time. Players are warned in game beforehand (for example 30, 10, 5 and 1 minutes before).
- **Alerts** to a Discord channel and/or any webhook, and kept on the device for the manager: a crash, a server
  that didn't come back (after a restart, update or wipe), a failed scheduled task, a nearly full disk (90%), a
  hot device (80 °C), an available update, an agent update (or its rollback). The manager shows new ones at the
  bottom of the window and as Windows notifications while it's in the background (both can be turned off in its
  Settings), counts unread ones on the Alerts tab, and, on connecting, tells you about any that came while it
  was closed. The Alerts tab clears them: one (**×**), the ones you select, or all. They're gone from the device then.
- **Reachability:** asks Steam whether it lists the server at the device's public address, and if not, which
  ports to forward to which address.
- **Players** over RCON: who's online, kick, ban and unban, owners and moderators, any command, and the
  chat as it happens (to read).
- **Diagnostics:** one file for a bug report, secrets left out.

## Mods: Carbon and plugins

Rust servers have a **Mods** tab. (Oxide isn't installed by Apogee.) An agent from before this doesn't have it, and
one up to 1.2.1 can't install Carbon on Rust's new engine: update the agent.

- **Carbon** ([carbonmod.gg](https://carbonmod.gg)) is a free modding framework, made by the Carbon community; it
  also runs most plugins made for Oxide. **Install Carbon** has the device download the build for the server's
  branch from Carbon's GitHub releases and check it (SHA-256). It adds a `carbon` folder and three files beside
  the server and changes none of the game's own. A running server is stopped for it and started again; the
  download is finished before that, and a backup is taken first unless you say no.
- **Updating:** Carbon updates itself each time the server starts, so after a game update a restart is usually
  enough. **Update** (or **Reinstall**) replaces Carbon's own files and keeps the plugins, their data and all
  settings.
- **Start the server with Carbon** off starts the plain game, with everything left in place: the quick way to see
  whether a problem comes from the mods. **Remove** moves Carbon to the trash, with the plugins only if you ask.
- **Rust's new engine (Ferrite)**, on Steam's `new-engine` branches, has a Carbon build of its own, and Apogee picks
  it by itself. For now they're test builds, which Carbon recommends for test servers. Most plugins work as they are;
  the ones that dig into Unity or patch the game may need an update by their author.
  - The server's build has to be able to load Carbon: `new-engine-release` can since late December
    2026. If it's too old, the tab says so: update the game.
  - A server that moves to the new engine or back needs **Install Carbon** once more. The plugins, their data and the
    settings stay.
- **If the server runs without it,** the tab says so. Its log (`carbon/logs/Carbon.Preloader.log`) says why;
  after a game update it's usually that Carbon has no new build yet. (In a sandbox, Carbon needs agent 1.2.1 or
  newer: 1.2.0's sandbox kept it from loading, with "Patching exception" in the log.)

**Plugins.** Get `.cs` files from the sites you trust and drop them anywhere on the tab, or use **Add plugins**.
There's no download manager. A running server loads them at once, without a restart.
- A file is named after the plugin inside it, so `Kits (1).cs` replaces `Kits.cs`. A saved web page, an archive
  or a .dll is refused, and you're told why.
- The list shows each plugin's version and author, whether it runs, the compiler's errors if it doesn't, and
  marks plugins that take more than 2% of the server's time as slow.
- The switch turns a plugin off (its file waits in `carbon/plugins/backups`). **Settings** opens its file
  (`carbon/configs/<Name>.json`, there once it has run) in the editor; after saving, **Reload** makes it count.
- **⋯** has the source, the way back to the version before (the last three are kept in `carbon/old-plugins`) and
  **Remove**, with Undo. A removed plugin's settings and data stay.
- A plugin is a program: it can do on the device whatever the server's user can. Only add ones you trust.

**Carbon's settings** are the ones in `carbon/config.json` you're likely to want; **Edit the file** has the rest. A
running server takes most of them right away; the others say they count from the next start. **List as modded** is on
by default: Facepunch asks it of servers whose plugins change the game. Carbon's own RCON switch isn't
offered, because without RCON Apogee can't see the players or the plugins. Permissions and groups are set with
Carbon's console commands (`c.grant`, `c.group`…) for now.

## Agent updates

Agents update themselves from signed builds: from the GitHub release (the device downloads it) or sent by the
manager (for devices without internet: the PC downloads the release and sends it). Check from the device's
Settings → Agent updates; the repository releases come from is built into release builds, or set in the app's
Settings → Updates. The manager reconnects by itself once the new agent is up. On the device itself,
`satellite-agent check-update` looks for one and `sudo satellite-agent update` installs it, from the repository the agent
was built for, with the same checks. Only builds signed with the release key (`server/keys/update.pub`) are
installed, and never one older than what's there. The new agent must run on the device before it replaces the old one, and if it then fails to start
five times within five minutes, the device goes back to the previous agent by itself. Installing the agent once
with this version of server/install.sh sets this up (it adds small services: one installs a checked update, one rolls
back, and one starts sandboxed servers; an update adds what an earlier version didn't have). Making releases: [RELEASING.md](RELEASING.md).

## Files and the editor

The device's files: in server-only mode the server folder and nothing else; in full mode, everything.

- **Browse** with the path bar, double-click to open, Backspace to go up. Click, Ctrl-click and Shift-click
  select; Ctrl+A selects all.
- **Search** (Ctrl+F) finds files and folders by name, in the open folder and all the ones in it. `*` stands for
  anything: `*.json`. What's found can be opened, moved, renamed and so on right there; right-click, **Show in its
  folder** goes to it. Esc ends the search.
- **Upload:** drop files or whole folders from Windows onto the list, or onto a folder in it, or use **Upload**.
  Something with the same name is only replaced after you agree.
- **Download:** select, then **Download** (or right-click). One file saves as itself; several, or a folder, save
  as one .zip, built on the PC as it arrives. A Save dialog asks where; every file is checked with SHA-256.
- **Move and copy:** drag items onto a folder or onto a part of the path above (hold Ctrl to copy), or use
  Ctrl+C / Ctrl+X and Ctrl+V.
- **Rename** (F2), **New folder / New file**, **Unpack here** for .zip, .tar, .tar.gz, .tgz, .tar.xz and .tar.bz2
  (an archive with one top folder unpacks as that folder; anything else goes into a new folder named after it, so
  nothing is overwritten or spilled). .tar.xz and .tar.bz2 need `xz` and `bzip2` on the device.
- **Delete** moves to a `.satellite-trash` folder near the item (beside the server, in a home folder, or the
  agent's own), with **Undo** right after. **Trash** opens it; items there can be moved back or deleted for good.
- **Edit:** text files open in an editor beside the list, the one VS Code uses (Monaco): syntax colours for C#,
  Lua, JSON, YAML, INI, shell, Python and more, find and replace, multiple cursors, tabs. **Ctrl+S** saves
  straight to the device. If the file changed on the device since you opened it (the server rewrote its config,
  say), saving asks first: keep yours, or reload theirs.

## App settings

The settings button at the bottom of the sidebar opens the app's own settings:

- theme (light, dark, or follow Windows) and a [custom theme](#custom-themes);
- interface size, from 50% to 150% (100% is the standard), and the sidebar's width (or drag the sidebar's edge;
  a double-click on the edge resets it);
- what opens at start (the dashboard or the last device), and whether the dashboard lists devices on the network
  that aren't added;
- terminals: text size, scrollback, blinking cursor;
- editor: text size, line wrap, minimap;
- overview: how far back the charts go, °C or °F;
- a confirmation before stopping, restarting or killing a server, and crash alerts;
- updates: a newer Apogee, or back to an earlier one (see [Updating](#updating)), and the GitHub repository releases
  come from.

They're kept in `settings.json` next to the paired devices.

## Custom themes

Under **Settings → Custom theme**: presets (Midnight, Moss, Graphite, Ember, and Green Forest in three variants)
or your own, each shown as a small preview. **New theme** (or **Edit**) opens an editor beside the window, so every
change shows as you make it:

- **Colours and type:** accent, text, backgrounds, lines, the status colours, and any installed font for text,
  titles and code.
- **Parts:** buttons, main buttons, the sidebar, cards, text fields, the selected tab, dialogs, terminals and more.
  Each can have a background that is a colour (with transparency), a gradient (straight or round, up to five
  colours), or a picture: filling it, fitted, tiled, stretched, or **a part of it**, chosen by dragging inside a
  frame shaped like that part and zooming. A tint over a picture keeps text readable. Text, border colour and
  corner roundness too. **Pick a part** lets you click anything in the window to edit it.
- **CSS:** anything else, in the same editor as files; it applies after the rest.
- **Preview:** how the theme looks in the list: its background, and the name's colour, font and box.

Themes are saved in `themes/` next to the paired devices (pictures are shrunk and stored inside the theme).
**Export** writes a `.apogee-theme.json` to share; **Import** reads those (and `.satellite-theme.json` from before
the rename), or plain `.css` files the way Vencord themes are shared. Making one, step by step, with an example:
[ThemeGuide.md](ThemeGuide.md).

## Updating

Update the agent and the app together: they speak the same protocol version, and the app says which side to
update if they don't match. Both install signed releases from GitHub (making them: [RELEASING.md](RELEASING.md)).

**The app:** the app's Settings (the button at the bottom of the sidebar) → Updates → **Check for updates**, then
**Update and restart**. It downloads the new `Apogee.exe` next to the one that's running, checks its signature and
that it runs on this PC and is newer, then takes its place and opens again. It asks first if a file isn't saved or
an upload, download or install is still going. Devices ask for their password again; the game servers don't
notice. If the new version's window doesn't open within a minute, the old version comes back and says why. The
app has to be in a folder you can write to (not `Program Files`, unless you replace the `.exe` by hand). Versions
up to 1.0.1 can't do this yet: replace their `.exe` once with the one from the release's page.

**Back to an earlier app:** if a new version gives you trouble, **Go back…** in the same place lists the earlier
releases and installs the one you choose, the same way and with the same checks. 1.0.2 is the oldest it goes back
to, the first version that can update itself. Paired devices, settings and themes stay; the agents on your devices
keep their version.

**The agents:** each device's Settings → **Agent updates**, once the device runs an agent with updates. The agent
restarts for it: running servers save and stop, and the ones that **start when the device starts** come back by
themselves. Start the others again.

Otherwise, from PowerShell on the PC, copying the project to the device and reinstalling the agent:
```powershell
tar -czf $env:TEMP\apogee.tgz --exclude=target --exclude=.git -C $HOME\Documents\Projects apogee
scp $env:TEMP\apogee.tgz mike@raspberrypi:~
ssh -t mike@raspberrypi "tar -xzf apogee.tgz && rm apogee.tgz && cd apogee && sudo bash server/install.sh"
```
(With the repository on GitHub, `git pull && sudo bash server/install.sh` on the device does the same.) Then
rebuild the app with `cargo build --release` in `manager/src-tauri`.

## Building and testing

```bash
cargo test                               # protocol, pairing, files, transfers, unpacking, store
cargo build --release -p satellite-agent # the agent
cargo build --release -p satellite-cli   # a command-line manager, for tests and scripts
```
`satellite-cli` covers the same ground as the app:
- `pair ADDR CODE USER PASS`
- `do ADDR USER PASS '{"op":"list_instances"}'` (any request; jobs are followed to the end)
- `console` / `shell ADDR USER PASS SECONDS TEXT` (`SATELLITE_INSTANCE=id` picks the instance's console)
- `upload ADDR USER PASS LOCAL REMOTE` / `download ADDR USER PASS REMOTE LOCAL`
- `stats`
- `discover`

`manager/test/mock.js` is a stand-in backend (with a small in-memory file system) for looking at the UI in a plain
browser: serve `manager/` with any static server and open a page that loads it before `app.js`. Its options (an x86-64
device, one with Carbon on it) are `window` variables, described in the file.

## Next

- **Backups elsewhere:** to another device, a folder on the PC, or Google Drive, OneDrive or Dropbox.
- **Mods:** permissions and groups, and Oxide.
- **More games**, as game types next to Rust.
- **Web version:** the same UI served on your local network by a small server, built on `shared/core`.
