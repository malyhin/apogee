//! What the device keeps over time: stats and console logs, each for as many days as its settings say (0: off).
//!
//! One sampler runs for the whole agent, every 2 seconds: the system's figures and each running instance's (its
//! process, and its game's figures over RCON every 6 seconds). Connected managers get every sample live; on disk,
//! each minute's averages go into `history/<day>.jsonl` under the state folder, one JSON line per minute. The
//! console logs (`logs.rs`) go into `logs/<instance>/<day>.log`. Days are the device's local days. Anything older
//! than its setting is deleted, at start, every hour and when a setting changes.

use crate::stats::Sampler;
use satellite_proto::{GameStats, Stats};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;
use tokio::sync::broadcast;

/// The choices the manager offers, in days.
pub const DAY_CHOICES: [u32; 7] = [0, 1, 3, 7, 14, 30, 90];

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Settings {
    pub stats_days: u32,
    pub console_days: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { stats_days: 7, console_days: 7 }
    }
}

struct Hist {
    dir: PathBuf,
    settings: RwLock<Settings>,
    live: broadcast::Sender<Arc<Stats>>,
}

static HIST: OnceLock<Hist> = OnceLock::new();

fn hist() -> Option<&'static Hist> {
    HIST.get()
}

pub fn stats_dir() -> Option<PathBuf> {
    hist().map(|h| h.dir.join("history"))
}
pub fn logs_dir() -> Option<PathBuf> {
    hist().map(|h| h.dir.join("logs"))
}
pub fn settings() -> Settings {
    hist().map(|h| *h.settings.read().unwrap()).unwrap_or_default()
}

/// Starts the sampler and the clean-up. `state_dir`: the agent's state folder.
pub fn start(state_dir: &Path) {
    let settings: Settings = std::fs::read(state_dir.join("history.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let (live, _) = broadcast::channel(16);
    for d in ["history", "logs"] {
        let p = state_dir.join(d);
        let _ = std::fs::create_dir_all(&p);
        let _ = std::fs::set_permissions(&p, std::os::unix::fs::PermissionsExt::from_mode(0o700));
    }
    if HIST.set(Hist { dir: state_dir.to_path_buf(), settings: RwLock::new(settings), live }).is_err() {
        return;
    }
    tokio::spawn(sampler());
    tokio::spawn(async {
        loop {
            let _ = tokio::task::spawn_blocking(clean_up).await;
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
    });
}

/// Every stats sample, live (for a connected manager).
pub fn subscribe() -> Option<broadcast::Receiver<Arc<Stats>>> {
    hist().map(|h| h.live.subscribe())
}

/// Changes how long things are kept; what's older goes at once.
pub fn set_settings(stats_days: Option<u32>, console_days: Option<u32>) -> anyhow::Result<Settings> {
    let h = hist().ok_or_else(|| anyhow::anyhow!("history isn't running"))?;
    for d in [stats_days, console_days].into_iter().flatten() {
        if !DAY_CHOICES.contains(&d) {
            anyhow::bail!("keep for 0 (off), 1, 3, 7, 14, 30 or 90 days");
        }
    }
    let new = {
        let mut s = h.settings.write().unwrap();
        if let Some(d) = stats_days {
            s.stats_days = d;
        }
        if let Some(d) = console_days {
            s.console_days = d;
        }
        *s
    };
    satellite_proto::identity::write_private(&h.dir.join("history.json"), &serde_json::to_vec_pretty(&new)?)?;
    if console_days == Some(0) {
        crate::logs::close_all();
    }
    clean_up();
    Ok(new)
}

/// The settings and how much space each kind uses.
pub fn report() -> serde_json::Value {
    let s = settings();
    serde_json::json!({
        "stats_days": s.stats_days,
        "console_days": s.console_days,
        "choices": DAY_CHOICES,
        "stats_bytes": stats_dir().map(|d| dir_size(&d)).unwrap_or(0),
        "console_bytes": logs_dir().map(|d| dir_size(&d)).unwrap_or(0),
    })
}

fn dir_size(p: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(p) else { return 0 };
    rd.flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_size(&e.path()),
            Ok(_) => e.metadata().map(|m| m.len()).unwrap_or(0),
            Err(_) => 0,
        })
        .sum()
}

/// An instance's new identity: its console logs move to the new name.
pub fn rename_instance(old: &str, new: &str) {
    crate::logs::close(old);
    if let Some(d) = logs_dir() {
        if crate::logs::valid_id(old) && crate::logs::valid_id(new) && d.join(old).exists() && !d.join(new).exists() {
            let _ = std::fs::rename(d.join(old), d.join(new));
        }
    }
}

/// An instance that's deleted takes its console logs with it.
pub fn forget_instance(id: &str) {
    crate::logs::close(id);
    if let (Some(d), true) = (logs_dir(), crate::logs::valid_id(id)) {
        let _ = std::fs::remove_dir_all(d.join(id));
    }
}

/// The local day of a unix time, "2026-12-21".
pub fn local_day(t: u64) -> String {
    let tt = t as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&tt, &mut tm) }.is_null() {
        return "1970-01-01".into();
    }
    format!("{:04}-{:02}-{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday)
}

/// A local time for file names: "2026-12-21_14-05-09".
pub fn local_stamp(t: u64) -> String {
    let tt = t as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&tt, &mut tm) }.is_null() {
        return t.to_string();
    }
    format!("{:04}-{:02}-{:02}_{:02}-{:02}-{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)
}

/// The oldest day still kept, for `days` (None: keep nothing).
fn first_kept_day(days: u32) -> Option<String> {
    (days > 0).then(|| local_day(crate::state::now().saturating_sub((days as u64 - 1) * 86400)))
}

/// Deletes stats and logs older than their settings.
pub fn clean_up() {
    let s = settings();
    if let Some(d) = stats_dir() {
        drop_days(&d, first_kept_day(s.stats_days).as_deref(), ".jsonl");
    }
    if let Some(d) = logs_dir() {
        let keep = first_kept_day(s.console_days);
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                drop_days(&e.path(), keep.as_deref(), ".log");
                let _ = std::fs::remove_dir(e.path()); // only if empty
            }
        }
    }
}

fn drop_days(dir: &Path, first_kept: Option<&str>, ext: &str) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(day) = name.strip_suffix(ext) else { continue };
        if first_kept.is_none_or(|k| day < k) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/* ---------------- the sampler ---------------- */

/// One minute's line on disk.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Line {
    /// The minute's start (unix seconds).
    t: u64,
    /// CPU %, memory used (bytes), temperature (°C), network in and out (bytes/s).
    c: f32,
    m: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tc: Option<f32>,
    rx: u64,
    tx: u64,
    /// Running instances: id → figures.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    i: HashMap<String, InstLine>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct InstLine {
    c: f32,
    m: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    f: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    p: Option<f32>,
}

/// Sums over a minute.
#[derive(Default)]
struct Acc {
    minute: u64,
    n: u32,
    cpu: f64,
    mem: f64,
    temp: (f64, u32),
    rx: f64,
    tx: f64,
    inst: HashMap<String, InstAcc>,
}

#[derive(Default)]
struct InstAcc {
    n: u32,
    cpu: f64,
    mem: f64,
    fps: (f64, u32),
    players: (f64, u32),
}

impl Acc {
    fn add(&mut self, s: &Stats) {
        let sys = &s.system;
        self.n += 1;
        self.cpu += sys.cpu_percent as f64;
        self.mem += sys.mem_total.saturating_sub(sys.mem_available) as f64;
        if let Some(t) = sys.temp_c {
            self.temp.0 += t as f64;
            self.temp.1 += 1;
        }
        self.rx += sys.net_rx_bps as f64;
        self.tx += sys.net_tx_bps as f64;
        for i in &s.instances {
            let Some(p) = &i.process else { continue };
            let a = self.inst.entry(i.id.clone()).or_default();
            a.n += 1;
            a.cpu += p.cpu_percent as f64;
            a.mem += p.rss as f64;
            if let Some(g) = &i.game {
                if let Some(f) = g.fps {
                    a.fps.0 += f as f64;
                    a.fps.1 += 1;
                }
                if let Some(pl) = g.players {
                    a.players.0 += pl as f64;
                    a.players.1 += 1;
                }
            }
        }
    }

    fn line(&self) -> Line {
        let n = self.n.max(1) as f64;
        let avg = |(sum, k): (f64, u32)| (k > 0).then(|| (sum / k as f64) as f32);
        Line {
            t: self.minute,
            c: (self.cpu / n) as f32,
            m: (self.mem / n) as u64,
            tc: avg(self.temp),
            rx: (self.rx / n) as u64,
            tx: (self.tx / n) as u64,
            i: self
                .inst
                .iter()
                .map(|(id, a)| {
                    let k = a.n.max(1) as f64;
                    (id.clone(), InstLine { c: (a.cpu / k) as f32, m: (a.mem / k) as u64, f: avg(a.fps), p: avg(a.players) })
                })
                .collect(),
        }
    }
}

fn append_line(l: &Line) {
    let Some(dir) = stats_dir() else { return };
    let path = dir.join(format!("{}.jsonl", local_day(l.t)));
    let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(&path) else { return };
    if let Ok(mut b) = serde_json::to_vec(l) {
        b.push(b'\n');
        let _ = f.write_all(&b);
    }
}

async fn sampler() {
    let reg = crate::instances::reg();
    let mut sampler = Sampler::new(vec![]);
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut n: u64 = 0;
    // each instance's last game figures (from RCON every 6 s, while it runs)
    let mut games: HashMap<String, GameStats> = HashMap::new();
    let mut acc = Acc::default();
    loop {
        tick.tick().await;
        let all = reg.all();
        // the disks holding the instances' folders (and the instances' folder itself)
        let mut disks: Vec<PathBuf> = all.iter().map(|s| s.dir()).collect();
        disks.push(reg.root());
        sampler.set_disks(disks);
        let system = sampler.system();
        let mut list = vec![];
        for s in &all {
            let Some(pid) = s.pid() else {
                games.remove(&s.id);
                continue;
            };
            let running = s.status().state == satellite_proto::ServerState::Running;
            if !running {
                games.remove(&s.id);
            } else if n.is_multiple_of(3) {
                if let Ok((at, pw)) = crate::rcon::of(s) {
                    if let Some(g) = crate::rcon::serverinfo(at, &pw).await {
                        games.insert(s.id.clone(), g);
                    }
                }
            }
            let mut process = sampler.process(pid);
            // with a cgroup of its own, the memory of everything the server started counts
            let all_of_it = match s.spec().isolation {
                satellite_proto::Isolation::Process => crate::limits::groups().and_then(|g| g.memory_now(&s.id)),
                satellite_proto::Isolation::Sandbox => crate::sandbox::memory_now(&s.id),
            };
            if let (Some(p), Some(m)) = (process.as_mut(), all_of_it) {
                p.rss = p.rss.max(m);
            }
            list.push(satellite_proto::InstanceStats { id: s.id.clone(), process, game: games.get(&s.id).cloned() });
        }
        sampler.forget_others(&list.iter().filter_map(|i| i.process.as_ref().map(|p| p.pid)).collect::<Vec<_>>());
        n += 1;
        let now = crate::state::now();
        crate::alerts::check_system(&system);
        let stats = Arc::new(Stats { time_unix: now, system, instances: list });
        if let Some(h) = hist() {
            let _ = h.live.send(stats.clone());
        }
        // a minute's averages to disk
        let minute = now - now % 60;
        if acc.minute != minute {
            if acc.n > 0 && settings().stats_days > 0 {
                let line = acc.line();
                let _ = tokio::task::spawn_blocking(move || append_line(&line)).await;
            }
            acc = Acc { minute, ..Default::default() };
        }
        acc.add(&stats);
    }
}

/* ---------------- reading it back ---------------- */

/// Averages between `from` and `to` in `points` evenly spaced buckets (at least a minute each), as series with
/// null where nothing was recorded (the device was off, or stats were off): the system's, and an instance's.
pub fn query(from: u64, to: u64, instance: &str, points: u32) -> anyhow::Result<serde_json::Value> {
    let dir = stats_dir().ok_or_else(|| anyhow::anyhow!("history isn't running"))?;
    if to <= from {
        anyhow::bail!("the range is empty");
    }
    let want = points.clamp(10, 2000) as u64;
    let step = (to - from).div_ceil(want).max(60);
    let n = (to - from).div_ceil(step) as usize;
    // sums and counts per bucket
    let mut sums = vec![[0f64; 10]; n];
    let mut counts = vec![[0u32; 10]; n];
    let (lo, hi) = (local_day(from.saturating_sub(86400)), local_day(to + 86400));
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_stem().map(|s| s.to_string_lossy()).is_some_and(|d| *d >= *lo && *d <= *hi) && p.extension().is_some_and(|x| x == "jsonl"))
        .collect();
    files.sort();
    for f in files {
        let Ok(file) = std::fs::File::open(&f) else { continue };
        for raw in std::io::BufReader::new(file).lines().map_while(Result::ok) {
            let Ok(l) = serde_json::from_str::<Line>(&raw) else { continue };
            if l.t < from || l.t >= to {
                continue;
            }
            let b = ((l.t - from) / step) as usize;
            let mut put = |k: usize, v: Option<f64>| {
                if let Some(v) = v {
                    sums[b][k] += v;
                    counts[b][k] += 1;
                }
            };
            put(0, Some(l.c as f64));
            put(1, Some(l.m as f64));
            put(2, l.tc.map(|x| x as f64));
            put(3, Some(l.rx as f64));
            put(4, Some(l.tx as f64));
            if let Some(i) = (!instance.is_empty()).then(|| l.i.get(instance)).flatten() {
                put(5, Some(i.c as f64));
                put(6, Some(i.m as f64));
                put(7, i.f.map(|x| x as f64));
                put(8, i.p.map(|x| x as f64));
            }
        }
    }
    let series = |k: usize| -> Vec<Option<f64>> { (0..n).map(|b| (counts[b][k] > 0).then(|| sums[b][k] / counts[b][k] as f64)).collect() };
    let mut out = serde_json::json!({
        "from": from, "to": to, "step": step,
        "cpu": series(0), "mem": series(1), "temp": series(2), "rx": series(3), "tx": series(4),
    });
    if !instance.is_empty() {
        out["instance"] = serde_json::json!({ "cpu": series(5), "mem": series(6), "fps": series(7), "players": series(8) });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_and_choices() {
        assert_eq!(local_day(0).len(), 10);
        assert!(first_kept_day(0).is_none());
        // with 1 day: today only
        assert_eq!(first_kept_day(1).unwrap(), local_day(crate::state::now()));
    }

    #[test]
    fn minute_averages() {
        let mut a = Acc { minute: 600, ..Default::default() };
        for cpu in [10.0, 30.0] {
            a.add(&Stats {
                time_unix: 601,
                system: satellite_proto::SystemStats { cpu_percent: cpu, mem_total: 1000, mem_available: 400, ..Default::default() },
                instances: vec![satellite_proto::InstanceStats {
                    id: "main".into(),
                    process: Some(satellite_proto::ProcessStats { pid: 1, rss: 100, cpu_percent: cpu, ..Default::default() }),
                    game: Some(GameStats { fps: Some(60.0), players: Some(2), ..Default::default() }),
                }],
            });
        }
        let l = a.line();
        assert_eq!((l.t, l.c, l.m), (600, 20.0, 600));
        let i = &l.i["main"];
        assert_eq!((i.c, i.m, i.f, i.p), (20.0, 100, Some(60.0), Some(2.0)));
    }
}
