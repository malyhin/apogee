//! Backups of instances: `<instances folder>/.backups/<identity>/<time>-<kind>.tar.gz`, each with a `.json`
//! beside it saying what it holds. Beside the instances, so they're on the same disk and can be downloaded from
//! Files (where the instances folder isn't set, the agent's state folder is used).
//!
//! A running Rust server is told to save over RCON first, then copied while it keeps running. "saves" holds what
//! can't be downloaded again (server/<identity>, plugins, settings); "full" holds the whole folder. Restoring
//! needs the instance stopped, and takes a "before-restore" backup of what it replaces first.

use crate::server::Server;
use satellite_proto::JobEvent;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// What "saves" holds for Rust (whichever exist): the saves and identities, plugins and their data, settings.
const RUST_SAVES: [&str; 6] = ["server", "oxide", "carbon", "server.env", "start.sh", "cfg"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Meta {
    pub name: String,
    pub instance: String,
    pub created_unix: u64,
    /// "saves" or "full".
    pub scope: String,
    /// "manual", "scheduled", "before-update", "before-wipe", "before-restore".
    pub kind: String,
    #[serde(default)]
    pub label: String,
    pub size: u64,
    #[serde(default)]
    pub game: String,
    #[serde(default)]
    pub build: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    /// Where it is, as Files shows it (filled in when listed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_shown: Option<String>,
}

/// The folder for an instance's backups.
pub fn dir_for(id: &str) -> PathBuf {
    let root = crate::instances::reg().root();
    let base = if root.as_os_str().is_empty() || root == Path::new("/") {
        crate::history::stats_dir().and_then(|d| d.parent().map(|p| p.join("backups"))).unwrap_or_else(|| PathBuf::from("/var/lib/satellite/backups"))
    } else {
        root.join(".backups")
    };
    base.join(id)
}

fn valid_name(n: &str) -> bool {
    n.ends_with(".tar.gz") && !n.starts_with('.') && n.len() < 120 && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// An instance's backups, newest first.
pub fn list(id: &str) -> Vec<Meta> {
    let dir = dir_for(id);
    let mut out: Vec<Meta> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            if !valid_name(&n) {
                return None;
            }
            let meta_path = dir.join(format!("{n}.json"));
            let mut m: Meta = std::fs::read(&meta_path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_else(|| Meta {
                name: n.clone(),
                instance: id.into(),
                created_unix: e.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0),
                scope: "full".into(),
                kind: "manual".into(),
                label: String::new(),
                size: 0,
                game: String::new(),
                build: None,
                branch: None,
                path_shown: None,
            });
            m.size = e.metadata().map(|x| x.len()).unwrap_or(m.size);
            m.name = n;
            Some(m)
        })
        .collect();
    out.sort_by(|a, b| b.created_unix.cmp(&a.created_unix).then(b.name.cmp(&a.name)));
    out
}

fn give_to(p: &Path, run_as: &str) {
    if crate::pty::is_root() && !run_as.is_empty() {
        if let Ok((u, g)) = crate::setup::owner_ids(run_as) {
            let _ = std::os::unix::fs::chown(p, Some(u), Some(g));
        }
    }
}

/// What a backup holds, relative to the instance's folder.
fn members(dir: &Path, game: &str, scope: &str) -> Vec<String> {
    if scope == "full" || !crate::games::is_rust(game) {
        return vec![".".into()];
    }
    RUST_SAVES.iter().filter(|m| dir.join(m).exists()).map(|m| m.to_string()).collect()
}

/// Takes a backup. `kind`: why (see Meta). Saves first over RCON if the server runs.
pub async fn create(s: &Arc<Server>, scope: &str, kind: &str, label: &str, emit: &(dyn Fn(JobEvent) + Send + Sync)) -> anyhow::Result<Meta> {
    let spec = s.spec();
    let scope = if scope == "full" { "full" } else { "saves" };
    let line = |l: String| emit(JobEvent { line: Some(l), ..Default::default() });
    if s.pid().is_some() {
        if let Ok((port, pw)) = crate::rcon::of(s) {
            line("Saving the world first".into());
            match crate::rcon::command(port, &pw, "server.save", 180).await {
                Ok(_) => tokio::time::sleep(Duration::from_secs(2)).await,
                Err(e) => line(format!("Couldn't ask it to save ({e}); copying what's on disk")),
            }
        }
    }
    let dir = s.dir();
    let what = members(&dir, &spec.game, scope);
    if what.is_empty() {
        anyhow::bail!("there's nothing to back up yet in {} (no saves)", dir.display());
    }
    let out_dir = dir_for(&s.id);
    std::fs::create_dir_all(&out_dir)?;
    give_to(&out_dir, &spec.run_as);
    if let Some(p) = out_dir.parent() {
        give_to(p, &spec.run_as);
    }
    let now = crate::state::now();
    // two backups in the same second: numbered
    let mut name = format!("{}-{}.tar.gz", crate::history::local_stamp(now), kind);
    let mut n = 2;
    while out_dir.join(&name).exists() {
        name = format!("{}-{}-{n}.tar.gz", crate::history::local_stamp(now), kind);
        n += 1;
    }
    let out = out_dir.join(&name);
    let part = out_dir.join(format!(".{name}.part"));
    let total: u64 = what.iter().map(|m| crate::fileops::tree_size(&dir.join(m))).sum::<u64>().max(1);
    line(format!("Backing up {} ({}: about {} MB before compressing)", s.name(), if scope == "full" { "the whole folder" } else { "saves, plugins and settings" }, total / 1_000_000));
    let mut cmd = tokio::process::Command::new("tar");
    cmd.arg("--use-compress-program=gzip -1").arg("-cf").arg(&part).arg("-C").arg(&dir).args(&what);
    cmd.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn()?;
    // progress: compressed size against the folder's size (roughly; saves compress well)
    let status = loop {
        tokio::select! {
            st = child.wait() => break st?,
            _ = tokio::time::sleep(Duration::from_millis(700)) => {
                let done = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
                emit(JobEvent { progress: Some((done as f32 * 2.0 / total as f32).min(0.98)), ..Default::default() });
            }
        }
    };
    // tar's 1: a file changed while it was read (the server kept writing): the backup is still good
    if !(status.success() || status.code() == Some(1)) {
        let _ = std::fs::remove_file(&part);
        anyhow::bail!("tar failed ({status})");
    }
    std::fs::rename(&part, &out)?;
    give_to(&out, &spec.run_as);
    let (build, branch) = crate::steam::installed(&dir).map(|(b, br)| (Some(b), Some(br))).unwrap_or((None, None));
    let meta = Meta { name: name.clone(), instance: s.id.clone(), created_unix: now, scope: scope.into(), kind: kind.into(), label: label.trim().chars().take(100).collect(), size: std::fs::metadata(&out)?.len(), game: spec.game.clone(), build, branch, path_shown: None };
    let mp = out_dir.join(format!("{name}.json"));
    std::fs::write(&mp, serde_json::to_vec_pretty(&meta)?)?;
    give_to(&mp, &spec.run_as);
    line(format!("Backup done: {name} ({} MB)", meta.size / 1_000_000));
    prune(&s.id, spec.keep_backups);
    Ok(meta)
}

/// Keeps the newest `keep` automatic backups (manual ones aren't counted or removed).
fn prune(id: &str, keep: u32) {
    if keep == 0 {
        return;
    }
    let dir = dir_for(id);
    for m in list(id).into_iter().filter(|m| m.kind != "manual").skip(keep as usize) {
        let _ = std::fs::remove_file(dir.join(&m.name));
        let _ = std::fs::remove_file(dir.join(format!("{}.json", m.name)));
    }
}

pub fn delete(id: &str, name: &str) -> anyhow::Result<()> {
    if !valid_name(name) {
        anyhow::bail!("no such backup");
    }
    let dir = dir_for(id);
    std::fs::remove_file(dir.join(name)).map_err(|_| anyhow::anyhow!("no backup {name}"))?;
    let _ = std::fs::remove_file(dir.join(format!("{name}.json")));
    Ok(())
}

/// An instance's new identity: its backups move along.
pub fn rename_instance(old: &str, new: &str) {
    let (a, b) = (dir_for(old), dir_for(new));
    if a.exists() && !b.exists() {
        let _ = std::fs::rename(a, b);
    }
}

/// Puts a backup back. The instance must be stopped; what it replaces is backed up first.
pub async fn restore(s: &Arc<Server>, name: &str, emit: &(dyn Fn(JobEvent) + Send + Sync)) -> anyhow::Result<serde_json::Value> {
    if !valid_name(name) {
        anyhow::bail!("no such backup");
    }
    if s.pid().is_some() {
        anyhow::bail!("stop {} first: a backup goes back only while it's stopped", s.name());
    }
    let archive = dir_for(&s.id).join(name);
    if !archive.is_file() {
        anyhow::bail!("no backup {name}");
    }
    let meta = list(&s.id).into_iter().find(|m| m.name == name);
    let scope = meta.as_ref().map(|m| m.scope.clone()).unwrap_or_else(|| "full".into());
    let line = |l: String| emit(JobEvent { line: Some(l), ..Default::default() });
    // what's there now, first (unless there's nothing yet)
    if !members(&s.dir(), &s.spec().game, &scope).is_empty() {
        line("Backing up what's there now first (\"before-restore\")".into());
        create(s, &scope, "before-restore", &format!("before restoring {name}"), emit).await?;
    }
    let _hold = s.hold("having a backup restored")?;
    let dir = s.dir();
    // the archive's top-level entries
    let out = tokio::process::Command::new("tar").arg("-tzf").arg(&archive).output().await?;
    if !out.status.success() {
        anyhow::bail!("the backup can't be read (damaged?)");
    }
    let mut tops: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.trim_start_matches("./").split('/').next().map(String::from))
        .filter(|t| !t.is_empty() && t != "." && t != "..")
        .collect();
    // a full backup replaces the whole folder: what's there now and isn't in it goes aside too
    if scope == "full" {
        for e in std::fs::read_dir(&dir)?.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if !n.starts_with(".restore-old-") {
                tops.push(n);
            }
        }
    }
    tops.sort();
    tops.dedup();
    // whatever would be replaced goes aside, and comes back if extracting fails
    let aside = dir.join(format!(".restore-old-{}", crate::state::now()));
    std::fs::create_dir_all(&aside)?;
    for t in &tops {
        let p = dir.join(t);
        if p.exists() || p.is_symlink() {
            std::fs::rename(&p, aside.join(t))?;
        }
    }
    line(format!("Restoring {name}"));
    let ok = tokio::process::Command::new("tar").arg("-xzf").arg(&archive).arg("-C").arg(&dir).arg("--no-same-owner").status().await?.success();
    if !ok {
        for t in &tops {
            let _ = std::fs::remove_dir_all(dir.join(t));
            let _ = std::fs::remove_file(dir.join(t));
            if aside.join(t).exists() {
                let _ = std::fs::rename(aside.join(t), dir.join(t));
            }
        }
        let _ = std::fs::remove_dir_all(&aside);
        anyhow::bail!("unpacking the backup failed; everything is as it was");
    }
    let _ = std::fs::remove_dir_all(&aside);
    let spec = s.spec();
    if crate::pty::is_root() && !spec.run_as.is_empty() {
        let (u, g) = crate::setup::owner_ids(&spec.run_as)?;
        let d = dir.clone();
        tokio::task::spawn_blocking(move || crate::setup::chown_tree(&d, u, g)).await?;
    }
    line("Restored".into());
    Ok(serde_json::json!({ "restored": name }))
}
