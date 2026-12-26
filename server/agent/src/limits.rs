//! Per-instance limits on memory and CPU, through the kernel's control groups (cgroup v2).
//!
//! systemd gives the agent's service a cgroup of its own to manage (`Delegate=yes` in its unit). The agent moves
//! itself into a leaf, `agent/`, turns on the memory and cpu controllers for the subtree, and starts each instance
//! in a group of its own, `i-<id>/`, whose `memory.max` and `cpu.max` hold the instance's limits. A server and
//! everything it starts stay in that group, so the limit covers all of it.
//!
//! Where that isn't possible (an old cgroup v1 system, a kernel without the memory controller, the agent not
//! running as the service), instances run without limits and the manager is told why.

use satellite_proto::Limits;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The agent's cgroup, once set up: where instance groups go and which controllers they have.
#[derive(Debug, Clone)]
pub struct Groups {
    base: PathBuf,
    pub memory: bool,
    pub cpu: bool,
}

static GROUPS: OnceLock<Result<Groups, String>> = OnceLock::new();

/// Sets up the agent's cgroup at start. Afterwards `support()` says what works.
pub fn init() {
    let r = setup(Path::new("/sys/fs/cgroup"), &std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default(), std::process::id());
    if let Err(e) = &r {
        eprintln!("instance limits are off on this device: {e}");
    }
    let _ = GROUPS.set(r);
}

/// What the device can limit, for the manager: {"memory", "cpu", "why"}.
pub fn support() -> serde_json::Value {
    match GROUPS.get() {
        Some(Ok(g)) => serde_json::json!({ "memory": g.memory, "cpu": g.cpu, "why": why_missing(g) }),
        Some(Err(e)) => serde_json::json!({ "memory": false, "cpu": false, "why": e }),
        None => serde_json::json!({ "memory": false, "cpu": false, "why": "not set up yet" }),
    }
}

fn why_missing(g: &Groups) -> Option<String> {
    match (g.memory, g.cpu) {
        (true, true) => None,
        (false, _) => Some("The kernel has its memory controller turned off. On a Raspberry Pi: add cgroup_enable=memory to /boot/firmware/cmdline.txt and restart.".into()),
        (_, false) => Some("The kernel has no cpu controller for cgroups.".into()),
    }
}

/// The agent's own cgroup from /proc/self/cgroup: the "0::" line of cgroup v2.
fn own_group(proc_cgroup: &str) -> Option<&str> {
    proc_cgroup.lines().find_map(|l| l.strip_prefix("0::")).map(str::trim)
}

pub(crate) fn setup(root: &Path, proc_cgroup: &str, pid: u32) -> Result<Groups, String> {
    if !root.join("cgroup.controllers").exists() {
        return Err("This device uses the older cgroup layout (v1); limits need cgroup v2, the default on current Raspberry Pi OS, Debian and Ubuntu.".into());
    }
    let rel = own_group(proc_cgroup).ok_or("The agent couldn't find its cgroup.")?;
    if rel == "/" || rel.is_empty() {
        return Err("The agent isn't running as its systemd service, so it has no cgroup of its own.".into());
    }
    let base = root.join(rel.trim_start_matches('/'));
    let available = std::fs::read_to_string(base.join("cgroup.controllers")).map_err(|e| format!("can't read the agent's cgroup: {e}"))?;
    let memory = available.split_whitespace().any(|c| c == "memory");
    let cpu = available.split_whitespace().any(|c| c == "cpu");
    let not_delegated = || "The agent's service can't manage its cgroup: reinstall the agent with install.sh, which adds Delegate=yes to its service.".to_string();
    // cgroup v2 only lets a group with no processes of its own hand controllers to its children: the agent (and
    // whatever is in its group) moves into a leaf first
    let leaf = base.join("agent");
    if !leaf.exists() {
        std::fs::create_dir(&leaf).map_err(|_| not_delegated())?;
    }
    let mut pids: Vec<String> = std::fs::read_to_string(base.join("cgroup.procs")).unwrap_or_default().split_whitespace().map(String::from).collect();
    if pids.is_empty() {
        pids.push(pid.to_string());
    }
    for p in pids {
        // one at a time: a process can be gone already
        if let Err(e) = std::fs::write(leaf.join("cgroup.procs"), &p) {
            if p == pid.to_string() {
                return Err(format!("{} ({e})", not_delegated()));
            }
        }
    }
    let wanted: Vec<&str> = [memory.then_some("+memory"), cpu.then_some("+cpu")].into_iter().flatten().collect();
    if wanted.is_empty() {
        return Err("The kernel offers neither the memory nor the cpu controller to the agent's service.".into());
    }
    std::fs::write(base.join("cgroup.subtree_control"), wanted.join(" ")).map_err(|e| format!("{} ({e})", not_delegated()))?;
    Ok(Groups { base, memory, cpu })
}

fn group_name(id: &str) -> String {
    format!("i-{id}")
}

impl Groups {
    /// Makes (or reuses) the instance's group and sets its limits. Returns its cgroup.procs, open for the new
    /// process to write itself into before it runs anything.
    pub fn prepare(&self, id: &str, limits: &Limits) -> std::io::Result<File> {
        let dir = self.base.join(group_name(id));
        if !dir.exists() {
            std::fs::create_dir(&dir)?;
        }
        if self.memory {
            let v = if limits.memory_mb > 0 { (limits.memory_mb * 1024 * 1024).to_string() } else { "max".into() };
            std::fs::write(dir.join("memory.max"), v)?;
        }
        if self.cpu {
            // quota per 100 ms period: 100 % of a thread is 100 000 µs
            let v = if limits.cpu_percent > 0 { format!("{} 100000", limits.cpu_percent as u64 * 1000) } else { "max 100000".into() };
            std::fs::write(dir.join("cpu.max"), v)?;
        }
        OpenOptions::new().write(true).open(dir.join("cgroup.procs"))
    }

    /// Removes an instance's group (it must be empty: the server has stopped).
    pub fn remove(&self, id: &str) {
        let _ = std::fs::remove_dir(self.base.join(group_name(id)));
    }

    /// How much memory the whole instance uses now (the server and everything it started).
    pub fn memory_now(&self, id: &str) -> Option<u64> {
        std::fs::read_to_string(self.base.join(group_name(id)).join("memory.current")).ok()?.trim().parse().ok()
    }
}

/// The groups, if limits work here.
pub fn groups() -> Option<&'static Groups> {
    GROUPS.get()?.as_ref().ok()
}

/// Opens the instance's group for a start. With limits set but no way to apply them, the start goes on and the
/// returned note says why they're not applied.
pub fn for_start(id: &str, limits: &Limits) -> (Option<File>, Option<String>) {
    let wants = limits.memory_mb > 0 || limits.cpu_percent > 0;
    let Some(g) = groups() else {
        let why = GROUPS.get().and_then(|r| r.as_ref().err().cloned()).unwrap_or_default();
        return (None, wants.then(|| format!("limits not applied: {why}")));
    };
    let mut note = None;
    if limits.memory_mb > 0 && !g.memory {
        note = Some("the memory limit isn't applied: this kernel has no memory controller".to_string());
    }
    if limits.cpu_percent > 0 && !g.cpu {
        note = Some("the CPU limit isn't applied: this kernel has no cpu controller".to_string());
    }
    match g.prepare(id, limits) {
        Ok(f) => (Some(f), note),
        Err(e) => (None, Some(format!("limits not applied: couldn't set up its cgroup ({e})"))),
    }
}

/// A description for the console: "limits: 4 GB memory, 2 CPU threads".
pub fn describe(l: &Limits) -> Option<String> {
    let mut parts = vec![];
    if l.memory_mb > 0 {
        parts.push(if l.memory_mb.is_multiple_of(1024) { format!("{} GB memory", l.memory_mb / 1024) } else { format!("{:.1} GB memory", l.memory_mb as f64 / 1024.0) });
    }
    if l.cpu_percent > 0 {
        let t = l.cpu_percent as f64 / 100.0;
        parts.push(format!("{} CPU thread{}", if t.fract() == 0.0 { format!("{t:.0}") } else { format!("{t:.1}") }, if t == 1.0 { "" } else { "s" }));
    }
    (!parts.is_empty()).then(|| format!("limits: {}", parts.join(", ")))
}

/// Checks limits before they're saved.
pub fn check(l: &Limits) -> anyhow::Result<()> {
    if l.memory_mb > 0 && l.memory_mb < 256 {
        anyhow::bail!("a memory limit under 256 MB leaves a game server no room to start");
    }
    let total_mb = crate::stats::mem_total() >> 20;
    if l.memory_mb > 0 && total_mb > 0 && l.memory_mb > total_mb {
        anyhow::bail!("the memory limit ({} MB) is more than the device has ({total_mb} MB)", l.memory_mb);
    }
    let threads = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1);
    if l.cpu_percent > 0 && (l.cpu_percent < 10 || l.cpu_percent > threads * 100) {
        anyhow::bail!("the CPU limit must be between 0.1 and {threads} threads");
    }
    Ok(())
}

/// Puts right a memory limit above what the device has. Up to 1.2.0 the manager was told 1024 times the device's
/// memory, so the limits set there came out as much too large ("16005 GB" for 16005 MB). One that still doesn't fit
/// (from a device with more memory) limited nothing, and goes. True when it changed.
pub fn repair(l: &mut Limits, total_mb: u64) -> bool {
    if total_mb == 0 || l.memory_mb <= total_mb {
        return false;
    }
    let meant = l.memory_mb / 1024;
    l.memory_mb = if (256..=total_mb).contains(&meant) { meant } else { 0 };
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repairs_limits_from_the_wrong_total() {
        let fixed = |mb: u64| {
            let mut l = Limits { memory_mb: mb, cpu_percent: 150 };
            let changed = repair(&mut l, 32009);
            assert_eq!(l.cpu_percent, 150);
            (l.memory_mb, changed)
        };
        assert_eq!(fixed(16005 * 1024), (16005, true));
        assert_eq!(fixed(16384), (16384, false));
        assert_eq!(fixed(0), (0, false));
        assert_eq!(fixed(65536), (0, true), "from a larger device: 64 MB isn't what was meant");
        assert_eq!(fixed(40000 * 1024), (0, true));
    }

    /// A fake cgroup v2 tree: the agent's service group with both controllers.
    fn fake(controllers: &str) -> (PathBuf, String) {
        let root = std::env::temp_dir().join(format!("sat-cg-{}-{}", std::process::id(), rand::random::<u32>()));
        let svc = root.join("system.slice/satellite-agent.service");
        std::fs::create_dir_all(&svc).unwrap();
        std::fs::write(root.join("cgroup.controllers"), "cpu memory io").unwrap();
        std::fs::write(svc.join("cgroup.controllers"), controllers).unwrap();
        std::fs::write(svc.join("cgroup.procs"), "4242\n").unwrap();
        (root, "0::/system.slice/satellite-agent.service\n".into())
    }

    #[test]
    fn sets_up_and_writes_limits() {
        let (root, pc) = fake("cpu memory");
        let g = setup(&root, &pc, 4242).unwrap();
        let svc = root.join("system.slice/satellite-agent.service");
        assert_eq!(std::fs::read_to_string(svc.join("agent/cgroup.procs")).unwrap(), "4242", "the agent moved into its leaf");
        assert_eq!(std::fs::read_to_string(svc.join("cgroup.subtree_control")).unwrap(), "+memory +cpu");
        // a real kernel makes these files; here they're plain files
        std::fs::create_dir_all(svc.join("i-main")).unwrap();
        std::fs::write(svc.join("i-main/cgroup.procs"), "").unwrap();
        g.prepare("main", &Limits { memory_mb: 4096, cpu_percent: 250 }).unwrap();
        assert_eq!(std::fs::read_to_string(svc.join("i-main/memory.max")).unwrap(), (4096u64 << 20).to_string());
        assert_eq!(std::fs::read_to_string(svc.join("i-main/cpu.max")).unwrap(), "250000 100000");
        g.prepare("main", &Limits::default()).unwrap();
        assert_eq!(std::fs::read_to_string(svc.join("i-main/memory.max")).unwrap(), "max");
        assert_eq!(std::fs::read_to_string(svc.join("i-main/cpu.max")).unwrap(), "max 100000");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn says_why_not() {
        let (root, _) = fake("cpu");
        let g = setup(&root, "0::/system.slice/satellite-agent.service", 4242).unwrap();
        assert!(!g.memory && g.cpu);
        assert!(why_missing(&g).unwrap().contains("cmdline.txt"));
        assert!(setup(&root, "0::/\n", 1).unwrap_err().contains("systemd service"));
        let v1 = std::env::temp_dir().join(format!("sat-cg-v1-{}", std::process::id()));
        std::fs::create_dir_all(&v1).unwrap();
        assert!(setup(&v1, "0::/x", 1).unwrap_err().contains("v1"));
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::remove_dir_all(&v1).unwrap();
    }

    #[test]
    fn describes_and_checks() {
        assert_eq!(describe(&Limits { memory_mb: 6144, cpu_percent: 200 }).unwrap(), "limits: 6 GB memory, 2 CPU threads");
        assert_eq!(describe(&Limits { memory_mb: 1536, cpu_percent: 150 }).unwrap(), "limits: 1.5 GB memory, 1.5 CPU threads");
        assert!(describe(&Limits::default()).is_none());
        assert!(check(&Limits { memory_mb: 100, cpu_percent: 0 }).is_err());
        assert!(check(&Limits { memory_mb: 0, cpu_percent: 5 }).is_err());
        assert!(check(&Limits { memory_mb: 0, cpu_percent: 100 }).is_ok());
    }
}
