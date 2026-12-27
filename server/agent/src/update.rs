//! Agent updates: only builds signed with the release key (server/keys/update.pub, built into the agent) are installed.
//!
//! A new build reaches the device one of two ways: the manager uploads it (with its .sig), or the agent downloads
//! both from the GitHub release. Either way the agent checks the signature and that the build runs here, then
//! leaves it in `<state>/update/` with a `ready` marker. A small root service (satellite-agent-update, started by
//! a systemd path unit when the marker appears) runs the installed agent as `apply-update`: it copies the staged
//! build somewhere only root can write, checks the signature again on that copy, keeps the current program as
//! `.old`, swaps the new one in and restarts the agent. An older build is refused, signed or not: its known holes
//! would come back with it. What root writes down about it goes in a folder of root's (`system_dir`), as the state
//! folder can belong to the server's user. If the new agent then fails to start five times within
//! five minutes, systemd runs satellite-agent-rollback, which puts `.old` back (only within 15 minutes of an
//! update). So the agent itself needs no root to update, in server-only mode too.
//!
//! The signature covers the asset's name and SHA-256: "satellite-update-v1\n<name>\n<sha256 hex>\n", so a build
//! for one CPU can't pass for another.

use base64::Engine;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

const PUBKEY_FILE: &str = include_str!("../../keys/update.pub");
/// The project's GitHub repository ("owner/name"): where releases come from, unless a build names another
/// (SATELLITE_REPO, which the release workflow sets to the repository it runs in, for forks).
pub const DEFAULT_REPO: &str = "malyhin/apogee";
pub fn built_repo() -> &'static str {
    match option_env!("SATELLITE_REPO") {
        Some(r) if !r.trim().is_empty() => r,
        _ => DEFAULT_REPO,
    }
}
pub const UNIT_UPDATE: &str = "/etc/systemd/system/satellite-agent-update.service";
pub const UNIT_UPDATE_PATH: &str = "/etc/systemd/system/satellite-agent-update.path";
pub const UNIT_ROLLBACK: &str = "/etc/systemd/system/satellite-agent-rollback.service";
pub const UNIT_SANDBOX_SOCKET: &str = "/etc/systemd/system/satellite-sandbox.socket";
pub const UNIT_SANDBOX: &str = "/etc/systemd/system/satellite-sandbox@.service";
const MAX_SIZE: u64 = 200 * 1024 * 1024;

/// The asset's name for this device: satellite-agent-aarch64 or satellite-agent-x86_64.
pub fn asset_name() -> String {
    format!("satellite-agent-{}", std::env::consts::ARCH)
}

fn public_key() -> Option<Vec<u8>> {
    let line = PUBKEY_FILE.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#'))?;
    let k = base64::engine::general_purpose::STANDARD.decode(line).ok()?;
    (k.len() == 32).then_some(k)
}

/// What gets signed for a file.
pub fn signed_message(name: &str, data: &[u8]) -> Vec<u8> {
    format!("satellite-update-v1\n{name}\n{}\n", hex::encode(Sha256::digest(data))).into_bytes()
}

/// Checks a .sig file's text ("satellite-sig-v1 <base64>") for `data` named `name`, against `key`.
pub fn verify_with(key: &[u8], name: &str, data: &[u8], sig_text: &str) -> anyhow::Result<()> {
    let b64 = sig_text.split_whitespace().skip_while(|w| *w != "satellite-sig-v1").nth(1).ok_or_else(|| anyhow::anyhow!("that isn't a Satellite signature file"))?;
    let sig = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|_| anyhow::anyhow!("the signature is damaged"))?;
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key)
        .verify(&signed_message(name, data), &sig)
        .map_err(|_| anyhow::anyhow!("the signature doesn't match: this build wasn't signed with the release key (or isn't the {name} build)"))
}

pub fn verify(name: &str, data: &[u8], sig_text: &str) -> anyhow::Result<()> {
    let key = public_key().ok_or_else(|| anyhow::anyhow!("this agent was built without a release key (server/keys/update.pub), so it can't check updates: update it with install.sh"))?;
    verify_with(&key, name, data, sig_text)
}

fn update_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("update")
}

/// Root's own folder next to the state folder (/var/lib/satellite-system): what root keeps where no one else can
/// change it. Everyone can read it.
pub fn system_dir(state_dir: &Path) -> PathBuf {
    let mut n = state_dir.file_name().unwrap_or_default().to_os_string();
    n.push("-system");
    state_dir.with_file_name(n)
}

/// Refuses a build older than this one.
fn refuse_older(new: &str) -> anyhow::Result<()> {
    let have = env!("CARGO_PKG_VERSION");
    if parse_version(new) < parse_version(have) {
        anyhow::bail!("version {new} is older than the {have} that's here: an update only goes forward");
    }
    Ok(())
}

/// Whether this device can install updates by itself (the helper units are there).
pub fn ready_here() -> anyhow::Result<()> {
    if public_key().is_none() {
        anyhow::bail!("this agent was built without a release key, so it can't check updates: update it with install.sh");
    }
    if !Path::new(UNIT_UPDATE_PATH).exists() {
        anyhow::bail!("this device needs install.sh run once more (it adds the services that install updates)");
    }
    Ok(())
}

/// The version a build reports (it must run on this device).
fn version_of(exe: &Path) -> anyhow::Result<String> {
    let out = std::process::Command::new(exe).arg("version").output().map_err(|e| anyhow::anyhow!("the new build doesn't run here: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let v = text.trim().strip_prefix("satellite-agent ").ok_or_else(|| anyhow::anyhow!("the new build doesn't run here: {}", text.trim()))?;
    Ok(v.to_string())
}

/// Checks a new build and leaves it for the update service. Returns its version.
pub fn stage(state_dir: &Path, data: &[u8], sig_text: &str) -> anyhow::Result<String> {
    ready_here()?;
    let name = asset_name();
    verify(&name, data, sig_text)?;
    let dir = update_dir(state_dir);
    std::fs::create_dir_all(&dir)?;
    let exe = dir.join("satellite-agent");
    let at = crate::own::open_dir(&dir.canonicalize()?)?;
    crate::own::put(&at, "satellite-agent", data, 0o700, None)?;
    crate::own::put(&at, "satellite-agent.sig", sig_text.as_bytes(), 0o600, None)?;
    let version = version_of(&exe)?;
    refuse_older(&version)?;
    satellite_proto::identity::write_private(&dir.join("ready"), serde_json::json!({ "version": version, "from": env!("CARGO_PKG_VERSION"), "at": crate::state::now() }).to_string().as_bytes())?;
    Ok(version)
}

/// "0.2.10" → (0, 2, 10), for comparing.
pub fn parse_version(v: &str) -> (u64, u64, u64) {
    let mut it = v.trim().trim_start_matches('v').split(['.', '-', '+']).map(|p| p.parse::<u64>().unwrap_or(0));
    (it.next().unwrap_or(0), it.next().unwrap_or(0), it.next().unwrap_or(0))
}

fn repo_or_default(repo: &str) -> anyhow::Result<String> {
    let r = if repo.trim().is_empty() { built_repo() } else { repo.trim() };
    let ok = r.split('/').count() == 2 && r.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b)) && !r.contains("..");
    if !ok {
        anyhow::bail!("which GitHub repository? (\"owner/name\"; this agent wasn't built with one)");
    }
    Ok(r.to_string())
}

/// The newest release on GitHub and whether it's newer than this agent.
pub fn check(repo: &str) -> anyhow::Result<serde_json::Value> {
    let repo = repo_or_default(repo)?;
    let r = crate::net::get_json(&format!("https://api.github.com/repos/{repo}/releases/latest"))?;
    let tag = r["tag_name"].as_str().unwrap_or_default().to_string();
    let has_asset = r["assets"].as_array().is_some_and(|a| a.iter().any(|x| x["name"].as_str() == Some(asset_name().as_str())));
    let current = env!("CARGO_PKG_VERSION");
    Ok(serde_json::json!({
        "repo": repo,
        "current": current,
        "latest": tag.trim_start_matches('v'),
        "tag": tag,
        "newer": parse_version(&tag) > parse_version(current),
        "has_build": has_asset,
        "notes": r["body"].as_str().unwrap_or_default(),
        "url": r["html_url"].as_str().unwrap_or_default(),
        "ready": ready_here().err().map(|e| e.to_string()),
    }))
}

/// Downloads this device's build and its signature from a release, and stages it.
pub fn download(state_dir: &Path, repo: &str, tag: &str, progress: &dyn Fn(u64, Option<u64>)) -> anyhow::Result<String> {
    ready_here()?;
    let repo = repo_or_default(repo)?;
    let base = if tag.is_empty() { format!("https://github.com/{repo}/releases/latest/download") } else { format!("https://github.com/{repo}/releases/download/{tag}") };
    let name = asset_name();
    let sig = crate::net::get_text(&format!("{base}/{name}.sig"), 4096)?;
    let dir = update_dir(state_dir);
    std::fs::create_dir_all(&dir)?;
    let part = dir.join("download.part");
    crate::net::download(&format!("{base}/{name}"), &part, MAX_SIZE, progress)?;
    let data = std::fs::read(&part)?;
    let _ = std::fs::remove_file(&part);
    stage(state_dir, &data, &sig)
}

/// Reads the staged build as root, trusting nothing in that folder (the agent's user could change it at any time):
/// no link is followed, only ordinary files are read, and the signature is checked on what was read.
fn take_staged(dir: &std::os::fd::OwnedFd, check: &dyn Fn(&[u8], &str) -> anyhow::Result<()>) -> anyhow::Result<Vec<u8>> {
    let sig = crate::own::read(dir, "satellite-agent.sig", 4096).map_err(|e| anyhow::anyhow!("the signature: {e}"))?;
    let data = crate::own::read(dir, "satellite-agent", MAX_SIZE).map_err(|e| anyhow::anyhow!("the new build: {e}"))?;
    check(&data, &String::from_utf8_lossy(&sig))?;
    Ok(data)
}

/// Run as root by satellite-agent-update.service: installs what `stage` left, and brings the services up to date
/// (an agent that isn't root asks for only that by leaving the marker without a build).
pub fn apply(config: &Path, state_dir: &Path) -> anyhow::Result<()> {
    // (nothing there, or a link: nothing to do)
    let Ok(dir) = crate::own::open_dir(&update_dir(&state_dir.canonicalize()?)) else { return Ok(()) };
    // the marker goes first, so a failure can't make systemd start this again and again
    if crate::own::remove(&dir, "ready").is_err() {
        return Ok(());
    }
    let current = std::env::current_exe()?;
    install_units(&current, config, state_dir)?;
    if crate::own::open_file(&dir, "satellite-agent").is_err() {
        println!("the services are up to date");
        return Ok(());
    }
    let sys = system_dir(state_dir);
    let _ = std::fs::remove_file(sys.join("failed"));
    let r = (|| -> anyhow::Result<(String, String)> {
        let data = take_staged(&dir, &|data, sig| verify(&asset_name(), data, sig))?;
        // its place is a folder only root writes in
        let bin = crate::own::open_dir(&current.parent().ok_or_else(|| anyhow::anyhow!("bad path"))?.canonicalize()?)?;
        crate::own::put(&bin, ".satellite-agent.new", &data, 0o755, None)?;
        let new = current.with_file_name(".satellite-agent.new");
        std::fs::set_permissions(&new, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
        let to = version_of(&new).and_then(|v| refuse_older(&v).map(|_| v)).inspect_err(|_| {
            let _ = std::fs::remove_file(&new);
        })?;
        std::fs::copy(&current, current.with_file_name("satellite-agent.old"))?;
        std::fs::rename(&new, &current)?;
        Ok((env!("CARGO_PKG_VERSION").to_string(), to))
    })();
    let _ = crate::own::remove(&dir, "satellite-agent");
    match r {
        Ok((from, to)) => {
            // (first: it was about the update before)
            let _ = std::fs::remove_file(sys.join("rolled-back"));
            std::fs::write(sys.join("installed"), serde_json::json!({ "from": from, "to": to, "at": crate::state::now() }).to_string())?;
            println!("updated the agent from {from} to {to}; restarting it");
            let _ = std::process::Command::new("systemctl").args(["restart", "satellite-agent"]).status();
            Ok(())
        }
        Err(e) => {
            std::fs::write(sys.join("failed"), serde_json::json!({ "error": e.to_string(), "at": crate::state::now() }).to_string())?;
            Err(e)
        }
    }
}

/// The last update, for the manager ({"from", "to", "at", "rolled_back", "failed"}), and alerts for news since the
/// agent last started.
pub fn last_update(state_dir: &Path) -> Option<serde_json::Value> {
    // agents up to 1.1.1 kept these with the staged build
    let dir = [system_dir(state_dir), update_dir(state_dir)].into_iter().find(|d| ["installed", "failed"].iter().any(|f| d.join(f).exists()))?;
    let read = |n: &str| std::fs::read_to_string(dir.join(n)).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
    let mut v = read("installed").unwrap_or_else(|| serde_json::json!({}));
    if dir.join("rolled-back").exists() {
        v["rolled_back"] = true.into();
    }
    if let Some(f) = read("failed") {
        v["failed"] = f;
    }
    Some(v)
}

/// At start: announces an update that happened (or was rolled back), once.
pub fn announce(state_dir: &Path) {
    let dir = update_dir(state_dir);
    let seen = dir.join("announced");
    let Some(v) = last_update(state_dir) else { return };
    let key = v.to_string();
    if v["to"].is_null() {
        return;
    }
    if std::fs::read_to_string(&seen).ok().as_deref() == Some(key.as_str()) {
        return;
    }
    let _ = std::fs::write(&seen, &key);
    let (from, to) = (v["from"].as_str().unwrap_or("?"), v["to"].as_str().unwrap_or("?"));
    if v["rolled_back"].as_bool() == Some(true) {
        crate::alerts::raise("agent_rolled_back", None, &format!("The agent update to {to} didn't start, so the device went back to {from}."));
    } else {
        crate::alerts::raise("agent_updated", None, &format!("The agent was updated from {from} to {to}."));
    }
}

/* ---------------- the systemd units ---------------- */

/// The helper units, for this agent's program and state folder. (In ExecStart, systemd reads "$" itself:
/// the shell's "$(…)" is written "$$(…)".)
pub fn unit_files(exe: &Path, config: &Path, state_dir: &Path) -> Vec<(&'static str, String)> {
    let (upd, sys) = (update_dir(state_dir), system_dir(state_dir));
    let b = exe.display();
    // the one who may ask for sandboxed servers: the agent, which runs as the state folder's owner
    let agent = state_dir.canonicalize().ok().and_then(|d| crate::own::owner_of(&d)).map_or(0, |x| x.0);
    vec![
        (
            UNIT_SANDBOX_SOCKET,
            format!("[Unit]\nDescription=Satellite agent: where it asks for sandboxed servers\n\n[Socket]\nListenStream={}\nSocketUser={agent}\nSocketMode=0600\nAccept=yes\nMaxConnections=128\n\n[Install]\nWantedBy=sockets.target\n", crate::sandbox::SOCKET),
        ),
        (
            UNIT_SANDBOX,
            format!(
                "[Unit]\nDescription=Satellite agent: a sandboxed server\nCollectMode=inactive-or-failed\n\n[Service]\nExecStart={b} --config {} sandbox-helper\nStandardInput=socket\nStandardOutput=journal\nStandardError=journal\nOOMScoreAdjust=-500\nTimeoutStopSec=120\n",
                config.display()
            ),
        ),
        (UNIT_UPDATE_PATH, format!("[Unit]\nDescription=Satellite agent: watch for an update to install\n\n[Path]\nPathExists={}\n\n[Install]\nWantedBy=multi-user.target\n", upd.join("ready").display())),
        (UNIT_UPDATE, format!("[Unit]\nDescription=Satellite agent: install a checked update\n\n[Service]\nType=oneshot\nExecStart={b} --config {} apply-update\n", config.display())),
        (
            UNIT_ROLLBACK,
            format!(
                "[Unit]\nDescription=Satellite agent: go back to the previous agent if a new one doesn't start\n\n[Service]\nType=oneshot\n\
                 ExecStart=/bin/sh -c 'if [ -f {b}.old ] && [ -n \"$$(find {sys}/installed -mmin -15 2>/dev/null)\" ]; then mv -f {b}.old {b}; touch {sys}/rolled-back; else sleep 30; fi; systemctl reset-failed satellite-agent; systemctl start satellite-agent'\n",
                sys = sys.display()
            ),
        ),
    ]
}

/// Lines the agent's own unit needs (in [Unit]): give up after five quick failures, then run the rollback.
pub const MAIN_UNIT_LINES: &str = "StartLimitIntervalSec=300\nStartLimitBurst=5\nOnFailure=satellite-agent-rollback.service\n";

/// The agent's unit with the update lines in [Unit] (and Delegate=yes in [Service]), if they aren't yet.
pub fn patch_main_unit(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        out.push_str(line);
        out.push('\n');
        if line.trim() == "[Unit]" && !text.contains("OnFailure=satellite-agent-rollback") {
            out.push_str(MAIN_UNIT_LINES);
        }
        if line.trim() == "[Service]" && !text.contains("Delegate=") {
            out.push_str("Delegate=yes\n");
        }
    }
    out
}

/// `satellite-agent install-units` (install.sh, as root): writes the helper units and updates the agent's own.
pub fn install_units(exe: &Path, config: &Path, state_dir: &Path) -> anyhow::Result<()> {
    for (path, text) in unit_files(exe, config, state_dir) {
        std::fs::write(path, text)?;
    }
    if let Ok(t) = std::fs::read_to_string(crate::setup::UNIT_PATH) {
        let p = patch_main_unit(&t);
        if p != t {
            std::fs::write(crate::setup::UNIT_PATH, p)?;
        }
    }
    let sys = system_dir(state_dir);
    std::fs::create_dir_all(&sys)?;
    std::fs::set_permissions(&sys, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    // the agent stages updates here: in server-only mode it runs as the state folder's owner, not root
    crate::own::as_owner(&state_dir.canonicalize()?, || std::fs::create_dir_all(update_dir(state_dir)))?;
    let sh = |args: &[&str]| std::process::Command::new("systemctl").args(args).status().map(|s| s.success()).unwrap_or(false);
    sh(&["daemon-reload"]);
    sh(&["enable", "--now", "satellite-agent-update.path"]);
    // (restarted, as whom it's for can have changed; sandboxes that run go on)
    sh(&["enable", "satellite-sandbox.socket"]);
    sh(&["restart", "satellite-sandbox.socket"]);
    Ok(())
}

/// At start: after an update, the services can still be the ones the agent before it wrote. Root writes them now; an
/// agent that isn't root leaves the marker, and the update service does it.
pub fn refresh_units(exe: &Path, config: &Path, state_dir: &Path) {
    if !Path::new(UNIT_UPDATE_PATH).exists() || unit_files(exe, config, state_dir).iter().all(|(p, t)| std::fs::read_to_string(p).is_ok_and(|have| have == *t)) {
        return;
    }
    let r = if crate::pty::is_root() {
        install_units(exe, config, state_dir)
    } else {
        std::fs::create_dir_all(update_dir(state_dir)).map_err(Into::into).and_then(|_| satellite_proto::identity::write_private(&update_dir(state_dir).join("ready"), b"{}"))
    };
    if let Err(e) = r {
        eprintln!("the agent's services couldn't be brought up to date: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_staged_build_is_not_trusted() {
        let d = std::env::temp_dir().canonicalize().unwrap().join(format!("sat-upd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let dir = crate::own::open_dir(&d).unwrap();
        let ok = |_: &[u8], _: &str| Ok(());
        let (exe, sig) = (d.join("satellite-agent"), d.join("satellite-agent.sig"));
        std::fs::write(d.join("secret"), "root's").unwrap();
        // a link to something only root can read, or a pipe that never answers
        std::os::unix::fs::symlink(d.join("secret"), &exe).unwrap();
        std::fs::write(&sig, "s").unwrap();
        assert!(take_staged(&dir, &ok).is_err());
        std::fs::remove_file(&exe).unwrap();
        std::fs::remove_file(&sig).unwrap();
        std::fs::write(&exe, "build").unwrap();
        nix::unistd::mkfifo(&sig, nix::sys::stat::Mode::S_IRWXU).unwrap();
        assert!(take_staged(&dir, &ok).is_err());
        std::fs::remove_file(&sig).unwrap();
        std::fs::write(&sig, "s").unwrap();
        assert_eq!(take_staged(&dir, &ok).unwrap(), b"build");
        assert!(take_staged(&dir, &|_, _| anyhow::bail!("bad signature")).is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn updates_only_go_forward() {
        let (a, b, c) = parse_version(env!("CARGO_PKG_VERSION"));
        assert!(refuse_older(&format!("{a}.{b}.{}", c + 1)).is_ok() && refuse_older(env!("CARGO_PKG_VERSION")).is_ok());
        assert!(refuse_older("0.9.9").is_err() && refuse_older("nonsense").is_err());
        assert_eq!(system_dir(Path::new("/var/lib/satellite")), Path::new("/var/lib/satellite-system"));
    }

    #[test]
    fn signatures() {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let kp = ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let data = b"agent bytes";
        let sig = format!("satellite-sig-v1 {}\n", base64::engine::general_purpose::STANDARD.encode(kp.sign(&signed_message("satellite-agent-x86_64", data)).as_ref()));
        let key = ring::signature::KeyPair::public_key(&kp).as_ref().to_vec();
        assert!(verify_with(&key, "satellite-agent-x86_64", data, &sig).is_ok());
        assert!(verify_with(&key, "satellite-agent-aarch64", data, &sig).is_err(), "another CPU's name");
        assert!(verify_with(&key, "satellite-agent-x86_64", b"other bytes", &sig).is_err(), "changed bytes");
        assert!(verify_with(&key, "satellite-agent-x86_64", data, "garbage").is_err());
    }

    #[test]
    fn versions_and_units() {
        assert!(parse_version("v0.10.0") > parse_version("0.9.12"));
        assert_eq!(parse_version("1.2.3-beta.1"), (1, 2, 3));
        let unit = "[Unit]\nDescription=x\n\n[Service]\nUser=pi\n";
        let p = patch_main_unit(unit);
        assert!(p.contains("[Unit]\nStartLimitIntervalSec=300") && p.contains("[Service]\nDelegate=yes"));
        assert_eq!(patch_main_unit(&p), p, "patching twice changes nothing");
    }
}
