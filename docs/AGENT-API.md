# What the agent offers the manager

The device-side features for the release: agent updates, backups, game updates and wipes, schedules, alerts,
reachability, players, mods and diagnostics. The agent does all the work; the manager shows it and calls these. Ops
are sent as `{"op": "...", ...}` requests over the existing connection (the CLI does the same:
`satellite-cli do ADDR USER PASS 'OP-JSON'`). Every change is written to the device's audit log.

**Jobs.** Ops marked *job* answer `{"job": N}` at once; progress follows as `job` events (`line`, `progress`
0–1) and ends with `done: true`, `ok`, and `result` or the error in `line`, like file copies today.

**Feature check.** `info.features` lists what the device can do: `limits`, `history`, `identity`,
`agent_update`, `backups`, `game_update`, `wipe`, `schedules`, `alerts`, `reach`, `players`, `diagnostics`,
`install_branch`, `update_on_start`, `mods`, `rust_arm` (Rust from Steam on ARM too), `allow_full`, `sandbox`,
`clear_alerts`, `file_search`. A manager offers only what's listed, so a newer manager works with an older agent
(and says "update the agent").

## Agent updates

| Op | Answer |
|---|---|
| `agent_update_check {repo?}` | `{current, latest, tag, newer, has_build, notes, url, ready}`. `repo` "owner/name"; empty: the repository the agent was built from. `ready`: null, or why this device can't update itself yet (no release key in this build, or install.sh needs running once). |
| `agent_update_download {repo?, tag?}` *job* | The device downloads its own build and `.sig` from the release (latest when `tag` is empty), checks it, installs it, restarts. Result `{version}`. |
| `agent_update_install {path, signature}` | For a device without internet: the manager downloads `satellite-agent-<arch>` and its `.sig` from the release, uploads the build (UploadBegin to any path, e.g. `/satellite-agent-<arch>`), then sends this with the `.sig` file's text. Answers `{version}`; the upload is deleted. |

After either, the connection drops while the agent restarts (a few seconds); reconnect. `info.last_update` then
says `{from, to, at}`, plus `rolled_back: true` if the new agent didn't start and the device went back, or
`failed: {error, at}` if the last attempt was refused. Which build: `satellite-agent-aarch64` or
`satellite-agent-x86_64` (`info.arch`). The manager must keep talking to the previous protocol version long
enough to update an older agent.

## Backups

Kept in `<instances folder>/.backups/<identity>/`, so they show in Files and download like any file
(`path_shown` is the path Files uses).

| Op | Answer |
|---|---|
| `list_backups {instance}` | `{backups: [{name, instance, created_unix, scope, kind, label, size, game, build, branch, path_shown}], folder, keep}`, newest first. `kind`: manual, scheduled, before-update, before-wipe, before-restore. |
| `create_backup {instance, scope?, label?}` *job* | `scope` "saves" (default: server/ with the world and identities, oxide/, carbon/, server.env, start.sh, cfg/) or "full" (the whole folder, game files included). A running Rust server saves first over RCON and keeps running. Result: the backup's entry. |
| `restore_backup {instance, name}` *job* | Instance must be stopped. A "before-restore" backup of what's replaced comes first; if unpacking fails, everything is put back. |
| `delete_backup {instance, name}` | |

Automatic backups beyond the instance's `keep_backups` (default 10; 0 keeps all) are deleted oldest first;
manual ones are never deleted automatically. `keep_backups` is set with `update_instance` like any other field.

## The game: updates and wipes

Rust (the official server) updates through SteamCMD on the instance's `branch` (a field of the instance:
"" for the normal one, or "staging", "aux01", …; set it with `update_instance`, then update). On ARM only a
branch with a server for it runs: `new-engine-release`, for now.

| Op | Answer |
|---|---|
| `game_update_check {instance}` | `{installed_build, installed_branch, branch, latest_build, update_available, branches: [{name, build, updated_unix, description?, password?}]}`. `branches` is what the branch picker offers (skip `password: true` ones). Takes a few seconds (SteamCMD asks Steam). |
| `rust_branches {user}` *job* | Before there's an instance: result `{branches}`, as above. SteamCMD runs as `user` (downloaded for them the first time). |
| `install_rust_server {dir, user, branch?}` *job* | Downloads the server into `dir` from `branch` (none: the normal one, or on ARM `new-engine-release`) and writes start.sh and server.env. Then `create_instance` with the same `branch`. |
| `game_update {instance, backup_first?}` *job* | Stops it if running (saving), backs up if asked, updates (and switches branch if `branch` changed), starts it again if it was running and waits until it's ready. Result `{from, to}` builds. |
| `wipe {instance, blueprints?, seed?, backup_first?}` *job* | Rust. Removes the map, its saves, entities and player positions; with `blueprints`, blueprints too. Player identities, Rust+ pairings and cfg/ stay. `seed`: "keep" (default), "random" or a number (written to server.env). Stops and starts it like an update. Result `{removed: [files], seed}`. |

With `update_on_start` (a field of the instance), every start (from a manager, a schedule, or with the device; not
the restart after a crash) asks Steam first and installs a new build of its branch. Meanwhile the state is
`starting` without a `pid`; `server_stop` cancels it. If Steam can't be reached or the update fails, the server
starts with what's installed, and a failed update raises a `task_failed` alert.

A server that doesn't come back after an update, wipe or scheduled restart (not ready within 15 minutes)
raises a `not_back` alert.

## Schedules

Run by the device in its own local time, whether a manager is connected or not.

| Op | Answer |
|---|---|
| `list_schedules` | `{schedules: [Schedule]}` |
| `save_schedule {schedule}` | Adds (no `id`) or replaces. Answers it with `id` and `next_unix`. |
| `delete_schedule {id}` | |
| `run_schedule {id}` *job* | Runs the action now, without warnings. Result `{result}` (a short description). |

A schedule:
```json
{
  "id": "s1a2b3c4", "instance": "main", "enabled": true,
  "action": { "kind": "wipe", "blueprints": false, "seed": "random", "backup_first": true, "update_first": true },
  "when": { "time": "19:05", "days": [4], "nth": 1 },
  "warn_minutes": [30, 10, 5, 1],
  "warn_message": "",
  "next_unix": 1767900300, "last_unix": null, "last_result": null
}
```
- `action.kind`: `restart`, `start`, `stop`, `backup` (`scope`), `update` (`only_if_new`, `backup_first`),
  `check_update` (raises an `update_available` alert when there's one), `wipe` (`blueprints`, `seed`,
  `backup_first`, `update_first`), `command` (`command`: an RCON command, or typed into the console for other
  games).
- `when`: `time` "HH:MM", with `days` (1 Monday … 7 Sunday; empty: every day) and optionally `nth` (with one
  day: its n-th in the month; Rust's forced wipe is the first Thursday). Or `every_hours` instead of a time.
- `warn_minutes`: players are told in game this many minutes before (restart, stop, update, wipe; only while it
  runs). `warn_message` can use `{minutes}` and `{action}`; empty uses "The server restarts in 5 minutes."
- A run missed by more than 15 minutes (the device was off) is skipped (`last_result` says so). A failed run
  raises a `task_failed` alert. Schedules follow an instance's new identity and go when it's deleted.
- Event `schedules` (no data): something changed or ran; ask `list_schedules` again.

## Alerts

| Op | Answer |
|---|---|
| `get_alert_settings` | The settings, with webhook addresses shortened (`https://discord.com/…`) and `discord_set`/`webhook_set`. |
| `set_alert_settings {settings}` | `{discord_url, webhook_url, crash, not_back, task_failed, disk_percent, temp_c, update_available}`. Send a URL back as shown (ending "/…") to keep the one that's set; "" removes it. |
| `list_alerts {after?}` | `{alerts: [{id, time_unix, type, instance, message}]}`, the last 300 kept. The manager remembers the last id it showed and asks for newer ones on connecting (Windows notifications for those). |
| `clear_alerts {ids}` | Forgets these alerts, on the device and so for every manager: `{cleared}`. Ids are never used again. |
| `test_alert` | Sends a test to the webhooks now: `{discord, webhook, error}`. |

`type`: crash, not_back, task_failed, disk, temperature, update_available, agent_updated, agent_rolled_back, test.
Event `alert` brings each new one live. The same alert for the same instance goes out at most every 10
minutes; disk and temperature alerts fire once until the figure is back under the limit. Discord gets
`{content}`; any other webhook gets `{device, instance, kind, message, time, id}`.

## Searching files

`search_files {path, query}` *job* → `{path, entries, truncated}`: what's under `path` and has `query` in its name (any
case; with `*`, the whole name has to fit: `*.json`), the nearest first, 500 at most. An entry is as in `list_dir`, with
its path from `path` as its `name`. Links aren't followed, and the trash is left out. `stop_job` stops it.

## Reachability

`reachability {instance}` → `{public_ip, lan, game_port, query_port, running, up_secs, listening, listed, steam,
hint}`. The device finds its public IP (api.ipify.org, else icanhazip.com) and asks Steam's server list which
servers it sees there. `listed`: players can find it. `hint` says what to do otherwise (forward which ports to
which LAN address, or wait: Steam takes a few minutes to list a new server).

## Players (Rust, over RCON; the server must be running)

| Op | Answer |
|---|---|
| `players {instance}` | `{players: [{steam_id, name, ping, address, connected_secs, health, violations}]}` |
| `bans {instance}` | `{bans: [{steam_id, name, reason, expires}], raw}` (`expires` -1: permanent) |
| `player_action {instance, action, steam_id, name?, reason?}` | `action`: kick, ban, unban, owner, moderator, remove_owner, remove_moderator. Bans and roles are saved (`server.writecfg`). `{reply}` |
| `say {instance, message}` | To everyone in game. |
| `rcon {instance, command}` | Any command, one line: `{reply}`. |
| `chat_history {instance}` | `{messages: [ChatMessage]}`, the last 200 since the agent started. |

Event `chat` brings each message live: `{instance, time_unix, channel, steam_id, name, message}`.

## Mods (Rust)

Carbon, from the GitHub releases of `CarbonCommunity/Carbon`: the build for the server's engine and branch, checked
against the SHA-256 GitHub gives. The answers name the `framework` so that others can be added.

| Op | Answer |
|---|---|
| `mods_status {instance}` | `{supported, engine, framework, version, enabled, loaded, oxide, problem}`. `engine`: "unity" or "ferrite", as the game's files are now. `framework`: null or "carbon" (null too when it's the other engine's build). `enabled`: the server starts with it. `loaded`: whether the running server has it (null: not running, or not ready to say). `oxide`: Oxide is there, so Carbon can't be installed. `problem`: why it can't, if the device knows already (that, no `RustDedicated` in the folder, or a branch without a build). |
| `mods_check {instance}` | `{installed, latest, protocol, update_available}` |
| `mods_install {instance, backup_first?}` *job* | Installs, updates or repairs. Downloads and checks first; only then stops a running server, and starts it again. Plugins, data and settings are never replaced. Result `{from, to, loaded}`. |
| `mods_remove {instance, everything?, backup_first?}` *job* | To the trash; with `everything` the plugins, their data and settings too. Result `{items: [{from, to}]}`. |
| `mods_enable {instance, on}` | Whether the next start loads it (`carbon/.apogee-off` is there when not). |
| `mods_settings {instance}` | `{exists, path, values, mtime_ms}`: `carbon/config.json` as it is. Carbon writes it on its first start. |
| `set_mods_settings {instance, changes, expect_mtime_ms?}` | `changes`: `{"Watchers.ScriptWatchers": false, …}`. Only settings that are in the file, with a value of the same kind; `Rcon` can only be true. Refused if the file changed since. The same answer, with `applied`: a running server read it. No changes: only has Carbon read the file again. |
| `list_plugins {instance}` | `{plugins: [{file, name, title, author, version, description, on, size, modified_unix, path, config, previous, state, …}], live}`. `config`: its settings file, if there. `previous`: the version it can go back to. With `live` (the server answered), a plugin that's on has a `state`: loaded (with `hook_ms`, `memory`, `exceptions`, `uptime_secs`), failed (with `errors: [{message, line, code}]`, and `old_runs` if the version before still runs), unloaded or waiting. |
| `add_plugins {instance, from}` | `from`: a folder in `<instance>/.apogee-plugins/`, made with `make_dir` and filled with uploads; it's deleted after. `{added: [{file, title, version, from, off}], refused: [{file, why}]}`; `from` is the version it replaced, `off` that it's switched off. |
| `plugin_action {instance, file, action}` | `action`: reload, on, off, previous (`{version}`), remove (`{items}`, to undo it with `rename`). |

## Sandboxes, and allowing full mode

An instance's spec has `isolation`: `"process"` (also when it's left out) or `"sandbox"`; and for a sandbox `network`:
`{address, gateway, vlan}`, all empty or 0 for the device's own address. `address` is an IPv4 address, with `/24` or so for
a VLAN with another size. They change with `update_instance` while the instance is stopped. `setup_apply`'s server has
`isolation` too. `copy_instance` keeps `isolation` and clears `network`; `peer_receive` takes the spec's `isolation`, and
is refused when the receiving device can't make a sandbox.

| Op | Answer |
|---|---|
| `sandbox_support` | `{ready, why, own_address: {ready, why, device, address, prefix, gateway, allowed}}`. `why`: what's missing, to show as it is. `device`, `address`, `prefix`, `gateway`: the device's own network. `allowed`: `[{from, to, vlan}]`, which addresses root has allowed; null: any (full mode). |

A sandboxed instance is `starting` without a `pid` while its sandbox is made; if that fails it's `stopped`, with the reason
in `last_exit`.

`setup_apply` with mode `full` is refused until `sudo satellite-agent allow-full` was run on the device;
`info.full_allowed` says whether it was (it counts for 15 minutes, for one setup).

## Diagnostics

`diagnostics` → one JSON object for a bug report: agent info and kernel, settings (no secrets), every instance
with its status, build and backup count, limits, history, alert settings (addresses shortened), recent alerts,
schedules, the last update, which services are installed, the agent's last 300 journal lines (if readable) and
the audit log's last 200. The manager saves it as a file.

## Still from earlier

Instances, ports, limits, identities (`rename_instance`), history (`stats_history`, `list_logs`, `read_log`,
`search_logs`, `get_history_settings`, `set_history_settings`), files and transfers: see the guide.
