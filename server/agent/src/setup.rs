//! First-time setup, driven from a manager after pairing: choose the access mode, install a server package, and
//! write the agent's settings. Afterwards the agent restarts in the chosen mode, and setup is closed: re-opening it
//! needs `sudo satellite-agent reset-setup` on the device.

use crate::state::State;
use satellite_proto::{JobEvent, Mode, Setup, UserInfo};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const UNIT_PATH: &str = "/etc/systemd/system/satellite-agent.service";

fn q(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// The agent's systemd unit. `user` is root during setup and in full-system mode, the server's user in server mode.
pub fn unit_text(exe: &Path, config: &Path, user: &str, mode: Option<Mode>) -> String {
    let harden = if mode == Some(Mode::Server) { "NoNewPrivileges=yes\nProtectSystem=full\n" } else { "" };
    let what = match mode {
        None => "waiting for setup in a manager",
        Some(Mode::Server) => "server-only mode",
        Some(Mode::Full) => "full-system mode",
    };
    format!(
        "[Unit]\nDescription=Satellite agent ({what})\nAfter=network-online.target\nWants=network-online.target\n{}\n\
         [Service]\nUser={user}\nExecStart={} --config {} run\nRestart=always\nRestartSec=3\n\
         # the agent manages the cgroups under its own: each instance gets one, with its limits\nDelegate=yes\n\
         # stopping the agent saves and stops the game server first\nKillMode=mixed\nTimeoutStopSec=150\nLimitNOFILE=65536\n{harden}\n\
         [Install]\nWantedBy=multi-user.target\n",
        crate::update::MAIN_UNIT_LINES.trim_end(),
        exe.display(),
        config.display()
    )
}

/// The settings file for a finished setup (or, with `setup` None, a fresh one waiting for setup).
pub fn config_text(listen: &str, state_dir: &Path, setup: Option<&Setup>) -> String {
    let mut t = String::from("# Satellite agent settings. Written by setup; to redo setup: sudo satellite-agent reset-setup\n");
    if let Some(s) = setup {
        if let Some(n) = &s.name {
            t += &format!("name = {}\n", q(n));
        }
        t += &format!("mode = \"{}\"\n", if s.mode == Mode::Full { "full" } else { "server" });
    }
    t += &format!("listen = {}\nstate_dir = {}\nannounce = true\n", q(listen), q(&state_dir.to_string_lossy()));
    if let Some(s) = setup {
        if let Some(u) = &s.shell_user {
            t += &format!("shell_user = {}\n", q(u));
        }
        if let Some(v) = &s.server {
            t += &format!(
                "\n[server]\nname = {}\ndir = {}\ncommand = [{}]\nrun_as = {}\nautostart = {}\nrestart_on_crash = {}\nstop_timeout_secs = 90\n",
                q(&v.name),
                q(&v.dir),
                v.command.iter().map(|c| q(c)).collect::<Vec<_>>().join(", "),
                q(&v.run_as),
                v.autostart,
                v.restart_on_crash
            );
            if let Some(r) = &v.ready_line {
                t += &format!("ready_line = {}\n", q(r));
            }
            if let Some(p) = v.rcon_port {
                t += &format!("\n[server.rcon]\nkind = \"rust-webrcon\"\nport = {p}\n");
            }
        }
    }
    t
}

pub fn list_users() -> Vec<UserInfo> {
    let mut v: Vec<UserInfo> = std::fs::read_to_string("/etc/passwd")
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            let uid: u32 = f.get(2)?.parse().ok()?;
            let shell = f.get(6).copied().unwrap_or("");
            ((1000..60000).contains(&uid) && !shell.ends_with("nologin") && !shell.ends_with("false")).then(|| UserInfo { name: f[0].into(), uid, home: f.get(5).copied().unwrap_or("").into() })
        })
        .collect();
    v.sort_by_key(|u| u.uid);
    v
}

pub fn page_size() -> u64 {
    (unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).max(0) as u64
}

/// Raspberry Pi: some default kernels use 16 KB pages, on which Ferrite hangs; kernel8.img uses 4 KB.
pub fn fix_page_size() -> anyhow::Result<serde_json::Value> {
    if page_size() == 4096 {
        return Ok(serde_json::json!({ "changed": false, "reboot_needed": false, "msg": "already on 4 KB pages" }));
    }
    let cfg = Path::new("/boot/firmware/config.txt");
    let text = std::fs::read_to_string(cfg).map_err(|e| anyhow::anyhow!("can't read {}: {e} (is this a Raspberry Pi?)", cfg.display()))?;
    if !text.lines().any(|l| l.trim() == "kernel=kernel8.img") {
        std::fs::write(cfg, format!("{}{}kernel=kernel8.img\n", text, if text.ends_with('\n') { "" } else { "\n" }))?;
    }
    Ok(serde_json::json!({ "changed": true, "reboot_needed": true, "msg": "kernel=kernel8.img added to /boot/firmware/config.txt; restart the device to use it" }))
}

pub(crate) fn owner_ids(user: &str) -> anyhow::Result<(u32, u32)> {
    let u = nix::unistd::User::from_name(user)?.ok_or_else(|| anyhow::anyhow!("no such user: {user}"))?;
    Ok((u.uid.as_raw(), u.gid.as_raw()))
}

pub(crate) fn chown_tree(p: &Path, uid: u32, gid: u32) {
    let _ = std::os::unix::fs::lchown(p, Some(uid), Some(gid));
    if let Ok(md) = std::fs::symlink_metadata(p) {
        if md.is_dir() {
            if let Ok(rd) = std::fs::read_dir(p) {
                for e in rd.flatten() {
                    chown_tree(&e.path(), uid, gid);
                }
            }
        }
    }
}

/// Unpacks a .tar.gz into `dest_parent` as `user`'s files; `emit` gets progress. Returns the folder it made.
pub async fn install_package(archive: PathBuf, dest_parent: PathBuf, user: String, delete_archive: bool, name: Option<String>, emit: impl Fn(JobEvent)) -> anyhow::Result<serde_json::Value> {
    let (uid, gid) = owner_ids(&user)?;
    if uid == 0 {
        anyhow::bail!("the server's files must not belong to root");
    }
    let line = |l: String| emit(JobEvent { line: Some(l), ..Default::default() });
    line(format!("Checking {}", archive.display()));
    // the folder the archive unpacks into (its first entry)
    let list = tokio::process::Command::new("tar").arg("-tzf").arg(&archive).output().await?;
    if !list.status.success() {
        anyhow::bail!("not a readable .tar.gz: {}", String::from_utf8_lossy(&list.stderr).trim());
    }
    let names = String::from_utf8_lossy(&list.stdout);
    let total = names.lines().count().max(1);
    let top = names.lines().next().unwrap_or("").split('/').next().unwrap_or("").to_string();
    if top.is_empty() || top == ".." || top.starts_with('/') || names.lines().any(|n| n.starts_with('/') || n.split('/').any(|c| c == "..")) {
        anyhow::bail!("the archive has unsafe paths");
    }
    let dest = dest_parent.join(name.as_deref().unwrap_or(&top));
    if name.is_some() && dest.exists() {
        anyhow::bail!("{} already exists: choose another name", dest.display());
    }
    line(format!("{total} files, unpacking into {}", dest.display()));
    std::fs::create_dir_all(&dest_parent)?;
    let _ = std::os::unix::fs::chown(&dest_parent, Some(uid), Some(gid));
    // with a name of its own: unpacked next to it first, then renamed
    let unpack_into = if name.is_some() { dest_parent.join(format!(".satellite-unpack-{}", crate::state::now())) } else { dest_parent.clone() };
    std::fs::create_dir_all(&unpack_into)?;

    let mut child = tokio::process::Command::new("tar")
        .arg("-xzvf")
        .arg(&archive)
        .arg("-C")
        .arg(&unpack_into)
        .arg("--no-same-owner")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    let out = child.stdout.take().unwrap();
    let mut rd = tokio::io::BufReader::new(out);
    let mut n = 0usize;
    let mut last = Instant::now();
    let mut buf = String::new();
    use tokio::io::AsyncBufReadExt;
    while rd.read_line(&mut buf).await? > 0 {
        n += 1;
        if last.elapsed() > Duration::from_millis(400) {
            emit(JobEvent { line: None, progress: Some(n as f32 / total as f32), ..Default::default() });
            last = Instant::now();
        }
        buf.clear();
    }
    let st = child.wait_with_output().await?;
    if !st.status.success() {
        if unpack_into != dest_parent {
            let _ = std::fs::remove_dir_all(&unpack_into);
        }
        anyhow::bail!("unpacking failed: {}", String::from_utf8_lossy(&st.stderr).lines().last().unwrap_or(""));
    }
    if unpack_into != dest_parent {
        std::fs::rename(unpack_into.join(&top), &dest)?;
        let _ = std::fs::remove_dir_all(&unpack_into);
    }
    line(format!("Unpacked {n} files; giving them to {user}"));
    let d2 = dest.clone();
    tokio::task::spawn_blocking(move || chown_tree(&d2, uid, gid)).await?;
    if delete_archive {
        let _ = std::fs::remove_file(&archive);
        line("Removed the uploaded archive".into());
    }
    let start = dest.join("start.sh");
    Ok(serde_json::json!({ "dir": dest, "has_start_sh": start.exists(), "maps": find_maps(&dest) }))
}

// ---------------- the official Rust server on x86-64 (SteamCMD) ----------------

/// Rust's dedicated server on Steam.
pub(crate) const RUST_APP_ID: &str = "258550";
pub(crate) const STEAMCMD_URL: &str = "https://steamcdn-a.akamaihd.net/client/installer/steamcmd_linux.tar.gz";

/// start.sh for the native server: reads server.env, keeps RCON on 127.0.0.1 with the agent's password (the
/// FERRITE_RCON_* variables, as for the Ferrite package), and prints the log to the console.
const RUST_START_SH: &str = r#"#!/usr/bin/env bash
# Starts the Rust dedicated server with the settings in server.env. Written by Satellite: edit server.env, not this.
# The ports are the ones set for the instance in Apogee; server.env's count when this is run without Satellite.
cd "$(dirname "$0")" || exit 1
if [ -f server.env ]; then set -a; . ./server.env; set +a; fi
export LD_LIBRARY_PATH="$PWD/RustDedicated_Data/Plugins/x86_64:$PWD${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
# shellcheck disable=SC2086
exec ./RustDedicated -batchmode -nographics -logfile /dev/stdout \
  +server.identity "${SERVER_IDENTITY:-satellite}" \
  +server.hostname "${SERVER_HOSTNAME:-Rust on Satellite}" \
  +server.description "${SERVER_DESCRIPTION:-}" \
  +server.port "${SATELLITE_PORT_GAME:-${SERVER_PORT:-28015}}" +server.queryport "${SATELLITE_PORT_QUERY:-${SERVER_QUERYPORT:-28017}}" \
  +server.maxplayers "${SERVER_MAXPLAYERS:-10}" \
  +server.level "Procedural Map" +server.worldsize "${SERVER_WORLDSIZE:-3500}" +server.seed "${SERVER_SEED:-12345}" \
  +rcon.web 1 +rcon.ip "${FERRITE_RCON_IP:-127.0.0.1}" +rcon.port "${FERRITE_RCON_PORT:-28016}" \
  +rcon.password "${FERRITE_RCON_PASSWORD:?the agent sets this}" \
  ${SERVER_EXTRA_ARGS:-} "$@"
"#;

fn rust_server_env() -> String {
    let seed: u32 = rand::random::<u32>() % 2_000_000_000;
    format!(
        "# Rust server settings, read by start.sh each time the server starts.\n\
         SERVER_HOSTNAME=\"Rust on Satellite\"\nSERVER_DESCRIPTION=\"\"\n\
         # Apogee starts the server with the ports in the instance's settings; these are for running start.sh by hand\n\
         SERVER_PORT=28015\nSERVER_QUERYPORT=28017\n\
         SERVER_MAXPLAYERS=10\nSERVER_WORLDSIZE=3500\nSERVER_SEED={seed}\n\
         # the save folder: server/<identity> next to RustDedicated\nSERVER_IDENTITY=satellite\n\
         # anything else for the command line, e.g. +server.pve true\nSERVER_EXTRA_ARGS=\"\"\n"
    )
}

/// True if `dir` holds the native (x86-64) Rust server.
pub fn is_native_rust(dir: &Path) -> bool {
    dir.join("RustDedicated").is_file()
}

/// How start.sh gave the server its ports up to Apogee 1.0.2 (and how Ferrite's does), and how it has to. The
/// instance's ports came after them, and Rust takes the first ones.
const PORTS_IN_START_SH: [(&str, &str); 4] = [
    (r#"+server.port "${SERVER_PORT:-28015}""#, r#"+server.port "${SATELLITE_PORT_GAME:-${SERVER_PORT:-28015}}""#),
    (r#"+server.queryport "${SERVER_QUERYPORT:-28017}""#, r#"+server.queryport "${SATELLITE_PORT_QUERY:-${SERVER_QUERYPORT:-28017}}""#),
    (r#"+server.port "$PORT""#, r#"+server.port "${SATELLITE_PORT_GAME:-$PORT}""#),
    (
        "# Arguments given to it come last, so they win: Satellite passes each instance's ports that way.",
        "# The ports are the ones set for the instance in Apogee; server.env's count when this is run without Satellite.",
    ),
];

/// Has an earlier start.sh use the instance's ports; everything else in it stays as it is. Answers what to tell the
/// owner, if anything. Runs with the server's user's access: it's their file.
pub fn use_instance_ports(dir: &Path, port: u16) -> anyhow::Result<Option<String>> {
    let start = dir.join("start.sh");
    match std::fs::symlink_metadata(&start) {
        Ok(md) if md.is_file() && md.len() < 256 * 1024 => {}
        _ => return Ok(None),
    }
    let text = std::fs::read_to_string(&start)?;
    let new = PORTS_IN_START_SH.iter().fold(text.clone(), |t, (old, new)| t.replace(old, new));
    if new != text {
        crate::mods::write_whole(&start, new.as_bytes())?;
        return Ok(Some(format!("start.sh now uses the ports set in Apogee (game port {port}), not server.env's")));
    }
    // one the owner wrote: theirs to change
    let other = |l: &str| !l.trim_start().starts_with('#') && l.contains("+server.port") && !l.contains("SATELLITE_PORT_GAME") && !l.contains(&format!("+server.port {port}"));
    Ok(text.lines().any(other).then(|| format!("start.sh gives the server a +server.port of its own, so the port set in Apogee ({port}) isn't used: put \"${{SATELLITE_PORT_GAME}}\" there")))
}

/// Writes start.sh and server.env next to RustDedicated, unless they're already there. Returns whether
/// start.sh exists afterwards.
pub fn prepare_native_rust(dir: &Path, uid: u32, gid: u32) -> anyhow::Result<bool> {
    use std::os::unix::fs::PermissionsExt;
    if !is_native_rust(dir) {
        return Ok(dir.join("start.sh").exists());
    }
    let start = dir.join("start.sh");
    if !start.exists() {
        std::fs::write(&start, RUST_START_SH)?;
        std::fs::set_permissions(&start, std::fs::Permissions::from_mode(0o755))?;
        let _ = std::os::unix::fs::chown(&start, Some(uid), Some(gid));
    }
    let env = dir.join("server.env");
    if !env.exists() {
        std::fs::write(&env, rust_server_env())?;
        let _ = std::os::unix::fs::chown(&env, Some(uid), Some(gid));
    }
    let _ = std::fs::set_permissions(dir.join("RustDedicated"), std::fs::Permissions::from_mode(0o755));
    Ok(true)
}

/// The 32-bit C runtime SteamCMD needs on x86-64.
pub(crate) fn has_lib32() -> bool {
    ["/lib32/libgcc_s.so.1", "/usr/lib32/libgcc_s.so.1", "/lib/i386-linux-gnu/libgcc_s.so.1", "/usr/lib/i386-linux-gnu/libgcc_s.so.1"].iter().any(|p| Path::new(p).exists())
}

pub(crate) fn have(cmd: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
}

/// Kills a command's process group when dropped, unless it has ended (then set to None).
struct KillGroup(Option<u32>);

impl Drop for KillGroup {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            crate::pty::signal_group(pid, nix::sys::signal::Signal::SIGKILL);
        }
    }
}

/// Runs `cmd` as `uid`/`gid` with HOME set, sending its output, line by line, to `on_line`.
pub(crate) async fn run_streamed(mut cmd: tokio::process::Command, on_line: &mut (dyn FnMut(&str) + Send)) -> anyhow::Result<bool> {
    use tokio::io::AsyncReadExt;
    // in a process group of its own: if this is given up (a cancelled start, a timeout), all of it ends, also what
    // the command started (steamcmd.sh runs SteamCMD as a child)
    let mut child = cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).stdin(std::process::Stdio::null()).process_group(0).kill_on_drop(true).spawn()?;
    let mut group = KillGroup(child.id());
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let err_task = tokio::spawn(async move {
        let mut v = Vec::new();
        let _ = err.read_to_end(&mut v).await;
        v
    });
    let mut buf = [0u8; 8192];
    let mut line = Vec::new();
    loop {
        let n = out.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        for &b in &buf[..n] {
            // SteamCMD redraws its progress with \r
            if b == b'\n' || b == b'\r' {
                if !line.is_empty() {
                    on_line(String::from_utf8_lossy(&line).trim());
                    line.clear();
                }
            } else {
                line.push(b);
            }
        }
    }
    if !line.is_empty() {
        on_line(String::from_utf8_lossy(&line).trim());
    }
    let st = child.wait().await?;
    group.0 = None;
    for l in String::from_utf8_lossy(&err_task.await.unwrap_or_default()).lines().filter(|l| !l.trim().is_empty()) {
        on_line(l.trim());
    }
    Ok(st.success())
}

/// "Update state (0x61) downloading, progress: 42.17 (4217 / 10000)" → 0.4217
pub(crate) fn steam_progress(line: &str) -> Option<f32> {
    let rest = line.split("progress:").nth(1)?;
    let pct: f32 = rest.split_whitespace().next()?.parse().ok()?;
    Some((pct / 100.0).clamp(0.0, 1.0))
}

/// The official Rust server is x86-64 only: the game has no ARM build (use the Ferrite package there).
pub fn need_x86() -> anyhow::Result<()> {
    if std::env::consts::ARCH != "x86_64" {
        anyhow::bail!("the official Rust server only runs on x86-64; on this {} device use the Ferrite package", std::env::consts::ARCH);
    }
    Ok(())
}

/// Downloads or updates the official Rust server with SteamCMD into `dir`, as `user`, from `branch` ("": the normal
/// one), then writes its start.sh and server.env.
pub async fn install_rust_server(dir: PathBuf, user: String, branch: String, emit: impl Fn(JobEvent) + Send + Sync) -> anyhow::Result<serde_json::Value> {
    need_x86()?;
    let steam = crate::steam::prepare(&user, &emit).await?;
    let line = |l: String| emit(JobEvent { line: Some(l), ..Default::default() });
    // the game: about 10 GB the first time; later runs only fetch updates
    std::fs::create_dir_all(&dir)?;
    let _ = std::os::unix::fs::chown(&dir, Some(steam.uid), Some(steam.gid));
    let from = if branch.is_empty() || branch == "public" { String::new() } else { format!(" ({branch} branch)") };
    line(format!("Downloading the Rust server{from} into {} (about 10 GB the first time)", dir.display()));
    crate::steam::app_update(&steam, &dir, &branch, &emit).await?;
    let has_start = prepare_native_rust(&dir, steam.uid, steam.gid)?;
    line(format!("Installed; start.sh and server.env written in {}", dir.display()));
    Ok(serde_json::json!({ "dir": dir, "has_start_sh": has_start, "maps": [] }))
}

/// Maps packed by the Ferrite build: maps/<identity>/proceduralmap.<size>.<seed>.<protocol>.map
fn find_maps(dir: &Path) -> Vec<serde_json::Value> {
    let mut v = vec![];
    if let Ok(rd) = std::fs::read_dir(dir.join("maps")) {
        for id in rd.flatten() {
            if let Ok(files) = std::fs::read_dir(id.path()) {
                for f in files.flatten() {
                    let name = f.file_name().to_string_lossy().to_string();
                    let parts: Vec<&str> = name.split('.').collect();
                    if parts.len() == 5 && parts[0] == "proceduralmap" {
                        v.push(serde_json::json!({ "identity": id.file_name().to_string_lossy(), "size": parts[1], "seed": parts[2], "file": name }));
                    }
                }
            }
        }
    }
    v
}

/// Writes the settings and the service for the chosen mode. The caller then restarts the agent.
pub fn apply(setup: &Setup, config_path: &Path, listen: &str, state: &State) -> anyhow::Result<()> {
    if !nix::unistd::geteuid().is_root() {
        anyhow::bail!("setup needs the agent to run as root (install it with install.sh)");
    }
    let agent_user = match setup.mode {
        Mode::Full => "root".to_string(),
        Mode::Server => match &setup.server {
            Some(s) => s.run_as.clone(),
            None => anyhow::bail!("server-only mode needs a server: the agent runs as the server's user"),
        },
    };
    if let Some(s) = &setup.server {
        if s.run_as == "root" {
            anyhow::bail!("the game server must not run as root");
        }
        owner_ids(&s.run_as)?;
        if !Path::new(&s.dir).is_dir() {
            anyhow::bail!("no folder {}", s.dir);
        }
        if s.command.is_empty() {
            anyhow::bail!("the server needs a command");
        }
        // the native Rust server, already on the device: give it a start.sh and server.env if it has none
        if s.command == ["./start.sh"] {
            let (uid, gid) = owner_ids(&s.run_as)?;
            if !prepare_native_rust(Path::new(&s.dir), uid, gid)? {
                anyhow::bail!("there's no start.sh in {}", s.dir);
            }
        }
    }
    if let Some(u) = &setup.shell_user {
        owner_ids(u)?;
    }
    // the chosen server becomes the first instance (kept in the state folder, given to the agent's user below)
    if let Some(s) = &setup.server {
        crate::instances::add_from_setup(s)?;
    }
    let (uid, gid) = owner_ids(&agent_user)?;
    let text = config_text(listen, &state.dir, Some(setup));
    if let Some(p) = config_path.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(config_path, text)?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(config_path, std::fs::Permissions::from_mode(0o640))?;
    std::os::unix::fs::chown(config_path, Some(0), Some(gid))?;
    chown_tree(&state.dir, uid, gid);
    if Path::new(UNIT_PATH).exists() {
        let exe = std::env::current_exe()?;
        std::fs::write(UNIT_PATH, unit_text(&exe, config_path, &agent_user, Some(setup.mode)))?;
        let _ = std::process::Command::new("systemctl").arg("daemon-reload").status();
    }
    state.audit("setup", &format!("finished: mode {:?}, agent runs as {agent_user}", setup.mode));
    Ok(())
}

/// `sudo satellite-agent reset-setup`: back to waiting for setup (the agent runs as root again).
pub fn reset(config_path: &Path, listen: &str, state: &State) -> anyhow::Result<()> {
    if !nix::unistd::geteuid().is_root() {
        anyhow::bail!("run it with sudo");
    }
    std::fs::write(config_path, config_text(listen, &state.dir, None))?;
    chown_tree(&state.dir, 0, 0);
    if Path::new(UNIT_PATH).exists() {
        let exe = std::env::current_exe()?;
        std::fs::write(UNIT_PATH, unit_text(&exe, config_path, "root", None))?;
        let _ = std::process::Command::new("systemctl").arg("daemon-reload").status();
        let _ = std::process::Command::new("systemctl").args(["restart", "satellite-agent"]).status();
    }
    state.audit("local", "setup reset");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn giving_up_ends_the_whole_command() {
        // like steamcmd.sh: a script whose child does the work
        let mut cmd = tokio::process::Command::new("sh");
        cmd.args(["-c", "sleep 60 & echo $!; wait"]);
        let mut pid = 0i32;
        let mut on_line = |l: &str| pid = l.parse().unwrap_or(0);
        assert!(tokio::time::timeout(Duration::from_secs(1), run_streamed(cmd, &mut on_line)).await.is_err());
        assert!(pid > 0);
        // gone, or a zombie until init collects it
        for _ in 0..50 {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            if stat.is_empty() || stat.contains(") Z ") {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the child is still running");
    }

    #[test]
    fn reads_steam_progress() {
        assert_eq!(steam_progress(" Update state (0x61) downloading, progress: 42.50 (4250 / 10000)"), Some(0.425));
        assert_eq!(steam_progress("Success! App '258550' fully installed."), None);
    }

    #[test]
    fn writes_native_start_once() {
        let dir = std::env::temp_dir().join(format!("satellite-rust-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // not a Rust folder: nothing is written
        assert!(!prepare_native_rust(&dir, 0, 0).unwrap());
        std::fs::write(dir.join("RustDedicated"), b"").unwrap();
        assert!(prepare_native_rust(&dir, nix::unistd::getuid().as_raw(), nix::unistd::getgid().as_raw()).unwrap());
        let env = std::fs::read_to_string(dir.join("server.env")).unwrap();
        assert!(env.contains("SERVER_PORT=28015"));
        // an edited server.env is kept
        std::fs::write(dir.join("server.env"), "SERVER_PORT=1").unwrap();
        prepare_native_rust(&dir, 0, 0).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("server.env")).unwrap(), "SERVER_PORT=1");
        assert!(std::fs::read_to_string(dir.join("start.sh")).unwrap().contains("rcon.ip"));
        // the one written now needs no changes
        assert_eq!(use_instance_ports(&dir, 28115).unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn earlier_start_scripts_use_the_instances_ports() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("satellite-ports-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let start = dir.join("start.sh");
        let read = || std::fs::read_to_string(&start).unwrap();
        // none: nothing to do
        assert_eq!(use_instance_ports(&dir, 28115).unwrap(), None);
        // what 1.0.2 wrote becomes what's written now, and an owner's own lines stay
        let old = PORTS_IN_START_SH.iter().fold(RUST_START_SH.to_string(), |t, (old, new)| t.replace(new, old));
        assert!(old.contains(r#"+server.port "${SERVER_PORT:-28015}" +server.queryport "${SERVER_QUERYPORT:-28017}""#));
        std::fs::write(&start, format!("{old}# mine\n")).unwrap();
        std::fs::set_permissions(&start, std::fs::Permissions::from_mode(0o750)).unwrap();
        assert!(use_instance_ports(&dir, 28115).unwrap().unwrap().contains("28115"));
        assert_eq!(read(), format!("{RUST_START_SH}# mine\n"));
        assert_eq!(std::fs::metadata(&start).unwrap().permissions().mode() & 0o777, 0o750);
        assert_eq!(use_instance_ports(&dir, 28115).unwrap(), None);
        // Ferrite's
        std::fs::write(&start, "ARGS=(+server.port \"$PORT\" +fps.limit 60)\n").unwrap();
        assert!(use_instance_ports(&dir, 28115).unwrap().is_some());
        assert_eq!(read(), "ARGS=(+server.port \"${SATELLITE_PORT_GAME:-$PORT}\" +fps.limit 60)\n");
        // one with a port written in: left alone, and said when it's another one
        std::fs::write(&start, "./RustDedicated +server.port 28015 \"$@\"\n").unwrap();
        assert!(use_instance_ports(&dir, 28115).unwrap().unwrap().contains("of its own"));
        assert_eq!(use_instance_ports(&dir, 28015).unwrap(), None);
        assert_eq!(read(), "./RustDedicated +server.port 28015 \"$@\"\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
