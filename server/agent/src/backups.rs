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

/// Whose the instance's files and backups are, when the agent is root and has to say so.
fn whose(s: &Server) -> anyhow::Result<Option<crate::own::Ids>> {
    if crate::pty::is_root() { crate::mods::owner(s).map(Some) } else { Ok(None) }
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
    // the server's user can change this folder while it's written to (it's theirs): it's opened once, without
    // following links, and everything goes through that; tar itself runs as that user
    let ids = whose(s)?;
    let out_dir = dir_for(&s.id);
    let real = real_dir(&out_dir)?;
    let folder = crate::own::make_dirs(&real, ids)?;
    let now = crate::state::now();
    // two backups in the same second: numbered
    let mut name = format!("{}-{}.tar.gz", crate::history::local_stamp(now), kind);
    let mut n = 2;
    while out_dir.join(&name).exists() {
        name = format!("{}-{}-{n}.tar.gz", crate::history::local_stamp(now), kind);
        n += 1;
    }
    let part = crate::own::part_name(&name);
    let packed = crate::own::create(&folder, &part, 0o644, ids)?;
    let total: u64 = what.iter().map(|m| crate::fileops::tree_size(&dir.join(m))).sum::<u64>().max(1);
    line(format!("Backing up {} ({}: about {} MB before compressing)", s.name(), if scope == "full" { "the whole folder" } else { "saves, plugins and settings" }, total / 1_000_000));
    let mut cmd = tokio::process::Command::new("tar");
    cmd.arg("--use-compress-program=gzip -1").args(["-c", "-f", "-"]).args(&what).current_dir(&dir);
    crate::own::command_as(&mut cmd, ids);
    cmd.stdout(packed.try_clone()?).stderr(std::process::Stdio::null());
    let started = cmd.spawn();
    if started.is_err() {
        let _ = crate::own::remove(&folder, &part);
    }
    let mut child = started?;
    // progress: compressed size against the folder's size (roughly; saves compress well)
    let status = loop {
        tokio::select! {
            st = child.wait() => break st?,
            _ = tokio::time::sleep(Duration::from_millis(700)) => {
                let done = packed.metadata().map(|m| m.len()).unwrap_or(0);
                emit(JobEvent { progress: Some((done as f32 * 2.0 / total as f32).min(0.98)), ..Default::default() });
            }
        }
    };
    // tar's 1: a file changed while it was read (the server kept writing): the backup is still good
    if !(status.success() || status.code() == Some(1)) {
        let _ = crate::own::remove(&folder, &part);
        anyhow::bail!("tar failed ({status})");
    }
    crate::own::rename_in(&folder, &part, &name)?;
    let (build, branch) = crate::steam::installed(&dir).map(|(b, br)| (Some(b), Some(br))).unwrap_or((None, None));
    let meta = Meta { name: name.clone(), instance: s.id.clone(), created_unix: now, scope: scope.into(), kind: kind.into(), label: label.trim().chars().take(100).collect(), size: packed.metadata()?.len(), game: spec.game.clone(), build, branch, path_shown: None };
    crate::own::put(&folder, &format!("{name}.json"), &serde_json::to_vec_pretty(&meta)?, 0o644, ids)?;
    line(format!("Backup done: {name} ({} MB)", meta.size / 1_000_000));
    prune(&s.id, spec.keep_backups);
    Ok(meta)
}

/// A backups folder's real path: the instances' folder can be reached through a link, but what's below it can't.
fn real_dir(dir: &Path) -> anyhow::Result<PathBuf> {
    // <instances>/.backups/<identity>
    let (Some(base), Some(backups), Some(id)) = (dir.parent().and_then(|p| p.parent()), dir.parent().and_then(|p| p.file_name()), dir.file_name()) else { anyhow::bail!("bad backups folder") };
    Ok(base.canonicalize().map_err(|e| anyhow::anyhow!("{}: {e}", base.display()))?.join(backups).join(id))
}

/// Keeps the newest `keep` automatic backups (manual ones aren't counted or removed).
fn prune(id: &str, keep: u32) {
    if keep == 0 {
        return;
    }
    let Ok(dir) = real_dir(&dir_for(id)).and_then(|d| crate::own::open_dir(&d)) else { return };
    for m in list(id).into_iter().filter(|m| m.kind != "manual").skip(keep as usize) {
        let _ = crate::own::remove(&dir, &m.name);
        let _ = crate::own::remove(&dir, &format!("{}.json", m.name));
    }
}

pub fn delete(id: &str, name: &str) -> anyhow::Result<()> {
    if !valid_name(name) {
        anyhow::bail!("no such backup");
    }
    let dir = crate::own::open_dir(&real_dir(&dir_for(id))?)?;
    crate::own::remove(&dir, name).map_err(|_| anyhow::anyhow!("no backup {name}"))?;
    let _ = crate::own::remove(&dir, &format!("{name}.json"));
    Ok(())
}

/// An instance's new identity: its backups move along.
pub fn rename_instance(old: &str, new: &str) {
    let (a, b) = (dir_for(old), dir_for(new));
    if let (Ok(a), Ok(b)) = (real_dir(&a), real_dir(&b)) {
        let _ = crate::own::rename(&a, &b);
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
    let ids = whose(s)?;
    let folder = real_dir(&dir_for(&s.id)).and_then(|d| crate::own::open_dir(&d)).map_err(|_| anyhow::anyhow!("no backup {name}"))?;
    let archive = || crate::own::open_file(&folder, name).map_err(|_| anyhow::anyhow!("no backup {name}"));
    archive()?;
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
    let out = tokio::process::Command::new("tar").args(["-t", "-z", "-f", "-"]).stdin(archive()?).output().await?;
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
        for e in crate::own::maybe_as(ids, || std::fs::read_dir(&dir))?.flatten() {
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
    // all of it as the server's user: it's their folder
    crate::own::maybe_as(ids, || -> std::io::Result<()> {
        std::fs::create_dir_all(&aside)?;
        for t in &tops {
            let p = dir.join(t);
            if p.exists() || p.is_symlink() {
                std::fs::rename(&p, aside.join(t))?;
            }
        }
        Ok(())
    })?;
    line(format!("Restoring {name}"));
    let mut cmd = tokio::process::Command::new("tar");
    cmd.args(["-x", "-z", "-f", "-", "--no-same-owner"]).current_dir(&dir).stdin(archive()?);
    crate::own::command_as(&mut cmd, ids);
    let ok = cmd.status().await?.success();
    crate::own::maybe_as(ids, || {
        if !ok {
            for t in &tops {
                let _ = std::fs::remove_dir_all(dir.join(t));
                let _ = std::fs::remove_file(dir.join(t));
                if aside.join(t).exists() {
                    let _ = std::fs::rename(aside.join(t), dir.join(t));
                }
            }
        }
        let _ = std::fs::remove_dir_all(&aside);
    });
    if !ok {
        anyhow::bail!("unpacking the backup failed; everything is as it was");
    }
    line("Restored".into());
    Ok(serde_json::json!({ "restored": name }))
}
