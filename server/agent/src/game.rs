//! Looking after the game itself: updates (Rust on x86-64, through SteamCMD, on the instance's branch) and wipes
//! (the map, and optionally blueprints, with a new seed if wanted). Both stop a running server first and start it
//! again after; a server that doesn't come back raises an alert. Used by the manager's buttons and by schedules.

use crate::server::{Server, STOP_TIMEOUT_SECS};
use satellite_proto::{JobEvent, ServerState};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// How long a started server gets to say it's ready (a Rust server can take several minutes).
const READY_TIMEOUT_SECS: u64 = 15 * 60;

/// Stops it (saving) if it runs, and waits. Returns whether it was running.
pub async fn stop_for(s: &Arc<Server>, why: &str) -> anyhow::Result<bool> {
    if s.pid().is_none() && !s.preparing() {
        return Ok(false);
    }
    s.note(&format!("stopping for {why}"));
    s.stop()?;
    if !s.wait_stopped(Duration::from_secs(STOP_TIMEOUT_SECS + 20)).await {
        let _ = s.kill();
        s.wait_stopped(Duration::from_secs(10)).await;
    }
    Ok(true)
}

/// Starts it and waits until it's ready; if it isn't, raises a "not back" alert.
pub async fn start_back(s: &Arc<Server>, after: &str) -> anyhow::Result<()> {
    back(s, after, true).await
}

/// `check_first`: with the instance's "update on start" (not wanted right after an update).
async fn back(s: &Arc<Server>, after: &str, check_first: bool) -> anyhow::Result<()> {
    let r = async {
        if check_first {
            s.start()?;
            // a download takes as long as it takes: the time to get ready counts from the launch
            while s.preparing() {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        } else {
            s.launch()?;
        }
        let mut rx = s.status_tx.subscribe();
        let ok = tokio::time::timeout(Duration::from_secs(READY_TIMEOUT_SECS), async {
            loop {
                match rx.borrow_and_update().state {
                    ServerState::Running => return true,
                    ServerState::Crashed | ServerState::Stopped => return false,
                    _ => {}
                }
                if rx.changed().await.is_err() {
                    return false;
                }
            }
        })
        .await
        .unwrap_or(false);
        if ok {
            Ok(())
        } else {
            anyhow::bail!("it didn't become ready (state: {:?})", s.status().state)
        }
    }
    .await;
    if let Err(e) = &r {
        crate::alerts::raise("not_back", Some(&s.id), &format!("{} didn't come back after {after}: {e}", s.name()));
    }
    r
}

fn need_native_rust(s: &Server) -> anyhow::Result<()> {
    let g = s.spec().game;
    if g == crate::games::RUST_FERRITE {
        anyhow::bail!("Rust (Ferrite) updates come as a new package from your PC: updating from Steam is for the official server (x86-64)");
    }
    if g != crate::games::RUST {
        anyhow::bail!("updates from Steam are for Rust servers");
    }
    Ok(())
}

/// The installed build and branch, and every branch with its newest build.
pub async fn check(s: &Arc<Server>) -> anyhow::Result<serde_json::Value> {
    need_native_rust(s)?;
    let spec = s.spec();
    let user = if spec.run_as.is_empty() { nix::unistd::User::from_uid(nix::unistd::geteuid())?.map(|u| u.name).unwrap_or_default() } else { spec.run_as.clone() };
    let steam = crate::steam::prepare(&user, &|_| {}).await?;
    let branches = crate::steam::branches(&steam).await?;
    let (build, installed_branch) = crate::steam::installed(&s.dir()).unwrap_or_default();
    let want = if spec.branch.is_empty() { "public".to_string() } else { spec.branch.clone() };
    let latest = branches.iter().find(|b| b["name"] == want.as_str()).and_then(|b| b["build"].as_str()).map(String::from);
    let on = if installed_branch.is_empty() { "public".to_string() } else { installed_branch.clone() };
    Ok(serde_json::json!({
        "installed_build": build,
        "installed_branch": on,
        "branch": want,
        "latest_build": latest,
        "update_available": latest.as_deref().is_some_and(|l| l != build) || on != want,
        "branches": branches,
    }))
}

/// Downloads the newest build of the instance's branch into its folder. The server must be stopped and held.
async fn fetch(s: &Arc<Server>, emit: &(dyn Fn(JobEvent) + Send + Sync)) -> anyhow::Result<serde_json::Value> {
    let line = |l: String| emit(JobEvent { line: Some(l), ..Default::default() });
    let spec = s.spec();
    let user = if spec.run_as.is_empty() { nix::unistd::User::from_uid(nix::unistd::geteuid())?.map(|u| u.name).unwrap_or_default() } else { spec.run_as.clone() };
    let steam = crate::steam::prepare(&user, &emit).await?;
    let before = crate::steam::installed(&s.dir()).map(|x| x.0);
    line(format!("Updating {} from Steam ({} branch)", s.name(), if spec.branch.is_empty() { "public" } else { &spec.branch }));
    crate::steam::app_update(&steam, &s.dir(), &spec.branch, &emit).await?;
    let after = crate::steam::installed(&s.dir()).map(|x| x.0);
    line(if before == after { "Already up to date".into() } else { format!("Updated: build {} → {}", before.as_deref().unwrap_or("?"), after.as_deref().unwrap_or("?")) });
    Ok(serde_json::json!({ "from": before, "to": after }))
}

/// "Update on start": asks Steam and installs what's new, telling the console. Problems don't keep the server from
/// starting: it starts with the build it has.
pub async fn update_before_start(s: &Arc<Server>) {
    s.note("checking Steam for an update before starting");
    let c = match tokio::time::timeout(Duration::from_secs(180), check(s)).await {
        Ok(Ok(c)) => c,
        Ok(Err(e)) => return s.note(&format!("couldn't check for updates ({e}): starting the installed build")),
        Err(_) => return s.note("Steam took too long to answer: starting the installed build"),
    };
    if c["update_available"].as_bool() != Some(true) {
        return s.note(&format!("up to date (build {})", c["installed_build"].as_str().unwrap_or("?")));
    }
    // the download's progress, a line every 10 %
    let told = std::sync::atomic::AtomicU32::new(0);
    let emit = |e: JobEvent| {
        if let Some(p) = e.progress {
            let tenth = (p * 10.0) as u32;
            if told.swap(tenth, std::sync::atomic::Ordering::Relaxed) != tenth {
                s.note(&format!("update: {}%", tenth * 10));
            }
        }
    };
    s.note(&format!("installing build {} of the {} branch", c["latest_build"].as_str().unwrap_or("?"), c["branch"].as_str().unwrap_or("?")));
    match fetch(s, &emit).await {
        Ok(r) => s.note(&format!("updated: build {} → {}", r["from"].as_str().unwrap_or("?"), r["to"].as_str().unwrap_or("?"))),
        Err(e) => {
            s.note(&format!("the update failed ({e}): starting anyway"));
            crate::alerts::raise("task_failed", Some(&s.id), &format!("Updating {} before its start failed: {e}. It was started anyway.", s.name()));
        }
    }
}

/// Updates the game on the instance's branch. `backup_first`: a "before-update" backup of its saves.
pub async fn update(s: &Arc<Server>, backup_first: bool, emit: &(dyn Fn(JobEvent) + Send + Sync)) -> anyhow::Result<serde_json::Value> {
    need_native_rust(s)?;
    let line = |l: String| emit(JobEvent { line: Some(l), ..Default::default() });
    let was = stop_for(s, "an update").await?;
    let r = async {
        if backup_first {
            crate::backups::create(s, "saves", "before-update", "", emit).await?;
        }
        let _hold = s.hold("being updated")?;
        fetch(s, emit).await
    }
    .await;
    if was {
        line("Starting it again".into());
        back(s, "the update", false).await?;
    }
    r
}

/// The folder with the world's saves: server/<identity> (the game's identity: SERVER_IDENTITY or IDENTITY in
/// server.env, else the only folder in server/).
pub fn save_dir(dir: &Path) -> anyhow::Result<PathBuf> {
    let env = std::fs::read_to_string(dir.join("server.env")).unwrap_or_default();
    let from_env = ["SERVER_IDENTITY", "IDENTITY"].iter().find_map(|k| env_get(&env, k)).filter(|v| !v.is_empty() && !v.contains('/') && v != "." && v != "..");
    let server = dir.join("server");
    if let Some(id) = from_env {
        return Ok(server.join(id));
    }
    let subdirs: Vec<PathBuf> = std::fs::read_dir(&server).into_iter().flatten().flatten().filter(|e| e.path().is_dir()).map(|e| e.path()).collect();
    match subdirs.as_slice() {
        [one] => Ok(one.clone()),
        [] => anyhow::bail!("there's no world yet in {} (start the server once)", server.display()),
        _ => anyhow::bail!("{} holds several worlds and server.env doesn't say which one is used", server.display()),
    }
}

fn env_get(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let l = l.trim();
        let v = l.strip_prefix(key)?.strip_prefix('=')?;
        Some(v.trim().trim_matches('"').trim_matches('\'').to_string())
    })
}

/// Sets the first of `keys` that server.env has (or adds the first), keeping everything else.
fn env_set(path: &Path, keys: &[&str], value: &str) -> anyhow::Result<()> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let key = keys.iter().find(|k| text.lines().any(|l| l.trim().starts_with(&format!("{k}=")))).unwrap_or(&keys[0]);
    let mut done = false;
    let mut out: Vec<String> = text
        .lines()
        .map(|l| {
            if !done && l.trim().starts_with(&format!("{key}=")) {
                done = true;
                format!("{key}={value}")
            } else {
                l.to_string()
            }
        })
        .collect();
    if !done {
        out.push(format!("{key}={value}"));
    }
    crate::mods::write_whole(path, (out.join("\n") + "\n").as_bytes())
}

/// The files a wipe removes from the world's folder. `keep_maps`: the .map files stay (Ferrite: they're made on
/// a PC, the server can't make them).
fn wiped(name: &str, blueprints: bool, keep_maps: bool) -> bool {
    let n = name.to_ascii_lowercase();
    let map = (!keep_maps && n.ends_with(".map")) || n.contains(".sav") || n.starts_with("sv.files.") || n.starts_with("player.states.") || n.starts_with("player.deaths.");
    map || (blueprints && n.starts_with("player.blueprints."))
}

/// Whether the server makes its own maps (the official one); Ferrite needs them made on a PC.
fn generates(s: &Server) -> bool {
    s.spec().game == crate::games::RUST
}
/// server.env's names for the seed and the size, the usual one first.
fn seed_keys(s: &Server) -> &'static [&'static str] {
    if generates(s) { &["SERVER_SEED", "SEED"] } else { &["SEED", "SERVER_SEED"] }
}
fn size_keys(s: &Server) -> &'static [&'static str] {
    if generates(s) { &["SERVER_WORLDSIZE", "WORLDSIZE"] } else { &["WORLDSIZE", "SERVER_WORLDSIZE"] }
}
fn env_first(text: &str, keys: &[&str]) -> Option<u32> {
    keys.iter().find_map(|k| env_get(text, k)).and_then(|v| v.parse().ok())
}

/// The maps in a world's folder: (size, seed, file) from names like proceduralmap.3500.1337.268.map.
fn maps_in(world: &Path) -> Vec<(u32, u32, String)> {
    let mut v: Vec<(u32, u32, String)> = std::fs::read_dir(world)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            let mut p = n.strip_prefix("proceduralmap.")?.strip_suffix(".map")?.split('.');
            Some((p.next()?.parse().ok()?, p.next()?.parse().ok()?, n.clone()))
        })
        .collect();
    v.sort();
    v.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
    v
}

/// { current: {size, seed}, maps: [{size, seed, file}], generates }.
pub fn maps(s: &Arc<Server>) -> anyhow::Result<serde_json::Value> {
    let env = std::fs::read_to_string(s.dir().join("server.env")).unwrap_or_default();
    let list = save_dir(&s.dir()).map(|w| maps_in(&w)).unwrap_or_default();
    Ok(serde_json::json!({
        "current": { "size": env_first(&env, size_keys(s)), "seed": env_first(&env, seed_keys(s)) },
        "maps": list.iter().map(|(size, seed, file)| serde_json::json!({ "size": size, "seed": seed, "file": file })).collect::<Vec<_>>(),
        "generates": generates(s),
    }))
}

/// The seed and size a wipe would switch to (None: as now), checked.
fn new_map(s: &Server, seed: &str, size: Option<u32>) -> anyhow::Result<(Option<u32>, Option<u32>)> {
    let seed: Option<u32> = match seed.trim() {
        "" | "keep" => None,
        "random" if generates(s) => Some(rand::random::<u32>() % 2_147_483_647 + 1),
        "random" => anyhow::bail!("Rust (Ferrite) can't make maps: choose one that's been made for it (build.sh --map on the PC)"),
        n => Some(n.parse().ok().filter(|v| (1..=2_147_483_647).contains(v)).ok_or_else(|| anyhow::anyhow!("the seed must be a number from 1 to 2147483647, \"random\" or \"keep\""))?),
    };
    if let Some(z) = size {
        if !(1000..=6000).contains(&z) {
            anyhow::bail!("a map is 1000 to 6000 in size");
        }
    }
    if !generates(s) && (seed.is_some() || size.is_some()) {
        let env = std::fs::read_to_string(s.dir().join("server.env")).unwrap_or_default();
        let want = (size.or_else(|| env_first(&env, size_keys(s))), seed.or_else(|| env_first(&env, seed_keys(s))));
        let have = save_dir(&s.dir()).map(|w| maps_in(&w)).unwrap_or_default();
        if !have.iter().any(|(z, d, _)| Some(*z) == want.0 && Some(*d) == want.1) {
            anyhow::bail!("there's no map of size {} with seed {} for this server: make it on the PC (build.sh --map {}:{}) and copy it into the world's folder", want.0.map_or("?".into(), |v| v.to_string()), want.1.map_or("?".into(), |v| v.to_string()), want.0.map_or("SIZE".into(), |v| v.to_string()), want.1.map_or("SEED".into(), |v| v.to_string()));
        }
    }
    Ok((seed, size))
}

/// Checks a wipe's map before it's started or scheduled.
pub fn check_map(s: &Server, seed: &str, size: Option<u32>) -> anyhow::Result<()> {
    if !crate::games::is_rust(&s.spec().game) {
        anyhow::bail!("wipes are for Rust servers");
    }
    new_map(s, if seed.trim() == "random" && generates(s) { "keep" } else { seed }, size).map(|_| ())
}

/// A wipe: the map (and its entities and player positions), with `blueprints` the blueprints too. Player
/// identities, Rust+ pairings and the server's cfg/ stay. `seed`: "keep" (or empty), "random" or a number;
/// `size`: a new map size (none: keep it).
pub async fn wipe(s: &Arc<Server>, blueprints: bool, seed: &str, size: Option<u32>, backup_first: bool, emit: &(dyn Fn(JobEvent) + Send + Sync)) -> anyhow::Result<serde_json::Value> {
    if !crate::games::is_rust(&s.spec().game) {
        anyhow::bail!("wipes are for Rust servers");
    }
    let line = |l: String| emit(JobEvent { line: Some(l), ..Default::default() });
    let (new_seed, new_size) = new_map(s, seed, size)?;
    let keep_maps = !generates(s);
    let world = save_dir(&s.dir())?;
    let was = stop_for(s, "a wipe").await?;
    let r = async {
        if backup_first {
            crate::backups::create(s, "saves", "before-wipe", "", emit).await?;
        }
        let _hold = s.hold("being wiped")?;
        // as the server's user: a plugin could have made any of this a link to somewhere else
        let ids = crate::mods::owner(s)?;
        let removed = crate::own::as_user(ids, || -> std::io::Result<Vec<String>> {
            let mut removed = vec![];
            for e in std::fs::read_dir(&world)?.flatten() {
                let n = e.file_name().to_string_lossy().to_string();
                if e.path().is_file() && wiped(&n, blueprints, keep_maps) {
                    std::fs::remove_file(e.path())?;
                    removed.push(n);
                }
            }
            Ok(removed)
        })?;
        line(format!("Wiped {}{}: {} files removed", if blueprints { "the map and blueprints" } else { "the map" }, format_args!(" of {}", s.name()), removed.len()));
        if let Some(seed) = new_seed {
            crate::own::as_user(ids, || env_set(&s.dir().join("server.env"), seed_keys(s), &seed.to_string()))?;
            line(format!("New seed: {seed}"));
        }
        if let Some(z) = new_size {
            crate::own::as_user(ids, || env_set(&s.dir().join("server.env"), size_keys(s), &z.to_string()))?;
            line(format!("Map size: {z}"));
        }
        Ok::<_, anyhow::Error>(serde_json::json!({ "removed": removed, "seed": new_seed, "size": new_size }))
    }
    .await;
    if was {
        line("Starting it again (a new map is generated first: this takes a while)".into());
        start_back(s, "the wipe").await?;
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_in_a_world() {
        let d = std::env::temp_dir().join(format!("sat-maps-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        for f in ["proceduralmap.2500.1337.268.map", "proceduralmap.3500.42.268.map", "proceduralmap.3500.42.268.sav", "other.map"] {
            std::fs::write(d.join(f), "").unwrap();
        }
        let m = maps_in(&d);
        assert_eq!(m.iter().map(|x| (x.0, x.1)).collect::<Vec<_>>(), vec![(2500, 1337), (3500, 42)]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn what_a_wipe_removes() {
        for f in ["proceduralmap.3500.123.268.map", "proceduralmap.3500.123.268.sav", "proceduralmap.3500.123.268.sav.1", "sv.files.268.db", "player.states.268.db", "player.deaths.268.db-wal"] {
            assert!(wiped(f, false, false), "{f}");
        }
        assert!(!wiped("player.blueprints.5.db", false, false) && wiped("player.blueprints.5.db", true, false));
        // Ferrite: the map (made on a PC) stays, the saves go
        assert!(!wiped("proceduralmap.2500.1337.268.map", false, true) && wiped("proceduralmap.2500.1337.268.sav", false, true));
        for f in ["player.identities.5.db", "player.tokens.db", "serverauto.cfg"] {
            assert!(!wiped(f, true, false), "{f}");
        }
    }

    #[test]
    fn server_env() {
        let d = std::env::temp_dir().join(format!("sat-env-{}", std::process::id()));
        std::fs::create_dir_all(d.join("server/my-map")).unwrap();
        std::fs::write(d.join("server.env"), "# settings\nSERVER_SEED=1\nSERVER_IDENTITY=\"my-map\"\n").unwrap();
        assert_eq!(save_dir(&d).unwrap(), d.join("server/my-map"));
        env_set(&d.join("server.env"), &["SERVER_SEED", "SEED"], "42").unwrap();
        let t = std::fs::read_to_string(d.join("server.env")).unwrap();
        assert!(t.contains("SERVER_SEED=42") && t.contains("# settings") && !t.contains("SEED=1\n"));
        env_set(&d.join("server.env"), &["WORLDSIZE"], "3000").unwrap();
        assert!(std::fs::read_to_string(d.join("server.env")).unwrap().ends_with("WORLDSIZE=3000\n"));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
