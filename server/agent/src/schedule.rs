//! Schedules: actions on an instance at set times, run by the device itself (the manager can be closed). Times
//! are the device's local time: "every day at 06:00", "Mondays and Thursdays at 04:30", "the first Thursday of
//! the month at 19:05" (Rust's forced wipe), or "every 6 hours". Players get warnings in game before a restart,
//! stop, update or wipe (over RCON). A run missed by more than 15 minutes (the device was off) is skipped.
//! Kept in schedules.json in the state folder.

use crate::server::Server;
use satellite_proto::{Event, Schedule, When};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

const MISSED_SECS: u64 = 15 * 60;

struct Schedules {
    file: PathBuf,
    list: Mutex<Vec<Schedule>>,
    /// Warnings already given, per schedule and run time.
    warned: Mutex<HashSet<(String, u64, u32)>>,
    running: Mutex<HashSet<String>>,
}

static S: OnceLock<Schedules> = OnceLock::new();

pub fn start(state_dir: &std::path::Path) {
    let file = state_dir.join("schedules.json");
    let list: Vec<Schedule> = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    if S.set(Schedules { file, list: Mutex::new(list), warned: Mutex::new(HashSet::new()), running: Mutex::new(HashSet::new()) }).is_err() {
        return;
    }
    // next times from now (and from the clock as it is after a restart)
    {
        let s = S.get().unwrap();
        let now = crate::state::now();
        for x in s.list.lock().unwrap().iter_mut() {
            if x.next_unix.is_none_or(|n| n + MISSED_SECS < now) {
                x.next_unix = next_run(&x.when, now, x.last_unix);
            }
        }
        let _ = save();
    }
    tokio::spawn(runner());
}

fn save() -> anyhow::Result<()> {
    let s = S.get().ok_or_else(|| anyhow::anyhow!("schedules aren't running"))?;
    let l = s.list.lock().unwrap().clone();
    satellite_proto::identity::write_private(&s.file, &serde_json::to_vec_pretty(&l)?)?;
    Ok(())
}

pub fn list() -> Vec<Schedule> {
    S.get().map(|s| s.list.lock().unwrap().clone()).unwrap_or_default()
}

/// A wipe action's map size (none: keep the current one).
fn size_of(a: &serde_json::Value) -> Option<u32> {
    a["size"].as_u64().map(|n| n as u32)
}

const KINDS: [&str; 8] = ["restart", "start", "stop", "backup", "update", "check_update", "wipe", "command"];

fn check(x: &Schedule) -> anyhow::Result<()> {
    crate::instances::reg().get(&x.instance)?;
    let kind = x.action["kind"].as_str().unwrap_or_default();
    if !KINDS.contains(&kind) {
        anyhow::bail!("unknown action {kind:?}");
    }
    if kind == "command" && x.action["command"].as_str().unwrap_or_default().trim().is_empty() {
        anyhow::bail!("which command?");
    }
    if kind == "wipe" {
        let s = crate::instances::reg().get(&x.instance)?;
        crate::game::check_map(&s, x.action["seed"].as_str().unwrap_or("keep"), size_of(&x.action))?;
    }
    if let Some(h) = x.when.every_hours {
        if h == 0 || h > 24 * 31 {
            anyhow::bail!("every 1 to 744 hours");
        }
    } else {
        parse_hm(&x.when.time).ok_or_else(|| anyhow::anyhow!("the time is HH:MM"))?;
        if x.when.days.iter().any(|d| !(1..=7).contains(d)) {
            anyhow::bail!("weekdays are 1 (Monday) to 7 (Sunday)");
        }
        if let Some(n) = x.when.nth {
            if !(1..=5).contains(&n) || x.when.days.len() != 1 {
                anyhow::bail!("\"the n-th weekday of the month\" needs one weekday and n from 1 to 5");
            }
        }
    }
    if x.warn_minutes.iter().any(|m| *m > 180) {
        anyhow::bail!("warnings go up to 180 minutes before");
    }
    Ok(())
}

/// Adds or replaces a schedule; returns it with its id and next run.
pub fn put(mut x: Schedule) -> anyhow::Result<Schedule> {
    check(&x)?;
    let s = S.get().ok_or_else(|| anyhow::anyhow!("schedules aren't running"))?;
    x.warn_minutes.sort_unstable_by(|a, b| b.cmp(a));
    x.warn_minutes.dedup();
    x.next_unix = next_run(&x.when, crate::state::now(), x.last_unix);
    {
        let mut l = s.list.lock().unwrap();
        if x.id.is_empty() {
            x.id = format!("s{}", hex::encode(rand::random::<[u8; 4]>()));
            l.push(x.clone());
        } else if let Some(slot) = l.iter_mut().find(|o| o.id == x.id) {
            // what the device filled in stays
            x.last_unix = slot.last_unix;
            x.last_result = slot.last_result.clone();
            *slot = x.clone();
        } else {
            anyhow::bail!("no schedule {}", x.id);
        }
    }
    save()?;
    crate::events::send(Event::Schedules);
    Ok(x)
}

pub fn delete(id: &str) -> anyhow::Result<()> {
    let s = S.get().ok_or_else(|| anyhow::anyhow!("schedules aren't running"))?;
    s.list.lock().unwrap().retain(|x| x.id != id);
    save()?;
    crate::events::send(Event::Schedules);
    Ok(())
}

/// An instance deleted or renamed: its schedules go, or follow it.
pub fn instance_renamed(old: &str, new: Option<&str>) {
    let Some(s) = S.get() else { return };
    {
        let mut l = s.list.lock().unwrap();
        match new {
            Some(n) => l.iter_mut().filter(|x| x.instance == old).for_each(|x| x.instance = n.to_string()),
            None => l.retain(|x| x.instance != old),
        }
    }
    let _ = save();
    crate::events::send(Event::Schedules);
}

/* ---------------- time ---------------- */

fn parse_hm(t: &str) -> Option<(i32, i32)> {
    let (h, m) = t.trim().split_once(':')?;
    let (h, m) = (h.parse::<i32>().ok()?, m.parse::<i32>().ok()?);
    ((0..24).contains(&h) && (0..60).contains(&m)).then_some((h, m))
}

/// Local date parts of a unix time: (year, month 1-12, day, weekday 1 = Monday … 7 = Sunday).
fn local_date(t: u64) -> (i32, i32, i32, u8) {
    let tt = t as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&tt, &mut tm) };
    let wd = if tm.tm_wday == 0 { 7 } else { tm.tm_wday as u8 };
    (tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, wd)
}

/// A local time as unix time (mktime handles daylight saving and month ends).
fn local_unix(y: i32, mo: i32, d: i32, h: i32, mi: i32) -> u64 {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = y - 1900;
    tm.tm_mon = mo - 1;
    tm.tm_mday = d;
    tm.tm_hour = h;
    tm.tm_min = mi;
    tm.tm_isdst = -1;
    unsafe { libc::mktime(&mut tm) }.max(0) as u64
}

/// The next run after `after`.
pub fn next_run(w: &When, after: u64, last: Option<u64>) -> Option<u64> {
    if let Some(h) = w.every_hours {
        let step = h as u64 * 3600;
        let base = last.unwrap_or(after);
        let mut n = base + step;
        while n <= after {
            n += step;
        }
        return Some(n);
    }
    let (h, m) = parse_hm(&w.time)?;
    let (y, mo, d, _) = local_date(after);
    // day by day from today, for up to ~3 months
    for k in 0..100 {
        let t = local_unix(y, mo, d + k, h, m);
        if t <= after {
            continue;
        }
        let (_, _, day, wd) = local_date(t);
        if !w.days.is_empty() && !w.days.contains(&wd) {
            continue;
        }
        if let Some(n) = w.nth {
            if !((n as i32 - 1) * 7 + 1..=n as i32 * 7).contains(&day) {
                continue;
            }
        }
        return Some(t);
    }
    None
}

/* ---------------- running them ---------------- */

fn verb(kind: &str) -> &'static str {
    match kind {
        "restart" => "restarts",
        "stop" => "stops",
        "update" => "updates and restarts",
        "wipe" => "wipes and restarts",
        _ => "",
    }
}

async fn warn(s: &Arc<Server>, x: &Schedule, minutes: u32) {
    let Ok((port, pw)) = crate::rcon::of(s) else { return };
    let kind = x.action["kind"].as_str().unwrap_or_default();
    let text = if x.warn_message.trim().is_empty() {
        format!("The server {} in {minutes} minute{}.", verb(kind), if minutes == 1 { "" } else { "s" })
    } else {
        x.warn_message.replace("{minutes}", &minutes.to_string()).replace("{action}", verb(kind))
    };
    let _ = crate::rcon::command(port, &pw, &format!("say {}", crate::rcon::quote(&text)), 10).await;
}

async fn runner() {
    let mut tick = tokio::time::interval(Duration::from_secs(10));
    loop {
        tick.tick().await;
        let Some(st) = S.get() else { return };
        let now = crate::state::now();
        let due: Vec<Schedule> = st.list.lock().unwrap().iter().filter(|x| x.enabled && x.next_unix.is_some()).cloned().collect();
        for x in due {
            let next = x.next_unix.unwrap();
            let Ok(server) = crate::instances::reg().get(&x.instance) else { continue };
            // warnings
            for &m in &x.warn_minutes {
                let at = next.saturating_sub(m as u64 * 60);
                if now >= at && now < next && server.pid().is_some() && !verb(x.action["kind"].as_str().unwrap_or_default()).is_empty() {
                    let key = (x.id.clone(), next, m);
                    if st.warned.lock().unwrap().insert(key) {
                        let (s2, x2) = (server.clone(), x.clone());
                        tokio::spawn(async move { warn(&s2, &x2, m).await });
                    }
                }
            }
            if now < next {
                continue;
            }
            // due: run it (or skip a run missed while the device was off)
            let missed = now - next > MISSED_SECS;
            let new_next = next_run(&x.when, now.max(next) + 1, Some(now));
            {
                let mut l = st.list.lock().unwrap();
                if let Some(slot) = l.iter_mut().find(|o| o.id == x.id) {
                    slot.next_unix = new_next;
                    if missed {
                        slot.last_result = Some("missed (the device was off)".into());
                    }
                }
            }
            let _ = save();
            st.warned.lock().unwrap().retain(|(id, n, _)| !(id == &x.id && *n == next));
            if !missed {
                tokio::spawn(run(x.clone(), server));
            }
            crate::events::send(Event::Schedules);
        }
    }
}

/// Runs a schedule's action now (no warnings), and records how it went.
pub async fn run(x: Schedule, server: Arc<Server>) -> anyhow::Result<String> {
    let st = S.get().ok_or_else(|| anyhow::anyhow!("schedules aren't running"))?;
    if !st.running.lock().unwrap().insert(x.id.clone()) {
        anyhow::bail!("it's running already");
    }
    let r = act(&x.action, &server).await;
    st.running.lock().unwrap().remove(&x.id);
    let now = crate::state::now();
    let text = match &r {
        Ok(t) => t.clone(),
        Err(e) => format!("failed: {e}"),
    };
    if let Err(e) = &r {
        let kind = x.action["kind"].as_str().unwrap_or("task");
        crate::alerts::raise("task_failed", Some(&server.id), &format!("Scheduled {kind} of {} failed: {e}", server.name()));
    }
    {
        let mut l = st.list.lock().unwrap();
        if let Some(slot) = l.iter_mut().find(|o| o.id == x.id) {
            slot.last_unix = Some(now);
            slot.last_result = Some(text.clone());
            if slot.when.every_hours.is_some() {
                slot.next_unix = next_run(&slot.when, now, Some(now));
            }
        }
    }
    let _ = save();
    crate::events::send(Event::Schedules);
    crate::instances::audit(&format!("schedule {}", x.id), &format!("{} {}: {text}", x.action["kind"].as_str().unwrap_or("?"), server.id));
    r
}

/// One action on an instance. Returns a short description of what happened.
pub async fn act(a: &serde_json::Value, s: &Arc<Server>) -> anyhow::Result<String> {
    let quiet = |_: satellite_proto::JobEvent| {};
    let b = |k: &str| a[k].as_bool().unwrap_or(false);
    match a["kind"].as_str().unwrap_or_default() {
        "restart" => {
            crate::game::stop_for(s, "a scheduled restart").await?;
            crate::game::start_back(s, "a scheduled restart").await?;
            Ok("restarted".into())
        }
        "start" => {
            if s.pid().is_some() {
                return Ok("already running".into());
            }
            crate::game::start_back(s, "a scheduled start").await?;
            Ok("started".into())
        }
        "stop" => Ok(if crate::game::stop_for(s, "a scheduled stop").await? { "stopped".into() } else { "wasn't running".into() }),
        "backup" => {
            let m = crate::backups::create(s, a["scope"].as_str().unwrap_or("saves"), "scheduled", "", &quiet).await?;
            Ok(format!("backed up: {} ({} MB)", m.name, m.size / 1_000_000))
        }
        "check_update" => {
            let c = crate::game::check(s).await?;
            if c["update_available"].as_bool() == Some(true) {
                crate::alerts::raise("update_available", Some(&s.id), &format!("An update is available for {} (build {} → {}).", s.name(), c["installed_build"].as_str().unwrap_or("?"), c["latest_build"].as_str().unwrap_or("?")));
                Ok("update available".into())
            } else {
                Ok("up to date".into())
            }
        }
        "update" => {
            if b("only_if_new") {
                let c = crate::game::check(s).await?;
                if c["update_available"].as_bool() != Some(true) {
                    return Ok("already up to date".into());
                }
            }
            let r = crate::game::update(s, b("backup_first"), &quiet).await?;
            Ok(format!("updated: build {} → {}", r["from"].as_str().unwrap_or("?"), r["to"].as_str().unwrap_or("?")))
        }
        "wipe" => {
            if b("update_first") && s.spec().game == crate::games::RUST {
                // the update leaves it stopped for the wipe: stop first, so it doesn't start in between
                crate::game::stop_for(s, "a scheduled wipe").await?;
                crate::game::update(s, b("backup_first"), &quiet).await?;
                let r = crate::game::wipe(s, b("blueprints"), a["seed"].as_str().unwrap_or("keep"), size_of(a), false, &quiet).await?;
                crate::game::start_back(s, "the scheduled wipe").await?;
                return Ok(format!("updated and wiped ({} files)", r["removed"].as_array().map(|x| x.len()).unwrap_or(0)));
            }
            let r = crate::game::wipe(s, b("blueprints"), a["seed"].as_str().unwrap_or("keep"), size_of(a), b("backup_first"), &quiet).await?;
            Ok(format!("wiped ({} files)", r["removed"].as_array().map(|x| x.len()).unwrap_or(0)))
        }
        "command" => {
            let cmd = a["command"].as_str().unwrap_or_default();
            if let Ok((port, pw)) = crate::rcon::of(s) {
                let reply = crate::rcon::command(port, &pw, cmd, 60).await?;
                Ok(format!("ran: {}", reply.lines().next().unwrap_or("done")))
            } else if s.pid().is_some() {
                // no RCON: typed into its console
                s.input(format!("{cmd}\n").as_bytes()).await;
                Ok("typed into the console".into())
            } else {
                anyhow::bail!("{} isn't running", s.name())
            }
        }
        k => anyhow::bail!("unknown action {k:?}"),
    }
}

/// Runs a schedule now by id (from the manager).
pub fn find(id: &str) -> anyhow::Result<(Schedule, Arc<Server>)> {
    let x = list().into_iter().find(|x| x.id == id).ok_or_else(|| anyhow::anyhow!("no schedule {id}"))?;
    let s = crate::instances::reg().get(&x.instance)?;
    Ok((x, s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_times() {
        // a fixed local time: 2026-12-21 10:00 (a Monday)
        let base = local_unix(2026, 12, 21, 10, 0);
        assert_eq!(local_date(base).3, 1);
        let daily = When { time: "06:00".into(), ..Default::default() };
        assert_eq!(next_run(&daily, base, None), Some(local_unix(2026, 12, 22, 6, 0)));
        let later_today = When { time: "18:30".into(), ..Default::default() };
        assert_eq!(next_run(&later_today, base, None), Some(local_unix(2026, 12, 21, 18, 30)));
        // Thursdays and Sundays
        let days = When { time: "04:30".into(), days: vec![4, 7], ..Default::default() };
        assert_eq!(next_run(&days, base, None), Some(local_unix(2026, 12, 24, 4, 30)));
        // the first Thursday of the month: 2027-01-07
        let wipe = When { time: "19:05".into(), days: vec![4], nth: Some(1), ..Default::default() };
        assert_eq!(next_run(&wipe, base, None), Some(local_unix(2027, 1, 7, 19, 5)));
        // every 6 hours from the last run
        let every = When { every_hours: Some(6), ..Default::default() };
        assert_eq!(next_run(&every, base, Some(base - 3600)), Some(base + 5 * 3600));
        assert!(parse_hm("24:00").is_none() && parse_hm("7:05") == Some((7, 5)));
    }
}
