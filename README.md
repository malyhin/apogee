# Apogee

Run and manage game servers on a Raspberry Pi or a Linux PC (arm64 or x86-64), from a Windows app.

Apogee has two parts. **Satellite**, a small agent on the device, keeps the game servers running, holds their
consoles and measures the machine, in about 5 MB of RAM. **Apogee**, the app on your PC, finds devices on your
network, pairs with them, and gives you everything in one window.

- **Instances:** several game servers on one device, each with its own folder, ports and console. Copy them,
  or copy and move them between devices (the devices send the files straight to each other).
- **Overview:** start, stop and restart each server; FPS, players, CPU, memory, temperature and disks, live or
  as far back as the device keeps them (up to 3 months).
- **Looking after Rust servers:** backups and restores, game updates on the branch you choose, wipes (keeping
  the map or choosing another), schedules with in-game warnings, the players and the chat, and a check of
  whether players can reach the server.
- **Mods for Rust servers**, on Unity and on the new engine (Ferrite): install [Carbon](https://carbonmod.gg)
  with a click, drop plugins onto the window, switch them on and off, go back to the version before, and change
  Carbon's settings.
- **Alerts** to Discord or any webhook, and as Windows notifications: crashes, servers that don't come back,
  failed tasks, a full disk, a hot device.
- **Sandbox:** a server that's broken into reaches its own folder and the internet, not the rest of the device or your
  network. A server can also have a network address of its own, or live in a DMZ.
- **Limits:** a memory and CPU limit per instance, so one server can't starve the others.
- **Server consoles** and **system terminals**, in tabs; console logs kept on the device, searchable.
- **Files:** browse and search, drop files in from Windows, download as a zip, move, rename, unpack, a trash with undo, and a
  built-in editor (the one VS Code uses).
- **Setup in the app:** pick a game server (Rust from Steam, on x86-64 and on ARM) and how much Apogee may do on
  the device.
- **Signed updates** for the app and the agent, from GitHub releases, with an automatic rollback.
- **Themes:** presets, or your own colours, gradients, pictures and CSS ([how](docs/ThemeGuide.md)).
- **Safe by design:** pairing with a code shown on the device, pinned TLS on both sides, passwords, and an audit
  log. See [docs/SECURITY.md](docs/SECURITY.md).

## Quick start

**1. On the device** (Linux, arm64 or x86-64, with systemd):
```bash
curl -fsSL https://raw.githubusercontent.com/malyhin/apogee/main/server/install.sh | sudo bash
```
It downloads the newest release of the agent, Satellite, checks its signature, installs it, and shows the
device's name and a pairing code. (To build it on the device instead: `git clone` this repository and run
`sudo bash server/install.sh` in it.)

**2. On the Windows PC** (needs [Rust](https://rustup.rs) and Visual Studio Build Tools with *Desktop development
with C++*):
```powershell
cd apogee\manager\src-tauri
cargo build --release
.\target\release\apogee.exe
```

**3. In the app:** **Add device**, type the pairing code, create an account, and follow the setup.

Everything else, from setup options to updating and building, is in the **[guide](docs/GUIDE.md)**.

## Commands on the device

Run them in a terminal on the device (or over SSH). `satellite-agent help` lists them all.

| command | does |
|---|---|
| **Pairing** | |
| `sudo satellite-agent code` | shows the device's name and the current pairing code |
| `sudo satellite-agent new-code` | a new pairing code, for 15 minutes (`new-code 60`: for an hour) |
| `sudo satellite-agent status` | the version, whether it runs, the mode, paired managers, the account and the servers |
| `sudo satellite-agent forget-manager ID` | unpairs one manager (`status` lists them); `forget-managers` unpairs all |
| `sudo satellite-agent reset-account` | deletes the account; the next manager to pair creates a new one |
| **Updates** | |
| `satellite-agent check-update` | looks for a newer release |
| `sudo satellite-agent update` | installs it, once its signature is checked |
| **The agent** | |
| `sudo satellite-agent restart` | restarts the agent and its servers, which save first; also `stop` and `start` |
| `sudo satellite-agent logs` | the agent's log (`logs -f` follows it) |
| **Starting over** | |
| `sudo satellite-agent reset-setup` | back to the setup: choose the access mode and the server again |
| `sudo satellite-agent reset-all` | deletes **all** settings, pairings, the account and the history, and shows a new code, as if just installed |
| `sudo satellite-agent uninstall` | removes the agent; with `--purge` its settings too |

The game servers' files and backups always stay. `update`, `reset-all` and `uninstall` ask first; `-y` skips the
question.

## Folder structure

```
apogee/
├── server/                     Satellite, what runs on the device
│   ├── agent/                  satellite-agent, the program on the device
│   │   └── src/                main (commands, service), conn (each manager's connection),
│   │                           service (updating, resetting and removing the agent from its
│   │                           command line), instances (the list of servers), server (one server on a
│   │                           terminal), games (game types and ports), peer (device-to-
│   │                           device transfers), limits (cgroups), history and logs (stats
│   │                           and consoles kept on disk), files and fileops (the file manager),
│   │                           update (signed self-updates), backups, game (Rust updates, wipes,
│   │                           maps), mods (Carbon and its settings), plugins, steam, schedule,
│   │                           alerts, players, reach, diag, net, events, setup, stats, rcon,
│   │                           pty, state, config, sandbox (asks for sandboxed servers), helper
│   │                           (the root side that makes them), own (working in a user's folders)
│   ├── cli/                    satellite-cli: a command-line manager for tests and scripts, and
│   │                           the release signing (keygen, sign, verify)
│   ├── keys/update.pub         the public half of the release key (agents and the app check
│   │                           updates with it)
│   └── install.sh              installs the agent on a device
├── manager/                    Apogee, the Windows app (Tauri)
│   ├── src-tauri/              its Rust side: commands for the window, transfers, dialogs,
│   │   │                       release downloads, notifications (src/main.rs), and the app's
│   │   │                       own updates (src/update.rs)
│   │   ├── icons/              the app icons: the .exe's, the window's (white and black),
│   │   │                       and the drawings they're made from (source/)
│   │   └── tauri.conf.json     window, bundle and security settings
│   ├── ui/                     the window: index.html, style.css, and the scripts
│   │   ├── app.js              devices, overview, consoles, terminals, settings, setup
│   │   ├── instances.js        instances: game types, their settings, new, copy, move
│   │   ├── history.js          chart ranges, console logs, history settings, limits
│   │   ├── manage.js           players, backups, schedules, game updates, wipes, reachability,
│   │   │                       alerts, agent and app updates, and diagnostics
│   │   ├── mods.js             the Mods tab: Carbon, plugins, Carbon's settings
│   │   ├── files.js            the Files tab and the editor
│   │   ├── themes.js           custom themes and their editor
│   │   ├── themes/             the pictures of the Green Forest themes, and where they're from
│   │   └── vendor/             xterm.js (terminals) and Monaco (the editor)
│   └── test/mock.js            a stand-in backend, to try the window in a browser
├── shared/                     used by both sides
│   ├── proto/                  the wire protocol, identities, TLS pinning, pairing (SPAKE2),
│   │                           the two-word device names
│   └── core/                   the app's connection logic as a library (Apogee and satellite-cli):
│                               sessions, device discovery, paired devices, settings and themes
├── docs/
│   ├── GUIDE.md                the full guide
│   ├── ThemeGuide.md           making and sharing themes, with an example
│   ├── SECURITY.md             how it's kept safe
│   ├── DMZ.md                  a separate network for the servers, with the steps for MikroTik
│   ├── AGENT-API.md            what the agent offers the app, request by request
│   ├── RELEASING.md            the release key and making a release
│   └── workflows/              the GitHub workflows, to copy into .github/workflows/
├── .github/workflows/          builds the agents (arm64, x86-64) and the Windows app; releases
├── Cross.toml                  settings for the arm64/x86-64 agent builds
├── Cargo.toml                  the workspace (server and shared; the app has its own in manager/src-tauri)
└── LICENSE                     GNU GPL v3
```

## License

Apogee is free software under the [GNU General Public License v3.0](LICENSE) or later: you can use, share and
change it, and copies or changed versions you share must stay under the same license, with their source.
xterm.js and the Monaco editor (`manager/ui/vendor`) are MIT-licensed; their licenses are in that folder.
Carbon (GPL-3.0) isn't a part of Apogee and isn't shipped with it: the device downloads it from its own GitHub
releases when you install it. Apogee isn't made or endorsed by Facepunch or the Carbon community.
The forest photos (`manager/ui/themes`) are CC0; [their sources](manager/ui/themes/CREDITS.txt) are listed there.

## Special thanks

<!-- Add the people and projects you'd like to thank here, one per line. -->

- [Lumerivvu](https://github.com/Lumerivvu), for the app icons.
