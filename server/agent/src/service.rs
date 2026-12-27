//! The `satellite-agent …` commands that deal with the agent as a whole: look for an update and install it, start over,
//! remove it, and start, stop or follow its service.
//!
//! Starting over and removing only delete what the agent itself made, by name: its state folder can also hold backups
//! of servers and what was deleted in Files, and someone may have chosen a folder with other things in it.

use crate::config::Config;
use crate::state::State;
use crate::{setup, update};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SERVICE: &str = "satellite-agent";
/// Where install.sh puts the program.
const BIN: &str = "/usr/local/bin/satellite-agent";
const RUN: &str = "/run/satellite";

/// What the agent keeps in its state folder (see state.rs, history.rs, alerts.rs, schedule.rs, instances.rs, update.rs).
const STATE: [&str; 17] = [
    "identity.crt", "identity.key", "managers.json", "users.json", "pairing.json", "rcon.secret", "server.json", "instances.json", "alerts.json", "alerts.jsonl", "alerts.next", "history.json", "schedules.json",
    "audit.log", "history", "logs", "update",
];
/// In there too, but the owner's: these only go when they're empty.
const OWNERS: [&str; 2] = ["backups", "trash"];
/// What root allowed (in update::system_dir), and what it wrote down about updates.
const ALLOWED: [&str; 2] = ["full-allowed", "addresses.json"];
const UPDATES: [&str; 3] = ["installed", "failed", "rolled-back"];

/// Runs `cmd` if it's one of these; None: it's another one.
pub fn command(cmd: &str, args: &[String], config_path: &Path) -> Option<anyhow::Result<()>> {
    Some(match cmd {
        "check-update" => options(args, []).and_then(|_| check_update(false).map(|_| ())),
        "update" => install_update(args, config_path),
        "reset-all" => reset_all(args, config_path),
        "uninstall" => uninstall(args, config_path),
        "start" | "stop" | "restart" => options(args, []).and_then(|_| control(cmd)),
        "logs" => logs(args),
        _ => return None,
    })
}

/* ---------------- helpers ---------------- */

/// Which of the options a command knows were given; any other is refused, not passed over.
fn options<const N: usize>(args: &[String], known: [&str; N]) -> anyhow::Result<[bool; N]> {
    let mut on = [false; N];
    for a in args {
        match known.iter().position(|k| k == a) {
            Some(i) => on[i] = true,
            None if N == 0 => anyhow::bail!("unknown option '{a}': this command has none"),
            None => anyhow::bail!("unknown option '{a}' (there's {})", known.join(" and ")),
        }
    }
    Ok(on)
}

fn need_root() -> anyhow::Result<()> {
    if !crate::pty::is_root() {
        anyhow::bail!("run it with sudo");
    }
    Ok(())
}

/// Asks before going on (`yes`: answered already, with -y).
fn agreed(yes: bool, question: &str) -> anyhow::Result<bool> {
    use std::io::{IsTerminal, Write};
    if yes {
        return Ok(true);
    }
    if !std::io::stdin().is_terminal() {
        anyhow::bail!("there's no one to ask here: add -y to go ahead");
    }
    print!("{question} [y/N]: ");
    std::io::stdout().flush()?;
    let mut a = String::new();
    std::io::stdin().read_line(&mut a)?;
    let ok = ["y", "yes"].contains(&a.trim().to_lowercase().as_str());
    if !ok {
        println!("Nothing was changed.");
    }
    Ok(ok)
}

/// systemctl without its messages (a service that isn't there, say, is fine).
fn quiet(args: &[&str]) -> bool {
    Command::new("systemctl").args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

/// Whether the agent's service runs (or is still stopping).
pub fn state_text() -> String {
    let o = Command::new("systemctl").args(["is-active", SERVICE]).stderr(Stdio::null()).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    match o.as_deref() {
        Ok("active") => "running".into(),
        Ok("inactive") | Ok("failed") => "not running (start it:  sudo satellite-agent start)".into(),
        Ok(s) if !s.is_empty() => s.into(),
        _ => "not known".into(),
    }
}

fn main_pid() -> u32 {
    let o = Command::new("systemctl").args(["show", "-p", "MainPID", "--value", SERVICE]).output().ok();
    o.and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok()).unwrap_or(0)
}

/// Stops the agent, which saves and stops its servers first. Nothing may be deleted under a running one.
fn stop_agent(disable: bool) -> anyhow::Result<()> {
    println!("Stopping the agent and its servers first (they save; this can take a minute or two).");
    quiet(if disable { &["disable", "--now", SERVICE] } else { &["stop", SERVICE] });
    if main_pid() != 0 {
        anyhow::bail!("the agent didn't stop, so nothing was deleted: see  sudo satellite-agent logs");
    }
    Ok(())
}

/// Where the agent listens and keeps its things. With settings that can't be read, the usual ones: starting over and
/// removing are the way out of that.
fn settings(config_path: &Path) -> (String, PathBuf) {
    match Config::load(config_path) {
        Ok(c) => (c.listen, c.state_dir),
        Err(e) => {
            if config_path.exists() {
                eprintln!("{e}\nGoing on with the usual port and folder.");
            }
            (crate::config::default_listen(), crate::config::default_state())
        }
    }
}

/// Whether `name` is one of `names`, or was on its way to being one (see write_private).
fn is_one_of(name: &str, names: &[&str]) -> bool {
    let part = || name.strip_prefix('.')?.strip_suffix(".tmp")?.rsplit_once('.').map(|x| x.0);
    names.contains(&name) || part().is_some_and(|n| names.contains(&n))
}

/// Deletes `names` from a folder of the agent's, with the rights of whoever's folder it is (in server-only mode that's
/// the server's user, who could have put links there). Answers what's still in it.
fn clear(dir: &Path, names: &[&str]) -> anyhow::Result<Vec<String>> {
    let Ok(dir) = dir.canonicalize() else { return Ok(vec![]) };
    crate::own::as_owner(&dir, || {
        let mut left = vec![];
        for e in std::fs::read_dir(&dir).map_err(|e| anyhow::anyhow!("{}: {e}", dir.display()))? {
            let e = e?;
            let name = e.file_name().to_string_lossy().into_owned();
            let gone = if is_one_of(&name, names) {
                if e.file_type()?.is_dir() { std::fs::remove_dir_all(e.path()) } else { std::fs::remove_file(e.path()) }.is_ok()
            } else {
                OWNERS.contains(&name.as_str()) && std::fs::remove_dir(e.path()).is_ok()
            };
            if !gone {
                left.push(name);
            }
        }
        left.sort();
        Ok(left)
    })
}

/// The device's name and a pairing code, as `code`, `pair` and `reset-all` show them.
pub fn show_code(state_dir: &Path, code: Option<(&str, &str)>) -> anyhow::Result<()> {
    let id = satellite_proto::identity::Identity::load_or_create(state_dir, "satellite-device")?;
    println!("Device: {}   (ID {})", satellite_proto::words::device_words(&id.fingerprint), satellite_proto::short_fp(&id.fingerprint));
    match code {
        Some((code, valid)) => println!("Pairing code: {code}   (valid for {valid})"),
        None => println!("Pairing isn't open. Run:  sudo satellite-agent new-code"),
    }
    Ok(())
}

/* ---------------- updates ---------------- */

/// `satellite-agent check-update`: what's the newest release. Answers its tag if it can be installed here; with
/// `install`, a newer one that can't be is an error.
fn check_update(install: bool) -> anyhow::Result<Option<String>> {
    let v = update::check("")?;
    let (have, latest) = (v["current"].as_str().unwrap_or("?"), v["latest"].as_str().unwrap_or("?"));
    if v["newer"].as_bool() != Some(true) {
        println!("Up to date: this device has Satellite {have}, and the newest release is {latest}.");
        return Ok(None);
    }
    println!("Satellite {latest} is available; this device has {have}.");
    if let Some(u) = v["url"].as_str().filter(|u| !u.is_empty()) {
        println!("What's new:  {u}");
    }
    let why_not = if v["has_build"].as_bool() != Some(true) { Some(format!("it has no build for this device ({}) yet", std::env::consts::ARCH)) } else { v["ready"].as_str().map(String::from) };
    if let Some(why) = why_not {
        if install {
            anyhow::bail!("it can't be installed: {why}");
        }
        println!("It can't be installed: {why}.");
        return Ok(None);
    }
    if !install {
        println!("Install it:  sudo satellite-agent update");
    }
    Ok(v["tag"].as_str().map(String::from))
}

/// `sudo satellite-agent update`: downloads the newest release, checks its signature and leaves it for the update
/// service, like the agent does when a manager asks; then waits for the new agent.
fn install_update(args: &[String], config_path: &Path) -> anyhow::Result<()> {
    let [yes] = options(args, ["-y"])?;
    need_root()?;
    let state_dir = Config::load(config_path)?.state_dir.canonicalize()?;
    let Some(tag) = check_update(true)? else { return Ok(()) };
    println!("The agent restarts: running servers save and stop, and the ones that start with the device come back.");
    if !agreed(yes, "Install it now?")? {
        return Ok(());
    }
    let (began, before) = (crate::state::now(), main_pid());
    // from here on it only touches the state folder: as its owner
    crate::own::become_owner(&state_dir)?;
    State::open(&state_dir)?.audit("local", &format!("agent update from GitHub {tag}"));
    let shown = std::cell::Cell::new(101);
    let tty = std::io::IsTerminal::is_terminal(&std::io::stdout());
    let r = update::download(&state_dir, "", &tag, &|done, total| {
        let pct = done * 100 / total.unwrap_or(0).max(1);
        if tty && total.is_some() && shown.replace(pct) != pct {
            use std::io::Write;
            print!("\rDownloading: {pct}%");
            let _ = std::io::stdout().flush();
        }
    });
    if tty && shown.get() <= 100 {
        println!();
    }
    let version = r?;
    println!("Signature checked. Installing {version}; servers that run save first (this can take a minute or two).");
    wait_for_update(&state_dir, &version, began, before)
}

fn wait_for_update(state_dir: &Path, version: &str, began: u64, before: u32) -> anyhow::Result<()> {
    let start = Instant::now();
    let mut installed = false;
    loop {
        let v = update::last_update(state_dir).unwrap_or_default();
        if v["failed"]["at"].as_u64().is_some_and(|t| t >= began) {
            anyhow::bail!("it wasn't installed: {}", v["failed"]["error"].as_str().unwrap_or("no reason given"));
        }
        if v["to"].as_str() == Some(version) && v["at"].as_u64().is_some_and(|t| t >= began) {
            installed = true;
            if v["rolled_back"].as_bool() == Some(true) {
                anyhow::bail!("Satellite {version} didn't start here, so the device went back to {}", v["from"].as_str().unwrap_or("the one before"));
            }
            let pid = main_pid();
            if pid != 0 && pid != before {
                // (one that ends at once is started again, as another process)
                std::thread::sleep(Duration::from_secs(4));
                if main_pid() == pid {
                    println!("Updated: Satellite {version} runs.");
                    return Ok(());
                }
            }
        }
        if !installed && start.elapsed() > Duration::from_secs(60) {
            anyhow::bail!("the update service hasn't installed it: see  journalctl -u satellite-agent-update");
        }
        if start.elapsed() > Duration::from_secs(400) {
            anyhow::bail!("Satellite {version} is installed, but doesn't run yet: see  sudo satellite-agent logs");
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/* ---------------- starting over, and removing ---------------- */

/// `sudo satellite-agent reset-all`: everything the agent was told or remembers goes, and it waits for a manager like
/// one that was just installed. Its key is new too, and the name made from it.
fn reset_all(args: &[String], config_path: &Path) -> anyhow::Result<()> {
    let [yes] = options(args, ["-y"])?;
    need_root()?;
    let unit = Path::new(setup::UNIT_PATH).exists();
    if !unit && !config_path.exists() {
        anyhow::bail!("the agent isn't installed here");
    }
    let (listen, state_dir) = settings(config_path);
    println!("This deletes all of the agent's settings on this device: the setup, paired managers, the account, the list of");
    println!("servers, schedules, alerts, history and logs. The device gets a new name and has to be added again.");
    println!("The servers' files and backups stay.");
    if !agreed(yes, "Delete the settings and start over?")? {
        return Ok(());
    }
    if unit {
        stop_agent(false)?;
    }
    forget_all(&state_dir)?;
    let state = State::open(&state_dir)?;
    setup::open_again(config_path, &listen, &state_dir)?;
    state.audit("local", "reset everything");
    let code = state.new_pairing(24 * 60)?.code;
    println!("Everything is reset. In your manager, remove the old device and add this one:");
    show_code(&state_dir, Some((&code, "24 hours, for one manager")))?;
    if unit && !quiet(&["start", SERVICE]) {
        anyhow::bail!("but the agent didn't start: see  sudo satellite-agent logs");
    }
    Ok(())
}

/// Empties the state folder but for the owner's things, and makes it root's again.
fn forget_all(state_dir: &Path) -> anyhow::Result<()> {
    if state_dir.exists() {
        clear(state_dir, &STATE)?;
        // whoever had the folder until now could have put something back meanwhile: once more when it's root's
        setup::take_back(state_dir)?;
        let left = clear(state_dir, &STATE)?;
        if let Some(n) = left.iter().find(|n| is_one_of(n, &STATE)) {
            anyhow::bail!("couldn't delete {}", state_dir.join(n).display());
        }
        say_left(state_dir, &left);
    }
    clear(&update::system_dir(state_dir), &ALLOWED)?;
    Ok(())
}

fn say_left(dir: &Path, left: &[String]) {
    if !left.is_empty() {
        println!("Kept in {}: {}", dir.display(), left.join(", "));
    }
}

/// `sudo satellite-agent uninstall`: what `install.sh --uninstall` does, without needing the script.
fn uninstall(args: &[String], config_path: &Path) -> anyhow::Result<()> {
    let [purge, yes] = options(args, ["--purge", "-y"])?;
    need_root()?;
    let (_, state_dir) = settings(config_path);
    println!("This removes the Satellite agent. Servers that run are saved and stopped first; their files and backups stay.");
    if purge {
        println!("Its settings, pairings, account, schedules and history are deleted too.");
    } else {
        println!("Its settings and pairings stay, for when it's installed again (--purge deletes them too).");
    }
    if !agreed(yes, "Remove it?")? {
        return Ok(());
    }
    stop_agent(true)?;
    quiet(&["disable", "--now", "satellite-agent-update.path", "satellite-sandbox.socket"]);
    for f in [setup::UNIT_PATH, update::UNIT_UPDATE, update::UNIT_UPDATE_PATH, update::UNIT_ROLLBACK, update::UNIT_SANDBOX_SOCKET, update::UNIT_SANDBOX] {
        remove(Path::new(f))?;
    }
    quiet(&["daemon-reload"]);
    clear_run();
    let bin = Path::new(BIN);
    for f in [bin.to_path_buf(), bin.with_file_name("satellite-agent.old"), bin.with_file_name(".satellite-agent.new")] {
        remove(&f)?;
    }
    if purge {
        remove(config_path)?;
        let _ = std::fs::remove_dir("/etc/satellite");
        for (dir, names) in [(state_dir.clone(), &STATE[..]), (update::system_dir(&state_dir), &[ALLOWED[0], ALLOWED[1], UPDATES[0], UPDATES[1], UPDATES[2]][..])] {
            say_left(&dir, &clear(&dir, names)?);
            // (only if there's nothing left in it)
            let _ = std::fs::remove_dir(&dir);
        }
    }
    println!("Removed. The servers' files are untouched.");
    Ok(())
}

fn remove(f: &Path) -> anyhow::Result<()> {
    match std::fs::remove_file(f) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => anyhow::bail!("couldn't delete {}: {e}", f.display()),
        _ => Ok(()),
    }
}

/// What sandboxes used while they ran. Only files and empty folders: a sandbox that's still there shows its server's
/// folder in here, and deleting on into it would delete the server.
fn clear_run() {
    let run = Path::new(RUN);
    let rooms = run.join("sandbox");
    let empty = || std::fs::read_dir(&rooms).map_or(true, |mut d| d.next().is_none());
    // the last ones clear up after themselves, right after the agent
    let began = Instant::now();
    while !empty() && began.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(200));
    }
    if !empty() {
        println!("A sandboxed server hasn't ended yet; what it uses goes when the device restarts.");
        return;
    }
    for f in std::fs::read_dir(run.join("locks")).into_iter().flatten().flatten().map(|e| e.path()).chain([run.join("sandbox.sock"), run.join("lock")]) {
        let _ = std::fs::remove_file(f);
    }
    for d in [rooms, run.join("locks"), run.to_path_buf()] {
        let _ = std::fs::remove_dir(d);
    }
    if setup::have("nft") {
        let _ = Command::new("nft").args(["delete", "table", "inet", crate::helper::TABLE]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
}

/* ---------------- the service ---------------- */

/// `sudo satellite-agent start | stop | restart`.
fn control(what: &str) -> anyhow::Result<()> {
    need_root()?;
    if !Path::new(setup::UNIT_PATH).exists() {
        anyhow::bail!("the agent isn't installed as a service here");
    }
    if what != "start" {
        println!("Servers that run save and stop first (this can take a minute or two).");
    }
    if !Command::new("systemctl").args([what, SERVICE]).status().is_ok_and(|s| s.success()) {
        anyhow::bail!("that didn't work: see  sudo satellite-agent logs");
    }
    println!("{}", if what == "stop" { "Stopped, until the device restarts or:  sudo satellite-agent start" } else { "The agent runs." });
    Ok(())
}

/// `sudo satellite-agent logs [-f]`: the agent's own log (the servers' consoles are in the manager).
fn logs(args: &[String]) -> anyhow::Result<()> {
    let [follow] = options(args, ["-f"])?;
    let mut c = Command::new("journalctl");
    c.args(["-u", SERVICE, "-n", "200", "--no-pager"]);
    if follow {
        c.arg("-f");
    }
    Err(anyhow::anyhow!("journalctl: {}", std::os::unix::process::CommandExt::exec(&mut c)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().canonicalize().unwrap().join(format!("sat-svc-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn only_what_the_agent_made_is_deleted() {
        let d = folder("clear");
        let s = d.join("state");
        for dir in ["history/device", "logs/rust", "update", "backups/rust", "trash", "my-server"] {
            std::fs::create_dir_all(s.join(dir)).unwrap();
        }
        for f in ["identity.key", "managers.json", "instances.json", ".users.json.0123456789abcdef.tmp", "history/device/2026-12-27.jsonl", "update/ready", "backups/rust/1.tar.gz", "my-server/start.sh", "notes.txt", ".notes.txt.1.tmp"] {
            std::fs::write(s.join(f), "x").unwrap();
        }
        // a link with one of its names goes; what it leads to doesn't
        std::fs::create_dir_all(d.join("elsewhere")).unwrap();
        std::fs::write(d.join("elsewhere/file"), "x").unwrap();
        let _ = std::fs::remove_dir_all(s.join("logs"));
        std::os::unix::fs::symlink(d.join("elsewhere"), s.join("logs")).unwrap();
        let left = clear(&s, &STATE).unwrap();
        assert_eq!(left, [".notes.txt.1.tmp", "backups", "my-server", "notes.txt"], "(the empty trash is gone)");
        assert!(s.join("backups/rust/1.tar.gz").exists() && s.join("my-server/start.sh").exists() && d.join("elsewhere/file").exists());
        assert!(clear(&d.join("nothing-here"), &STATE).unwrap().is_empty());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Everything a State writes has to be on the list, or it would outlive a reset.
    #[test]
    fn starting_over_forgets_everything() {
        let d = folder("forget");
        let dir = d.join("state");
        let s = State::open(&dir).unwrap();
        s.add_manager("ab", "PC").unwrap();
        s.set_password("mike", "a password").unwrap();
        s.new_pairing(5).unwrap();
        s.rcon_secret().unwrap();
        s.set_server_options(&crate::state::ServerOptions { autostart: true, restart_on_crash: true }).unwrap();
        s.audit("local", "x");
        let before = satellite_proto::identity::Identity::load_or_create(&dir, "satellite-device").unwrap().fingerprint;
        let sys = update::system_dir(&dir);
        std::fs::create_dir_all(&sys).unwrap();
        for f in ["addresses.json", "full-allowed", "installed"] {
            std::fs::write(sys.join(f), "x").unwrap();
        }
        forget_all(&dir).unwrap();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        assert!(s.managers().is_empty() && s.users().is_empty() && s.pairing().is_none());
        assert_ne!(satellite_proto::identity::Identity::load_or_create(&dir, "satellite-device").unwrap().fingerprint, before);
        // the last update is still written down, for the rollback
        assert!(sys.join("installed").exists() && !sys.join("addresses.json").exists() && !sys.join("full-allowed").exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn unknown_options_are_refused() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(options(&a(&["-y"]), ["--purge", "-y"]).unwrap(), [false, true]);
        assert_eq!(options(&a(&["-y", "--purge"]), ["--purge", "-y"]).unwrap(), [true, true]);
        assert!(options(&a(&["--prge"]), ["--purge", "-y"]).is_err() && options(&a(&["-y"]), []).is_err());
        assert!(command("pair", &[], Path::new("/nowhere")).is_none());
        // (nothing's asked or touched before the options are understood)
        assert!(command("uninstall", &a(&["--all"]), Path::new("/nowhere")).unwrap().is_err());
    }
}
