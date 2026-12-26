//! System and process figures straight from /proc and /sys (no extra processes, nothing kept between samples except
//! the previous counters needed for rates).

use satellite_proto::{DiskStats, ProcessStats, SystemStats};
use std::path::PathBuf;
use std::time::Instant;

pub struct Sampler {
    prev_cpu: Vec<(u64, u64)>, // (busy, total) for "all" then each core
    prev_net: Option<(u64, u64, Instant)>,
    prev_proc: std::collections::HashMap<u32, (u64, Instant)>, // per pid: utime+stime ticks
    disk_paths: Vec<PathBuf>,
    ticks: f64,
}

fn cpu_times() -> Vec<(u64, u64)> {
    let Ok(s) = std::fs::read_to_string("/proc/stat") else { return vec![] };
    s.lines()
        .filter(|l| l.starts_with("cpu"))
        .map(|l| {
            let v: Vec<u64> = l.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
            let idle = v.get(3).copied().unwrap_or(0) + v.get(4).copied().unwrap_or(0);
            let total: u64 = v.iter().take(8).sum();
            (total - idle, total)
        })
        .collect()
}

/// The device's memory in bytes.
pub fn mem_total() -> u64 {
    meminfo().get("MemTotal").copied().unwrap_or(0)
}

/// /proc/meminfo, in bytes.
fn meminfo() -> std::collections::HashMap<String, u64> {
    std::fs::read_to_string("/proc/meminfo")
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (k, v) = l.split_once(':')?;
            Some((k.to_string(), v.split_whitespace().next()?.parse::<u64>().ok()? * 1024))
        })
        .collect()
}

fn net_bytes() -> (u64, u64) {
    let mut rx = 0;
    let mut tx = 0;
    for l in std::fs::read_to_string("/proc/net/dev").unwrap_or_default().lines().skip(2) {
        let Some((iface, rest)) = l.split_once(':') else { continue };
        if iface.trim() == "lo" {
            continue;
        }
        let v: Vec<u64> = rest.split_whitespace().filter_map(|x| x.parse().ok()).collect();
        rx += v.first().copied().unwrap_or(0);
        tx += v.get(8).copied().unwrap_or(0);
    }
    (rx, tx)
}

/// The CPU's temperature. Most x86-64 PCs report it through a hwmon driver (coretemp for Intel, k10temp or
/// zenpower for AMD), often with no thermal zone at all; ARM boards like the Raspberry Pi report it as a thermal
/// zone. So: a CPU hwmon sensor first, then the thermal zones.
fn temperature() -> Option<f32> {
    const CPU_SENSORS: [&str; 5] = ["coretemp", "k10temp", "zenpower", "cpu_thermal", "soc_thermal"];
    let valid = |v: f32| (-40.0..150.0).contains(&v).then_some(v);
    if let Ok(rd) = std::fs::read_dir("/sys/class/hwmon") {
        for e in rd.flatten() {
            let p = e.path();
            let name = std::fs::read_to_string(p.join("name")).unwrap_or_default();
            if !CPU_SENSORS.contains(&name.trim()) {
                continue;
            }
            // temp1 is the package (coretemp) or Tctl (k10temp); fall back to the hottest of the rest
            let read = |i: u32| std::fs::read_to_string(p.join(format!("temp{i}_input"))).ok().and_then(|t| t.trim().parse::<f32>().ok()).and_then(|v| valid(v / 1000.0));
            if let Some(t) = read(1).or_else(|| (2..32).filter_map(read).reduce(f32::max)) {
                return Some(t);
            }
        }
    }
    // the first thermal zone is the SoC on a Raspberry Pi; take the hottest zone
    let mut best: Option<f32> = None;
    for i in 0..8 {
        let Ok(t) = std::fs::read_to_string(format!("/sys/class/thermal/thermal_zone{i}/temp")) else { continue };
        if let Some(c) = t.trim().parse::<f32>().ok().and_then(|v| valid(v / 1000.0)) {
            best = Some(best.map_or(c, |b: f32| b.max(c)));
        }
    }
    best
}

fn disk(path: &PathBuf) -> Option<DiskStats> {
    let s = nix::sys::statvfs::statvfs(path).ok()?;
    let frag = s.fragment_size() as u64;
    let total = s.blocks() as u64 * frag;
    let free = s.blocks_available() as u64 * frag;
    Some(DiskStats { mount: path.to_string_lossy().into(), total, used: total.saturating_sub(free) })
}

impl Sampler {
    /// The folders whose disks are reported ("/" always comes first).
    pub fn set_disks(&mut self, mut paths: Vec<PathBuf>) {
        paths.insert(0, PathBuf::from("/"));
        paths.dedup();
        self.disk_paths = paths;
    }

    /// Drops the CPU counters of processes no longer watched.
    pub fn forget_others(&mut self, pids: &[u32]) {
        self.prev_proc.retain(|p, _| pids.contains(p));
    }

    pub fn new(mut disk_paths: Vec<PathBuf>) -> Sampler {
        disk_paths.insert(0, PathBuf::from("/"));
        disk_paths.dedup();
        let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
        Sampler { prev_cpu: cpu_times(), prev_net: None, prev_proc: Default::default(), disk_paths, ticks: if ticks > 0.0 { ticks } else { 100.0 } }
    }

    pub fn system(&mut self) -> SystemStats {
        let now = cpu_times();
        let pct = |i: usize| -> f32 {
            match (now.get(i), self.prev_cpu.get(i)) {
                (Some((b1, t1)), Some((b0, t0))) if t1 > t0 => ((b1 - b0) as f32 / (t1 - t0) as f32 * 100.0).clamp(0.0, 100.0),
                _ => 0.0,
            }
        };
        let cpu_percent = pct(0);
        let cpu_cores = (1..now.len()).map(pct).collect();
        self.prev_cpu = now;

        let m = meminfo();
        let g = |k: &str| m.get(k).copied().unwrap_or(0);
        let load: Vec<f32> = std::fs::read_to_string("/proc/loadavg").unwrap_or_default().split_whitespace().take(3).filter_map(|x| x.parse().ok()).collect();
        let uptime = std::fs::read_to_string("/proc/uptime").ok().and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok()).unwrap_or(0.0) as u64;

        let (rx, tx) = net_bytes();
        let t = Instant::now();
        let (rx_bps, tx_bps) = match self.prev_net {
            Some((r0, t0, i0)) => {
                let dt = t.duration_since(i0).as_secs_f64().max(0.001);
                ((rx.saturating_sub(r0) as f64 / dt) as u64, (tx.saturating_sub(t0) as f64 / dt) as u64)
            }
            None => (0, 0),
        };
        self.prev_net = Some((rx, tx, t));

        let mut disks: Vec<DiskStats> = vec![];
        for p in &self.disk_paths {
            if let Some(d) = disk(p) {
                if !disks.iter().any(|x| x.total == d.total && x.used == d.used) {
                    disks.push(d);
                }
            }
        }

        SystemStats {
            cpu_percent,
            cpu_cores,
            cpu_physical: physical_cores(),
            load: [load.first().copied().unwrap_or(0.0), load.get(1).copied().unwrap_or(0.0), load.get(2).copied().unwrap_or(0.0)],
            mem_total: g("MemTotal"),
            mem_available: g("MemAvailable"),
            swap_total: g("SwapTotal"),
            swap_used: g("SwapTotal").saturating_sub(g("SwapFree")),
            temp_c: temperature(),
            uptime_secs: uptime,
            net_rx_bps: rx_bps,
            net_tx_bps: tx_bps,
            disks,
        }
    }

    /// The game server process. With `start.sh` the pid is the game itself (the script `exec`s it).
    pub fn process(&mut self, pid: u32) -> Option<ProcessStats> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // fields after the ")" that ends the command name
        let rest = &stat[stat.rfind(')')? + 2..];
        let f: Vec<&str> = rest.split_whitespace().collect();
        let utime: u64 = f.get(11)?.parse().ok()?;
        let stime: u64 = f.get(12)?.parse().ok()?;
        let threads: u32 = f.get(17)?.parse().ok()?;
        let start_ticks: u64 = f.get(19)?.parse().ok()?;
        let busy = utime + stime;
        let t = Instant::now();
        let cpu = match self.prev_proc.get(&pid) {
            Some(&(b0, i0)) => {
                let dt = t.duration_since(i0).as_secs_f64().max(0.001);
                (busy.saturating_sub(b0) as f64 / self.ticks / dt * 100.0) as f32
            }
            None => 0.0,
        };
        self.prev_proc.insert(pid, (busy, t));
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
        let kb = |k: &str| status.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok()).unwrap_or(0) * 1024;
        let uptime = std::fs::read_to_string("/proc/uptime").ok().and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok()).unwrap_or(0.0);
        Some(ProcessStats {
            pid,
            rss: kb("VmRSS:"),
            swap: kb("VmSwap:"),
            cpu_percent: cpu,
            threads,
            uptime_secs: (uptime - start_ticks as f64 / self.ticks).max(0.0) as u64,
        })
    }
}

/// Physical CPU cores: distinct (package, core) pairs in /proc/cpuinfo, read once. 0 when it doesn't say (many ARM
/// kernels list no core ids; there every CPU is a core anyway).
pub fn physical_cores() -> u32 {
    static N: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *N.get_or_init(|| count_cores(&std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default()))
}

fn count_cores(cpuinfo: &str) -> u32 {
    let mut seen = std::collections::HashSet::new();
    let (mut pkg, mut core) = (None, None);
    for line in cpuinfo.lines().chain(std::iter::once("")) {
        if line.trim().is_empty() {
            if let Some(c) = core.take() {
                seen.insert((pkg.take().unwrap_or_default(), c));
            }
            pkg = None;
            continue;
        }
        let Some((k, v)) = line.split_once(':') else { continue };
        match k.trim() {
            "physical id" => pkg = Some(v.trim().to_string()),
            "core id" => core = Some(v.trim().to_string()),
            _ => {}
        }
    }
    seen.len() as u32
}

#[cfg(test)]
mod core_tests {
    #[test]
    fn memory_is_in_bytes() {
        let text = std::fs::read_to_string("/proc/meminfo").unwrap();
        let kb: u64 = text.lines().find_map(|l| l.strip_prefix("MemTotal:")?.split_whitespace().next()?.parse().ok()).unwrap();
        assert_eq!(super::mem_total(), kb * 1024);
    }

    #[test]
    fn counts_physical_cores() {
        // 2 cores with 2 threads each
        let x86 = "processor\t: 0\nphysical id\t: 0\ncore id\t: 0\n\nprocessor\t: 1\nphysical id\t: 0\ncore id\t: 1\n\nprocessor\t: 2\nphysical id\t: 0\ncore id\t: 0\n\nprocessor\t: 3\nphysical id\t: 0\ncore id\t: 1\n";
        assert_eq!(super::count_cores(x86), 2);
        // a Pi: no core ids
        assert_eq!(super::count_cores("processor\t: 0\nBogoMIPS\t: 108.00\n\nprocessor\t: 1\n"), 0);
    }
}
