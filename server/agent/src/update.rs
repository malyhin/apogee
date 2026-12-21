//! Agent updates: only builds signed with the release key (server/keys/update.pub, built into the agent) are installed.
//!
//! A new build reaches the device one of two ways: the manager uploads it (with its .sig), or the agent downloads
//! both from the GitHub release. Either way the agent checks the signature and that the build runs here, then
//! leaves it in `<state>/update/` with a `ready` marker. A small root service (satellite-agent-update, started by
//! a systemd path unit when the marker appears) runs the installed agent as `apply-update`: it copies the staged
//! build somewhere only root can write, checks the signature again on that copy, keeps the current program as
//! `.old`, swaps the new one in and restarts the agent. If the new agent then fails to start five times within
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
    let tmp = dir.join(".satellite-agent.part");
    std::fs::write(&tmp, data)?;
    std::fs::set_permissions(&tmp, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    std::fs::rename(&tmp, &exe)?;
    std::fs::write(dir.join("satellite-agent.sig"), sig_text)?;
    let version = version_of(&exe)?;
    let _ = std::fs::remove_file(dir.join("failed"));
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

/// Run as root by satellite-agent-update.service: installs what `stage` left. Never trusts the staged file
/// (the agent's user could change it): copies it where only root writes, and checks that copy.
pub fn apply(state_dir: &Path) -> anyhow::Result<()> {
    let dir = update_dir(state_dir);
    let ready = dir.join("ready");
    if !ready.exists() {
        return Ok(());
    }
    // the marker goes first, so a failure can't make systemd start this again and again
    let _ = std::fs::remove_file(&ready);
    let r = (|| -> anyhow::Result<(String, String)> {
        let current = std::env::current_exe()?;
        let new = current.with_file_name(".satellite-agent.new");
        std::fs::copy(dir.join("satellite-agent"), &new)?;
        std::fs::set_permissions(&new, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
        let data = std::fs::read(&new)?;
        let sig = std::fs::read_to_string(dir.join("satellite-agent.sig"))?;
        if let Err(e) = verify(&asset_name(), &data, &sig) {
            let _ = std::fs::remove_file(&new);
            return Err(e);
        }
        let to = version_of(&new)?;
        std::fs::copy(&current, current.with_file_name("satellite-agent.old"))?;
        std::fs::rename(&new, &current)?;
        Ok((env!("CARGO_PKG_VERSION").to_string(), to))
    })();
    let _ = std::fs::remove_file(dir.join("satellite-agent"));
    match r {
        Ok((from, to)) => {
            std::fs::write(dir.join("installed"), serde_json::json!({ "from": from, "to": to, "at": crate::state::now() }).to_string())?;
            let _ = std::fs::remove_file(dir.join("rolled-back"));
            println!("updated the agent from {from} to {to}; restarting it");
            let _ = std::process::Command::new("systemctl").args(["restart", "satellite-agent"]).status();
            Ok(())
        }
        Err(e) => {
            std::fs::write(dir.join("failed"), serde_json::json!({ "error": e.to_string(), "at": crate::state::now() }).to_string())?;
            Err(e)
        }
    }
}

/// The last update, for the manager ({"from", "to", "at", "rolled_back", "failed"}), and alerts for news since the
/// agent last started.
pub fn last_update(state_dir: &Path) -> Option<serde_json::Value> {
    let dir = update_dir(state_dir);
    let read = |n: &str| std::fs::read_to_string(dir.join(n)).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
    let mut v = read("installed")?;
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

/// The three helper units, for this agent's program and state folder. (In ExecStart, systemd reads "$" itself:
/// the shell's "$(…)" is written "$$(…)".)
pub fn unit_files(exe: &Path, config: &Path, state_dir: &Path) -> Vec<(&'static str, String)> {
    let upd = update_dir(state_dir);
    let b = exe.display();
    vec![
        (UNIT_UPDATE_PATH, format!("[Unit]\nDescription=Satellite agent: watch for an update to install\n\n[Path]\nPathExists={}\n\n[Install]\nWantedBy=multi-user.target\n", upd.join("ready").display())),
        (UNIT_UPDATE, format!("[Unit]\nDescription=Satellite agent: install a checked update\n\n[Service]\nType=oneshot\nExecStart={b} --config {} apply-update\n", config.display())),
        (
            UNIT_ROLLBACK,
            format!(
                "[Unit]\nDescription=Satellite agent: go back to the previous agent if a new one doesn't start\n\n[Service]\nType=oneshot\n\
                 ExecStart=/bin/sh -c 'if [ -f {b}.old ] && [ -n \"$$(find {upd}/installed -mmin -15 2>/dev/null)\" ]; then mv -f {b}.old {b}; touch {upd}/rolled-back; else sleep 30; fi; systemctl reset-failed satellite-agent; systemctl start satellite-agent'\n",
                upd = upd.display()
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
    // the agent stages updates here: in server-only mode it runs as the state folder's owner, not root
    let upd = update_dir(state_dir);
    std::fs::create_dir_all(&upd)?;
    if let Ok(md) = std::fs::metadata(state_dir) {
        use std::os::unix::fs::MetadataExt;
        let _ = std::os::unix::fs::chown(&upd, Some(md.uid()), Some(md.gid()));
    }
    let sh = |args: &[&str]| std::process::Command::new("systemctl").args(args).status().map(|s| s.success()).unwrap_or(false);
    sh(&["daemon-reload"]);
    sh(&["enable", "--now", "satellite-agent-update.path"]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
