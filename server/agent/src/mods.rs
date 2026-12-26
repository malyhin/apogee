//! Carbon (carbonmod.gg), a modding framework for Rust, on the official server (x86-64): installing, updating and
//! removing it, its settings, and starting the server with it. Its plugins are in plugins.rs.
//!
//! Carbon comes from its own GitHub releases (nothing of it is part of Apogee): the archive is checked against the
//! SHA-256 GitHub lists for it, and unpacked over the server's folder as the server's user, the way its own
//! instructions say. It adds carbon/ and three files beside RustDedicated, and changes none of the game's files.
//! What the server loads is decided at each start: `launch_command` runs the instance's command with Carbon's own
//! environment script, so start.sh stays as it is. Carbon also updates itself when the server starts.

use crate::files::Files;
use crate::server::Server;
use satellite_proto::{InstanceSpec, JobEvent, ServerState};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const REPO: &str = "CarbonCommunity/Carbon";
const MAX_ARCHIVE: u64 = 300 * 1024 * 1024;
/// What Carbon puts beside RustDedicated.
const BESIDE: [&str; 3] = ["libdoorstop.so", "carbon.sh", "Carbon.targets"];
/// Carbon itself, in carbon/: replaced by an update. Everything else there is the owner's.
const PROGRAM: [&str; 3] = ["carbon/managed", "carbon/native", "carbon/tools"];
const ENVIRONMENT: &str = "carbon/tools/environment.sh";
/// While it's there, the server starts without Carbon.
const OFF: &str = "carbon/.apogee-off";
const CONFIG: &str = "carbon/config.json";

pub type Emit = Arc<dyn Fn(JobEvent) + Send + Sync>;

/// Carbon is for the official Rust server.
pub fn need_rust(s: &Server) -> anyhow::Result<()> {
    if s.spec().game != crate::games::RUST {
        anyhow::bail!("Carbon is for the official Rust server (x86-64)");
    }
    Ok(())
}

pub fn need_carbon(s: &Server) -> anyhow::Result<()> {
    need_rust(s)?;
    if !installed(&s.dir()) {
        anyhow::bail!("Carbon isn't installed in {}", s.name());
    }
    Ok(())
}

/* ---------------- the server's user ---------------- */

/// Who the instance's files belong to.
pub fn owner(s: &Server) -> anyhow::Result<(u32, u32)> {
    if !crate::pty::is_root() {
        return Ok((nix::unistd::geteuid().as_raw(), nix::unistd::getegid().as_raw()));
    }
    let (uid, gid) = crate::setup::owner_ids(&s.spec().run_as)?;
    if uid == 0 {
        anyhow::bail!("the server's files must not belong to root");
    }
    Ok((uid, gid))
}

/// Runs `f` with the server's user's access to files (this thread only). Plugins can change anything in the
/// server's folder, so an agent running as root doesn't follow what's there (a link, say) with root's access; and
/// what's made belongs to that user.
pub fn as_user<T>(ids: (u32, u32), f: impl FnOnce() -> T) -> T {
    use nix::unistd::{setfsgid, setfsuid, Gid, Uid};
    struct Back(Uid, Gid);
    impl Drop for Back {
        fn drop(&mut self) {
            setfsuid(self.0);
            setfsgid(self.1);
        }
    }
    if !crate::pty::is_root() {
        return f();
    }
    let gid = setfsgid(Gid::from_raw(ids.1));
    let _back = Back(setfsuid(Uid::from_raw(ids.0)), gid);
    f()
}

/// `as_user`, off the main thread.
pub async fn on_disk<T: Send + 'static>(ids: (u32, u32), f: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> anyhow::Result<T> {
    tokio::task::spawn_blocking(move || as_user(ids, f)).await?
}

/// Writes a file in one step: whoever reads it (the server does, all the time) sees the old one or the new one.
pub fn write_whole(path: &Path, data: &[u8]) -> anyhow::Result<()> {
    use std::io::Write;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = path.with_file_name(format!(".{name}.{:08x}.tmp", rand::random::<u32>()));
    let r = (|| {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        if let Ok(md) = std::fs::metadata(path) {
            f.set_permissions(md.permissions())?;
        }
        std::fs::rename(&tmp, path)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(r?)
}

/* ---------------- what's there ---------------- */

pub fn installed(dir: &Path) -> bool {
    dir.join("carbon/managed/Carbon.Preloader.dll").is_file() && dir.join("libdoorstop.so").is_file() && dir.join(ENVIRONMENT).is_file()
}

/// The version in a .NET library's resources: "ProductVersion", zeros up to the next 32 bits, then its text, all UTF-16.
fn product_version(dll: &[u8]) -> Option<String> {
    let key: Vec<u8> = "ProductVersion\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let at = dll.windows(key.len()).rposition(|w| w == key)? + key.len();
    let text: Vec<u16> = dll[at..].chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).skip_while(|u| *u == 0).take_while(|u| *u != 0).take(100).collect();
    // "2.0.274-ReleaseUnix+ef3eda0…": the number is what releases are called
    let v = String::from_utf16(&text).ok()?;
    let v = v.split(['-', '+']).next()?.trim();
    (!v.is_empty() && v.bytes().all(|b| b.is_ascii_digit() || b == b'.')).then(|| v.to_string())
}

/// The installed version, read from Carbon's own files: it's right after Carbon updated itself, too.
pub fn version(dir: &Path) -> Option<String> {
    installed(dir).then(|| std::fs::read(dir.join("carbon/managed/Carbon.dll")).ok().and_then(|d| product_version(&d))).flatten()
}

/// Oxide changes the game's own files, so the two can't share a server.
fn has_oxide(dir: &Path) -> bool {
    dir.join("RustDedicated_Data/Managed/Oxide.Core.dll").exists()
}

/// Sends a running server a command. Some of Carbon's commands never answer: that isn't an error here.
pub async fn tell(s: &Server, cmd: &str) -> anyhow::Result<()> {
    let (port, pw) = crate::rcon::of(s)?;
    match crate::rcon::command(port, &pw, cmd, 3).await {
        Err(e) if !e.to_string().contains("didn't answer within") => Err(e),
        _ => Ok(()),
    }
}

/// Whether the running server loaded Carbon (None: it isn't running, or isn't ready to say).
async fn loaded(s: &Server) -> Option<bool> {
    if s.status().state != ServerState::Running {
        return None;
    }
    let (port, pw) = crate::rcon::of(s).ok()?;
    match crate::rcon::command(port, &pw, "c.version", 3).await {
        Ok(r) if r.trim_start().starts_with("Carbon ") => Some(true),
        // without Carbon there's no such command, and no answer to it: does the server answer anything?
        _ => crate::rcon::serverinfo(port, &pw).await.map(|_| false),
    }
}

/// Why Carbon can't be installed in this folder, as far as the device can tell by itself.
fn obstacle(dir: &Path, branch: &str) -> Option<String> {
    if !crate::setup::is_native_rust(dir) {
        return Some(format!("there's no Rust server in {}: RustDedicated has to be right in the instance's folder. Install the game there, or change the folder in Settings", dir.display()));
    }
    if has_oxide(dir) {
        return Some("Oxide is installed here, and the two can't run together. Delete the Oxide.*.dll files in RustDedicated_Data/Managed, run a game update (it puts the game's own files back), then install Carbon".into());
    }
    tags(branch).err().map(|e| e.to_string())
}

/// Refuses an install that can't work, before anything starts.
pub async fn can_install(s: &Server) -> anyhow::Result<()> {
    need_rust(s)?;
    let (dir, branch) = (s.dir(), s.spec().branch);
    match on_disk(owner(s)?, move || Ok(obstacle(&dir, &branch))).await? {
        Some(why) => anyhow::bail!("{why}"),
        None => Ok(()),
    }
}

/// { supported, framework, version, enabled, loaded, oxide, problem }.
pub async fn status(s: &Arc<Server>) -> anyhow::Result<Value> {
    if need_rust(s).is_err() {
        return Ok(json!({ "supported": false }));
    }
    let (dir, branch) = (s.dir(), s.spec().branch);
    let (has, version, enabled, oxide, problem) = on_disk(owner(s)?, move || Ok((installed(&dir), version(&dir), !dir.join(OFF).exists(), has_oxide(&dir), obstacle(&dir, &branch)))).await?;
    Ok(json!({
        "supported": true,
        "framework": has.then_some("carbon"),
        "version": version,
        "enabled": enabled,
        "loaded": if has { loaded(s).await } else { None },
        "oxide": oxide,
        "problem": problem,
    }))
}

/// The command that starts the instance with Carbon, when it's installed and on: Carbon's environment script sets
/// what the server needs to load it, then the instance's own command runs as it is.
pub fn launch_command(spec: &InstanceSpec) -> Option<Vec<String>> {
    let dir = Path::new(&spec.dir);
    if spec.game != crate::games::RUST || !installed(dir) || dir.join(OFF).exists() {
        return None;
    }
    let mut v: Vec<String> = ["bash", "-c", "source ./carbon/tools/environment.sh; exec \"$@\"", "carbon"].map(String::from).to_vec();
    v.extend(spec.command.iter().cloned());
    Some(v)
}

/* ---------------- Carbon's builds on GitHub ---------------- */

/// The releases that fit a branch of the game, best first. (Carbon is renaming its rustbeta_… ones.)
fn tags(branch: &str) -> anyhow::Result<Vec<String>> {
    match branch {
        "" | "public" => Ok(vec!["production_build".into()]),
        "release" | "staging" | "aux01" | "aux02" | "aux03" | "aux04" => Ok(vec![format!("{branch}_build"), format!("rustbeta_{branch}_build")]),
        b => anyhow::bail!("Carbon has no build for the game's {b} branch"),
    }
}

/// Not every release has an ordinary build: the game's test branches only get a debug one.
const KINDS: [&str; 2] = ["Release", "Debug"];

#[derive(Debug, PartialEq)]
struct Build {
    url: String,
    sha256: String,
    size: u64,
}

/// The Linux build in a release, as GitHub's API describes it.
fn pick(release: &Value) -> anyhow::Result<Build> {
    let assets = release["assets"].as_array().map(Vec::as_slice).unwrap_or_default();
    let asset = KINDS
        .iter()
        .find_map(|k| assets.iter().find(|a| a["name"].as_str() == Some(&format!("Carbon.Linux.{k}.tar.gz"))))
        .ok_or_else(|| anyhow::anyhow!("Carbon's release has no Linux build at the moment (it's replaced while a new one is published): try again in a few minutes"))?;
    let url = asset["browser_download_url"].as_str().unwrap_or_default().to_string();
    if !url.starts_with(&format!("https://github.com/{REPO}/releases/download/")) {
        anyhow::bail!("GitHub gave an unexpected address for Carbon ({url})");
    }
    let sha256 = asset["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).filter(|d| d.len() == 64).map(str::to_lowercase);
    let sha256 = sha256.ok_or_else(|| anyhow::anyhow!("GitHub lists no checksum for this build of Carbon, so it can't be checked: not installing it"))?;
    Ok(Build { url, sha256, size: asset["size"].as_u64().unwrap_or(0) })
}

/// Tries each release that fits the branch, passing over the ones that don't exist.
fn first_found<T>(branch: &str, mut get: impl FnMut(&str) -> anyhow::Result<T>) -> anyhow::Result<T> {
    for tag in tags(branch)? {
        match get(&tag) {
            Err(e) if e.to_string().ends_with("answered 404") => continue,
            r => return r,
        }
    }
    anyhow::bail!("Carbon has no build for the game's {} branch at the moment", if branch.is_empty() { "public" } else { branch })
}

fn find_build(branch: &str) -> anyhow::Result<Build> {
    first_found(branch, |tag| {
        let r = crate::net::get_json(&format!("https://api.github.com/repos/{REPO}/releases/tags/{tag}"));
        pick(&r.map_err(|e| if e.to_string().ends_with("answered 403") { anyhow::anyhow!("GitHub is limiting requests from this network: try again in an hour") } else { e })?)
    })
}

/// The newest version for a branch, from the small .info file beside each build.
fn newest(branch: &str) -> anyhow::Result<(String, String)> {
    first_found(branch, |tag| {
        let mut last = None;
        for kind in KINDS {
            match crate::net::get_text(&format!("https://github.com/{REPO}/releases/download/{tag}/Carbon.Linux.{kind}.info"), 64 * 1024) {
                Ok(t) => {
                    let v: Value = serde_json::from_str(t.trim_start_matches('\u{feff}')).map_err(|_| anyhow::anyhow!("Carbon's version file couldn't be read"))?;
                    let get = |k: &str| v[k].as_str().unwrap_or_default().to_string();
                    return Ok((get("Version"), get("Protocol")));
                }
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap())
    })
}

/// { installed, latest, protocol, update_available }.
pub async fn check(s: &Arc<Server>) -> anyhow::Result<Value> {
    need_rust(s)?;
    let (dir, branch) = (s.dir(), s.spec().branch);
    let (latest, protocol) = tokio::task::spawn_blocking(move || newest(&branch)).await??;
    let have = on_disk(owner(s)?, move || Ok(version(&dir))).await?;
    let newer = have.as_deref().is_some_and(|h| crate::update::parse_version(&latest) > crate::update::parse_version(h));
    Ok(json!({ "installed": have, "latest": latest, "protocol": protocol, "update_available": newer }))
}

/* ---------------- installing ---------------- */

/// Checks what's in the archive before any of it is written: only what Carbon is known to bring, no links, and no
/// path that leaves the folder. `long` is `tar -tv`'s listing (its first letter is the kind), `names` `tar -t`'s.
fn check_archive(long: &str, names: &str) -> anyhow::Result<()> {
    if let Some(l) = long.lines().find(|l| !l.starts_with('-') && !l.starts_with('d')) {
        anyhow::bail!("Carbon's archive has something that isn't a file or folder ({l}): not installing it");
    }
    for n in names.lines() {
        let top = n.split('/').next().unwrap_or("");
        if n.split('/').any(|c| c == "..") || !(top == "carbon" || BESIDE.contains(&n)) {
            anyhow::bail!("Carbon's archive has something this version of Apogee doesn't know ({n}): not installing it");
        }
    }
    if !names.lines().any(|n| n == ENVIRONMENT) {
        anyhow::bail!("that archive isn't a Carbon build for Linux");
    }
    Ok(())
}

async fn tar(archive: &Path, args: &[&str], dir: Option<(&Path, (u32, u32))>) -> anyhow::Result<String> {
    // the archive comes through its input: the server's user can't read the agent's folder
    let mut cmd = tokio::process::Command::new("tar");
    cmd.args(["-z", "-f", "-"]).args(args).stdin(std::fs::File::open(archive)?);
    if let Some((dir, (uid, gid))) = dir {
        cmd.current_dir(dir);
        if crate::pty::is_root() {
            cmd.uid(uid).gid(gid);
        }
    }
    let out = cmd.output().await?;
    if !out.status.success() {
        anyhow::bail!("unpacking Carbon failed: {}", String::from_utf8_lossy(&out.stderr).lines().next().unwrap_or("tar stopped"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Unpacks over the server's folder: Carbon itself is replaced, and only what's missing is added to the rest.
async fn unpack(archive: &Path, dir: &Path, ids: (u32, u32)) -> anyhow::Result<()> {
    let names = tar(archive, &["-t"], None).await?;
    check_archive(&tar(archive, &["-tv"], None).await?, &names)?;
    let to = Some((dir, ids));
    tar(archive, &["-x", "--no-same-owner", "--skip-old-files"], to).await?;
    let mut args = vec!["-x", "--no-same-owner", "--no-overwrite-dir"];
    args.extend(PROGRAM.iter().chain(&BESIDE).filter(|p| names.lines().any(|n| n.trim_end_matches('/') == **p)));
    tar(archive, &args, to).await?;
    Ok(())
}

/// Removes the downloaded archive, however the install ends.
struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Stops the server if it runs, backs up if asked, does `work` while it can't start, and starts it again.
async fn while_stopped<T>(s: &Arc<Server>, what: &str, label: &str, backup_first: bool, emit: &Emit, work: impl std::future::Future<Output = anyhow::Result<T>>) -> anyhow::Result<T> {
    let line = |l: String| emit(JobEvent { line: Some(l), ..Default::default() });
    if s.pid().is_some() {
        line("Stopping the server (it saves first)".into());
    }
    let was = crate::game::stop_for(s, what).await?;
    let r = async {
        if backup_first {
            crate::backups::create(s, "saves", "before-update", label, &**emit).await?;
        }
        let _hold = s.hold("having Carbon changed")?;
        work.await
    }
    .await;
    let back = if was {
        line("Starting the server again (this can take several minutes)".into());
        crate::game::start_back(s, what).await
    } else {
        Ok(())
    };
    // what went wrong first is what matters
    let v = r?;
    back?;
    Ok(v)
}

/// Installs the newest Carbon for the instance's branch, or updates or repairs what's there. The download comes
/// first, so a running server is only down for the unpacking.
pub async fn install(s: &Arc<Server>, state_dir: &Path, backup_first: bool, emit: Emit) -> anyhow::Result<Value> {
    can_install(s).await?;
    let line = |l: String| emit(JobEvent { line: Some(l), ..Default::default() });
    let (dir, ids, branch) = (s.dir(), owner(s)?, s.spec().branch);
    line("Asking GitHub for Carbon's newest build".into());
    let build = tokio::task::spawn_blocking(move || find_build(&branch)).await??;
    line(format!("Downloading Carbon ({} MB)", build.size / 1_000_000));
    let archive = Temp(state_dir.join(format!("carbon-{:08x}.tar.gz", rand::random::<u32>())));
    let (to, url, e2) = (archive.0.clone(), build.url.clone(), emit.clone());
    let got = tokio::task::spawn_blocking(move || -> anyhow::Result<String> {
        let last = std::cell::Cell::new(std::time::Instant::now());
        crate::net::download(&url, &to, MAX_ARCHIVE, &|done, total| {
            if last.get().elapsed().as_millis() > 300 {
                last.set(std::time::Instant::now());
                e2(JobEvent { progress: total.map(|t| done as f32 / t.max(1) as f32), ..Default::default() });
            }
        })?;
        let mut hash = Sha256::new();
        std::io::copy(&mut std::fs::File::open(&to)?, &mut hash)?;
        Ok(hex::encode(hash.finalize()))
    })
    .await??;
    if got != build.sha256 {
        anyhow::bail!("the download doesn't match GitHub's checksum (a new build may have just come out): try again");
    }
    let before = version(&dir);
    let after = while_stopped(s, "installing Carbon", "before installing Carbon", backup_first, &emit, async {
        line("Unpacking Carbon into the server's folder".into());
        unpack(&archive.0, &dir, ids).await?;
        version(&dir).ok_or_else(|| anyhow::anyhow!("Carbon was unpacked, but isn't complete: try again"))
    })
    .await?;
    line(format!("Carbon {after} is installed"));
    Ok(json!({ "from": before, "to": after, "loaded": loaded(s).await }))
}

/// Takes Carbon out, into the trash. `everything`: plugins, their data and settings too.
pub async fn remove(s: &Arc<Server>, files: Files, everything: bool, backup_first: bool, emit: Emit) -> anyhow::Result<Value> {
    need_rust(s)?;
    let dir = s.dir();
    let what: Vec<String> = (if everything { &["carbon"][..] } else { &PROGRAM[..] })
        .iter()
        .chain(&BESIDE)
        .map(|p| dir.join(p))
        .filter(|p| std::fs::symlink_metadata(p).is_ok())
        .map(|p| files.shown(&p))
        .collect();
    if what.is_empty() {
        anyhow::bail!("Carbon isn't installed in {}", s.name());
    }
    while_stopped(s, "removing Carbon", "before removing Carbon", backup_first, &emit, async { files.trash(&what) }).await
}

/// Whether the server loads Carbon, from its next start on.
pub async fn enable(s: &Arc<Server>, on: bool) -> anyhow::Result<()> {
    need_carbon(s)?;
    let mark = s.dir().join(OFF);
    on_disk(owner(s)?, move || match if on { std::fs::remove_file(&mark) } else { std::fs::write(&mark, "Apogee starts the server without Carbon while this file is here.\n") } {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    })
    .await
}

/* ---------------- Carbon's settings ---------------- */

/// The settings file; None before the first start with Carbon, which makes it.
pub fn read_settings(dir: &Path) -> anyhow::Result<Option<(Value, u64)>> {
    let p = dir.join(CONFIG);
    let md = match std::fs::metadata(&p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        md => md?,
    };
    if md.len() > crate::files::MAX_TEXT {
        anyhow::bail!("Carbon's settings file is too large");
    }
    let text = std::fs::read_to_string(&p)?;
    let v = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| anyhow::anyhow!("Carbon's settings (carbon/config.json) can't be read: {e}"))?;
    Ok(Some((v, crate::files::mtime_ms(&md))))
}

/// Changes one setting that's there already, keeping its kind: Carbon doesn't start with a value it can't read.
fn set_at(root: &mut Value, path: &str, new: &Value) -> anyhow::Result<()> {
    if path == "Rcon" && new != &Value::Bool(true) {
        anyhow::bail!("Carbon's RCON switch stays on: Apogee reads the players, the chat and the plugins over it");
    }
    let old = path.split('.').try_fold(root, |v, k| v.get_mut(k)).ok_or_else(|| anyhow::anyhow!("this version of Carbon has no setting {path}"))?;
    let text = |v: &Value| v.is_string() || v.is_null();
    if !(old.is_boolean() && new.is_boolean() || old.is_i64() && new.is_i64() || old.is_f64() && new.is_number() || text(old) && text(new)) {
        anyhow::bail!("{new} doesn't fit the setting {path}");
    }
    *old = new.clone();
    Ok(())
}

pub async fn settings(s: &Arc<Server>, files: &Files) -> anyhow::Result<Value> {
    need_carbon(s)?;
    let dir = s.dir();
    let path = files.shown(&dir.join(CONFIG));
    let r = on_disk(owner(s)?, move || read_settings(&dir)).await?;
    Ok(match r {
        Some((values, mtime_ms)) => json!({ "exists": true, "path": path, "values": values, "mtime_ms": mtime_ms }),
        None => json!({ "exists": false, "path": path }),
    })
}

/// Changes settings (or none), and has a running server read them. `applied`: it did (some only count from its next start).
pub async fn set_settings(s: &Arc<Server>, files: &Files, changes: serde_json::Map<String, Value>, expect_mtime_ms: Option<u64>) -> anyhow::Result<Value> {
    need_carbon(s)?;
    let dir = s.dir();
    on_disk(owner(s)?, move || {
        let Some((mut v, mtime)) = read_settings(&dir)? else { anyhow::bail!("Carbon makes its settings on its first start: start the server once") };
        if expect_mtime_ms.is_some_and(|m| m != mtime) {
            anyhow::bail!("changed on the device since you opened it");
        }
        // only read again: the owner's file stays as they wrote it
        if changes.is_empty() {
            return Ok(());
        }
        for (path, new) in &changes {
            set_at(&mut v, path, new)?;
        }
        write_whole(&dir.join(CONFIG), serde_json::to_string_pretty(&v)?.as_bytes())
    })
    .await?;
    let applied = s.pid().is_some() && tell(s, "c.loadconfig").await.is_ok();
    let mut r = settings(s, files).await?;
    r["applied"] = applied.into();
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sat-mods-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A .NET library as far as its version is concerned.
    fn dll(version: &str) -> Vec<u8> {
        let mut d = vec![7u8; 33];
        d.extend("ProductVersion\0\0".encode_utf16().chain(version.encode_utf16()).chain([0, 9]).flat_map(u16::to_le_bytes));
        d
    }

    fn put(dir: &Path, files: &[(&str, &[u8])]) {
        for (p, d) in files {
            std::fs::create_dir_all(dir.join(p).parent().unwrap()).unwrap();
            std::fs::write(dir.join(p), d).unwrap();
        }
    }

    #[test]
    fn reads_the_version() {
        assert_eq!(product_version(&dll("2.0.274-ReleaseUnix+ef3eda01")).as_deref(), Some("2.0.274"));
        assert_eq!(product_version(&dll("nonsense")), None);
        assert_eq!(product_version(b"no version here"), None);
    }

    #[test]
    fn says_what_is_in_the_way() {
        let d = temp("obstacle");
        assert!(obstacle(&d, "").unwrap().contains("RustDedicated"));
        put(&d, &[("RustDedicated", b"")]);
        assert_eq!(obstacle(&d, "public"), None);
        assert!(obstacle(&d, "aux09").unwrap().contains("aux09"));
        put(&d, &[("RustDedicated_Data/Managed/Oxide.Core.dll", b"")]);
        assert!(obstacle(&d, "").unwrap().contains("Oxide"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn picks_the_build_for_a_branch() {
        assert_eq!(tags("").unwrap(), ["production_build"]);
        assert_eq!(tags("staging").unwrap(), ["staging_build", "rustbeta_staging_build"]);
        assert!(tags("new-engine").is_err());
        let sha = "ab".repeat(32);
        let asset = |name: &str, digest: Option<String>| json!({ "name": name, "size": 5, "digest": digest, "browser_download_url": format!("https://github.com/{REPO}/releases/download/x/{name}") });
        let with = |a: Vec<Value>| pick(&json!({ "assets": a }));
        let d = Some(format!("sha256:{sha}"));
        // the ordinary build before the debug one, and never the Minimal or Windows ones
        let all = vec![asset("Carbon.Windows.Release.zip", d.clone()), asset("Carbon.Linux.Minimal.tar.gz", d.clone()), asset("Carbon.Linux.Debug.tar.gz", d.clone()), asset("Carbon.Linux.Release.tar.gz", d.clone())];
        let b = with(all.clone()).unwrap();
        assert!(b.url.ends_with("/Carbon.Linux.Release.tar.gz") && b.sha256 == sha && b.size == 5);
        assert!(with(all[..3].to_vec()).unwrap().url.ends_with("/Carbon.Linux.Debug.tar.gz"));
        assert!(with(all[..2].to_vec()).is_err());
        assert!(with(vec![asset("Carbon.Linux.Release.tar.gz", None)]).is_err(), "no checksum");
        let mut elsewhere = all[3].clone();
        elsewhere["browser_download_url"] = "https://example.com/Carbon.Linux.Release.tar.gz".into();
        assert!(with(vec![elsewhere]).is_err());
    }

    #[test]
    fn refuses_a_strange_archive() {
        let names = "carbon/\ncarbon/tools/environment.sh\nlibdoorstop.so\n";
        let long = "drwxr-xr-x a/b 0 carbon/\n-rw-r--r-- a/b 1 carbon/tools/environment.sh\n-rw-r--r-- a/b 1 libdoorstop.so\n";
        assert!(check_archive(long, names).is_ok());
        assert!(check_archive(&format!("{long}lrwxrwxrwx a/b 0 carbon/x -> /etc\n"), names).is_err());
        for bad in ["RustDedicated", "carbon/../start.sh", "/etc/passwd", "libdoorstop.so/x", "./carbon/x"] {
            assert!(check_archive(long, &format!("{names}{bad}\n")).is_err(), "{bad}");
        }
        assert!(check_archive("", "carbon/\n").is_err(), "not a Linux build");
    }

    #[tokio::test]
    async fn an_update_keeps_what_the_owner_made() {
        let d = temp("unpack");
        let (src, dir) = (d.join("src"), d.join("server"));
        put(&src, &[("carbon/managed/Carbon.dll", &dll("2.1.0")), ("carbon/managed/Carbon.Preloader.dll", b"p"), (ENVIRONMENT, b"new"), ("carbon/plugins/Sample.cs", b"theirs"), ("carbon/configs/New.json", b"{}"), ("libdoorstop.so", b"new"), ("carbon.sh", b"new")]);
        put(&dir, &[("RustDedicated", b"game"), ("carbon/managed/Carbon.dll", &dll("2.0.0")), ("carbon/managed/Carbon.Preloader.dll", b"p"), ("carbon/managed/lib/Mine.dll", b"mine"), (ENVIRONMENT, b"old"), ("carbon/plugins/Sample.cs", b"mine"), ("libdoorstop.so", b"old")]);
        assert_eq!(version(&dir).as_deref(), Some("2.0.0"));
        let archive = d.join("c.tar.gz");
        let ok = std::process::Command::new("tar").arg("-czf").arg(&archive).args(["-C", src.to_str().unwrap(), "carbon", "libdoorstop.so", "carbon.sh"]).status().unwrap();
        assert!(ok.success());
        let me = (nix::unistd::geteuid().as_raw(), nix::unistd::getegid().as_raw());
        unpack(&archive, &dir, me).await.unwrap();
        let read = |p: &str| std::fs::read(dir.join(p)).unwrap();
        assert_eq!(version(&dir).as_deref(), Some("2.1.0"));
        assert_eq!((read(ENVIRONMENT), read("libdoorstop.so"), read("carbon.sh")), (b"new".to_vec(), b"new".to_vec(), b"new".to_vec()));
        assert_eq!((read("carbon/plugins/Sample.cs"), read("carbon/managed/lib/Mine.dll")), (b"mine".to_vec(), b"mine".to_vec()));
        assert_eq!((read("carbon/configs/New.json"), read("RustDedicated")), (b"{}".to_vec(), b"game".to_vec()));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn starts_with_carbon_only_when_its_there_and_on() {
        let d = temp("launch");
        let mut spec = InstanceSpec { game: crate::games::RUST.into(), dir: d.to_string_lossy().into(), command: vec!["./start.sh".into(), "+a b".into()], ..Default::default() };
        assert_eq!(launch_command(&spec), None);
        put(&d, &[("carbon/managed/Carbon.Preloader.dll", b""), ("libdoorstop.so", b""), (ENVIRONMENT, b"export CARBON_TEST=yes\n"), ("start.sh", b"#!/bin/sh\necho \"$CARBON_TEST $1 $2\"\n")]);
        std::fs::set_permissions(d.join("start.sh"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        // the script's settings and every argument reach the instance's own command
        let c = launch_command(&spec).unwrap();
        let out = std::process::Command::new(&c[0]).args(&c[1..]).arg("last").current_dir(&d).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "yes +a b last");
        std::fs::write(d.join(OFF), "").unwrap();
        assert_eq!(launch_command(&spec), None);
        std::fs::remove_file(d.join(OFF)).unwrap();
        spec.game = crate::games::RUST_FERRITE.into();
        assert_eq!(launch_command(&spec), None);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn settings_keep_their_kind_and_order() {
        let mut v: Value = serde_json::from_str(r#"{"Zeta":true,"Rcon":true,"Watchers":{"ScriptWatchers":true,"Option":0},"Ip":null,"Rate":0.2,"List":[1]}"#).unwrap();
        set_at(&mut v, "Watchers.ScriptWatchers", &json!(false)).unwrap();
        set_at(&mut v, "Watchers.Option", &json!(1)).unwrap();
        set_at(&mut v, "Ip", &json!("10.0.0.1")).unwrap();
        set_at(&mut v, "Rate", &json!(1)).unwrap();
        set_at(&mut v, "Rcon", &json!(true)).unwrap();
        for (p, n) in [("Rcon", json!(false)), ("Watchers", json!(true)), ("Watchers.Option", json!("1")), ("Watchers.Option", json!(0.5)), ("Zeta", json!(null)), ("Nope", json!(1)), ("Watchers.Nope.X", json!(1)), ("List", json!([2]))] {
            assert!(set_at(&mut v, p, &n).is_err(), "{p}");
        }
        assert_eq!(serde_json::to_string(&v).unwrap(), r#"{"Zeta":true,"Rcon":true,"Watchers":{"ScriptWatchers":false,"Option":1},"Ip":"10.0.0.1","Rate":1,"List":[1]}"#);
    }
}
