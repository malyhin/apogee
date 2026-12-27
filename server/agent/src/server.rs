//! Runs one instance's game server: starts it on a pseudo-terminal, keeps its console (the last 256 KB, plus a live
//! feed for every attached manager), stops it gracefully, and restarts it after a crash. Its settings can change at
//! any time; folder, command and ports apply at the next start.

use crate::games;
use crate::pty::{self, Pty};
use crate::state::{now, ServerOptions, State};
use nix::sys::signal::Signal;
use crate::sandbox::Ended;
use satellite_proto::{InstanceSpec, Isolation, ServerState, ServerStatus};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, oneshot, watch};

const CONSOLE_KEEP: usize = 256 * 1024;
const CRASH_WINDOW_SECS: u64 = 600;
const MAX_CRASHES: usize = 5;
/// How long a server gets to save and stop before it's killed.
pub const STOP_TIMEOUT_SECS: u64 = 90;

pub struct Server {
    pub id: String,
    spec: Mutex<InstanceSpec>,
    state: Arc<State>,
    inner: Mutex<Inner>,
    /// While set, the server can't start (its folder is being copied or sent): why.
    busy: Arc<Mutex<Option<String>>>,
    /// Set while an update is looked for before a start; sending on it (or dropping it) cancels that start.
    prep: Mutex<Option<oneshot::Sender<()>>>,
    console: Mutex<VecDeque<u8>>,
    /// Live console output.
    pub output: broadcast::Sender<Arc<Vec<u8>>>,
    /// Every status change.
    pub status_tx: watch::Sender<ServerStatus>,
}

/// How a running server gets signals.
enum Control {
    /// The process group it leads.
    Group(u32),
    /// Through the service that runs its sandbox.
    Sandbox(std::os::unix::net::UnixStream),
}

impl Control {
    fn signal(&self, sig: Signal) {
        match self {
            Control::Group(pid) => pty::signal_group(*pid, sig),
            Control::Sandbox(c) => crate::sandbox::signal(c, sig),
        }
    }
}

struct Inner {
    pty: Option<Arc<Pty>>,
    pid: Option<u32>,
    control: Option<Arc<Control>>,
    /// The console's size as the manager last showed it. A (re)started server gets this size, so a status line
    /// drawn for the console's width doesn't wrap and repeat.
    size: (u16, u16),
    stop_requested: bool,
    crashes: VecDeque<u64>,
    generation: u64,
}

impl Server {
    pub fn new(spec: InstanceSpec, state: Arc<State>) -> Arc<Server> {
        let status = ServerStatus { instance: spec.id.clone(), state: ServerState::Stopped, pid: None, since_unix: now(), last_exit: None, autostart: spec.autostart, restart_on_crash: spec.restart_on_crash };
        let (output, _) = broadcast::channel(256);
        let (status_tx, _) = watch::channel(status);
        Arc::new(Server {
            id: spec.id.clone(),
            spec: Mutex::new(spec),
            state,
            inner: Mutex::new(Inner { pty: None, pid: None, control: None, size: (160, 48), stop_requested: false, crashes: VecDeque::new(), generation: 0 }),
            busy: Arc::new(Mutex::new(None)),
            prep: Mutex::new(None),
            console: Mutex::new(VecDeque::new()),
            output,
            status_tx,
        })
    }

    /// Keeps the server from starting while its folder is copied or sent; released when the guard is dropped.
    pub fn hold(&self, why: &str) -> anyhow::Result<Hold> {
        let mut b = self.busy.lock().unwrap();
        if let Some(w) = b.as_ref() {
            anyhow::bail!("{} is {w}", self.name());
        }
        *b = Some(why.to_string());
        Ok(Hold(self.busy.clone()))
    }

    /// The instance's settings, with the current switches.
    pub fn spec(&self) -> InstanceSpec {
        let mut s = self.spec.lock().unwrap().clone();
        let st = self.status();
        s.autostart = st.autostart;
        s.restart_on_crash = st.restart_on_crash;
        s
    }

    /// New settings (the id stays). The switches take effect now; the rest at the next start.
    pub fn set_spec(&self, mut spec: InstanceSpec) {
        spec.id = self.id.clone();
        self.status_tx.send_modify(|s| {
            s.autostart = spec.autostart;
            s.restart_on_crash = spec.restart_on_crash;
        });
        *self.spec.lock().unwrap() = spec;
    }

    pub fn name(&self) -> String {
        self.spec.lock().unwrap().name.clone()
    }

    pub fn dir(&self) -> std::path::PathBuf {
        self.spec.lock().unwrap().dir.clone().into()
    }

    pub fn rcon_port(&self) -> Option<u16> {
        games::rcon_port(&self.spec.lock().unwrap())
    }

    pub fn status(&self) -> ServerStatus {
        self.status_tx.borrow().clone()
    }

    fn set_state(&self, st: ServerState, pid: Option<u32>, last_exit: Option<String>) {
        self.status_tx.send_modify(|s| {
            s.state = st;
            s.pid = pid;
            s.since_unix = now();
            if last_exit.is_some() {
                s.last_exit = last_exit;
            }
        });
        crate::instances::notify(self.status());
    }

    pub fn options(&self) -> ServerOptions {
        let s = self.status();
        ServerOptions { autostart: s.autostart, restart_on_crash: s.restart_on_crash }
    }

    pub fn set_options(&self, autostart: Option<bool>, restart_on_crash: Option<bool>) -> anyhow::Result<()> {
        self.status_tx.send_modify(|s| {
            if let Some(a) = autostart {
                s.autostart = a;
            }
            if let Some(r) = restart_on_crash {
                s.restart_on_crash = r;
            }
        });
        crate::instances::notify(self.status());
        crate::instances::reg().save()
    }

    /// Adds a line of the agent's own to the console, so the manager sees what happened.
    pub fn note(&self, text: &str) {
        let line = format!("\r\n\x1b[2m[satellite] {text}\x1b[0m\r\n").into_bytes();
        self.push_output(line);
    }

    fn push_output(&self, data: Vec<u8>) {
        // kept on disk too, for the console logs
        crate::logs::write(&self.id, &data);
        {
            let mut c = self.console.lock().unwrap();
            c.extend(data.iter());
            let excess = c.len().saturating_sub(CONSOLE_KEEP);
            c.drain(..excess);
        }
        let _ = self.output.send(Arc::new(data));
    }

    pub fn backlog(&self) -> Vec<u8> {
        self.console.lock().unwrap().iter().copied().collect()
    }

    pub async fn input(&self, data: &[u8]) {
        let pty = self.inner.lock().unwrap().pty.clone();
        if let Some(p) = pty {
            let _ = p.write_all(data).await;
        }
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        if cols == 0 || rows == 0 {
            return;
        }
        let mut i = self.inner.lock().unwrap();
        i.size = (cols, rows);
        if let Some(p) = &i.pty {
            p.resize(cols, rows);
        }
    }

    /// Starts it; with "update on start", once Steam was asked for an update (and it's installed). That part goes on
    /// in the background: the state is Starting, without a pid.
    pub fn start(self: &Arc<Self>) -> anyhow::Result<()> {
        let spec = self.spec();
        if self.preparing() {
            anyhow::bail!("{} is starting already", spec.name);
        }
        if !spec.update_on_start || spec.game != games::RUST {
            return self.launch();
        }
        // what would keep it from starting is said now, not after a download
        if self.pid().is_some() {
            anyhow::bail!("{} is already running", spec.name);
        }
        crate::instances::reg().check_ports_free(&spec)?;
        let hold = self.hold("being checked for updates")?;
        let (tx, cancelled) = oneshot::channel();
        *self.prep.lock().unwrap() = Some(tx);
        self.set_state(ServerState::Starting, None, None);
        let me = self.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = crate::game::update_before_start(&me) => {}
                _ = cancelled => {}
            }
            drop(hold);
            // stop() takes it: then this start is off
            if me.prep.lock().unwrap().take().is_none() {
                me.note("not started: stopped while looking for an update");
                me.set_state(ServerState::Stopped, None, Some("stopped before it started".into()));
                return;
            }
            if let Err(e) = me.launch() {
                me.note(&format!("couldn't start: {e}"));
                me.set_state(ServerState::Stopped, None, Some(format!("couldn't start: {e}")));
                crate::alerts::raise("not_back", Some(&me.id), &format!("{} didn't start: {e}", me.name()));
            }
        });
        Ok(())
    }

    /// Whether a start is under way: an update looked for before it, or its sandbox being made.
    pub fn preparing(&self) -> bool {
        self.prep.lock().unwrap().is_some()
    }

    /// Gives up a start that's under way. Returns whether there was one.
    fn cancel_start(&self) -> bool {
        self.prep.lock().unwrap().take().map(|tx| tx.send(())).is_some()
    }

    /// Starts it as it is, without looking for updates.
    pub fn launch(self: &Arc<Self>) -> anyhow::Result<()> {
        let spec = self.spec.lock().unwrap().clone();
        if spec.command.is_empty() {
            anyhow::bail!("{} has no command to start", spec.name);
        }
        if let Some(w) = self.busy.lock().unwrap().as_ref() {
            anyhow::bail!("{} is {w}: it can start when that's done", spec.name);
        }
        // refused before anything runs: two servers can't share a port
        crate::instances::reg().check_ports_free(&spec)?;
        // the agent runs as root in full-system mode: the server runs as its own user, never root
        let run_as = match (spec.run_as.as_str(), pty::is_root()) {
            ("" | "root", true) => anyhow::bail!("{} has no user to run as (it must not run as root)", spec.name),
            (u, true) => Some(pty::lookup_user(u)?),
            _ => None,
        };
        if let Some(port) = games::port_of(&spec, "game").filter(|_| games::is_rust(&spec.game) && self.pid().is_none()) {
            let dir = std::path::Path::new(&spec.dir);
            match crate::mods::owner(self).and_then(|ids| crate::own::as_user(ids, || crate::setup::use_instance_ports(dir, port))) {
                Ok(Some(l)) => self.note(&l),
                Ok(None) => {}
                Err(e) => self.note(&format!("couldn't check that start.sh uses the instance's ports: {e}")),
            }
        }
        if self.pid().is_some() || self.preparing() {
            anyhow::bail!("{} is already running", spec.name);
        }
        if games::is_rust(&spec.game) {
            crate::setup::runs_here(std::path::Path::new(&spec.dir))?;
        }
        // with Carbon, when it's installed and on
        let (command, modded) = crate::mods::launch(&spec);
        let ports = games::extra_args(&spec);
        let args = [&games::own_args(&command[1..], &ports)[..], &ports[..]].concat();
        let mut env = games::port_env(&spec);
        if let Some(port) = games::rcon_port(&spec) {
            // The game's remote console only listens on this machine, with a password only the agent knows.
            env.extend([("FERRITE_RCON_IP", "127.0.0.1".into()), ("FERRITE_RCON_PORT", port.to_string()), ("FERRITE_RCON_PASSWORD", self.state.rcon_secret()?)].map(|(k, v)| (k.to_string(), v)));
        }
        let (cols, rows) = self.inner.lock().unwrap().size;
        if spec.isolation == Isolation::Sandbox {
            let command = [&command[..1], &args[..]].concat();
            let s = crate::sandbox::Start {
                id: self.id.clone(),
                dir: std::path::Path::new(&spec.dir).canonicalize()?.to_string_lossy().into(),
                run_as: spec.run_as.clone(),
                command: crate::sandbox::command_inside(&command, &spec.dir),
                env,
                limits: spec.limits,
                network: spec.network.clone(),
            };
            return self.launch_sandboxed(spec, modded, s, (cols, rows));
        }
        let mut cmd = tokio::process::Command::new(&command[0]);
        cmd.args(args).current_dir(&spec.dir).envs(env);
        // its own cgroup, with its limits (where the device supports them)
        let (cgroup, limits_note) = crate::limits::for_start(&self.id, &spec.limits);
        let (p, mut child) = pty::spawn(cmd, cols, rows, run_as.as_ref(), cgroup).map_err(|e| anyhow::anyhow!("couldn't start {:?} in {}: {e}", spec.command, spec.dir))?;
        let pid = child.id().unwrap_or(0);
        let ended = async move {
            match child.wait().await {
                Ok(s) => Ended { code: s.code(), signal: std::os::unix::process::ExitStatusExt::signal(&s), note: None },
                Err(e) => Ended { note: Some(format!("lost track of it: {e}")), ..Default::default() },
            }
        };
        self.launched(&spec, modded, p, (pid, Control::Group(pid)), ended, limits_note);
        Ok(())
    }

    /// Has the root service start it in a sandbox. That can take seconds (its network, a slow disk), so it goes on in
    /// the background: the state is Starting, without a pid.
    fn launch_sandboxed(self: &Arc<Self>, spec: InstanceSpec, modded: bool, s: crate::sandbox::Start, (cols, rows): (u16, u16)) -> anyhow::Result<()> {
        let hold = self.hold("starting")?;
        let (tx, cancelled) = oneshot::channel();
        *self.prep.lock().unwrap() = Some(tx);
        self.set_state(ServerState::Starting, None, None);
        let me = self.clone();
        tokio::spawn(async move {
            let start = async {
                let (p, tty) = pty::open(cols, rows)?;
                let running = tokio::task::spawn_blocking(move || crate::sandbox::start(s, tty)).await??;
                let control = running.control()?;
                Ok::<_, anyhow::Error>((p, running, control))
            };
            let r = tokio::select! {
                r = start => Some(r),
                // (given up: when it does start after this, its connection is gone and the service stops it)
                _ = cancelled => None,
            };
            drop(hold);
            let given_up = me.prep.lock().unwrap().take().is_none();
            match r {
                Some(Ok((p, running, control))) if !given_up => {
                    let pid = running.pid;
                    let ended = running.ended();
                    me.launched(&spec, modded, p, (pid, Control::Sandbox(control)), async move { ended.await.unwrap_or_default() }, None);
                }
                Some(Err(e)) => {
                    me.note(&format!("couldn't start: {e}"));
                    me.set_state(ServerState::Stopped, None, Some(format!("couldn't start: {e}")));
                    crate::alerts::raise("not_back", Some(&me.id), &format!("{} didn't start: {e}", me.name()));
                }
                _ => {
                    me.note("not started: stopped while its sandbox was made");
                    me.set_state(ServerState::Stopped, None, Some("stopped before it started".into()));
                }
            }
        });
        Ok(())
    }

    /// It runs: keeps its console and its state, until `ended`.
    fn launched(self: &Arc<Self>, spec: &InstanceSpec, modded: bool, p: Pty, (pid, control): (u32, Control), ended: impl std::future::Future<Output = Ended> + Send + 'static, limits_note: Option<String>) {
        let p = Arc::new(p);
        let mut inner = self.inner.lock().unwrap();
        inner.pty = Some(p.clone());
        inner.pid = Some(pid);
        inner.control = Some(Arc::new(control));
        inner.stop_requested = false;
        inner.generation += 1;
        let gen = inner.generation;
        drop(inner);
        let ready_line = spec.ready_line.clone().filter(|l| !l.is_empty());
        let ready_now = ready_line.is_none();
        self.set_state(if ready_now { ServerState::Running } else { ServerState::Starting }, Some(pid), None);
        let ports = spec.ports.iter().map(|p| format!("{} {}", p.name, p.port)).collect::<Vec<_>>().join(", ");
        let place = match (spec.isolation, spec.network.address.as_str()) {
            (Isolation::Process, _) => String::new(),
            (_, "") => " in a sandbox".into(),
            (_, a) => format!(" in a sandbox at {a}"),
        };
        self.note(&format!("started {}{}{place} (pid {pid}){}", spec.name, if modded { " with Carbon" } else { "" }, if ports.is_empty() { String::new() } else { format!(", ports: {ports}") }));
        let limited = spec.isolation == Isolation::Sandbox || crate::limits::groups().is_some();
        if let Some(l) = limits_note.or_else(|| crate::limits::describe(&spec.limits).filter(|_| limited)) {
            self.note(&l);
        }

        // console reader
        let me = self.clone();
        let reader = p.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 16 * 1024];
            let mut tail = String::new();
            let mut ready = ready_now;
            loop {
                match reader.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if !ready {
                            tail.push_str(&String::from_utf8_lossy(&buf[..n]));
                            if let Some(line) = &ready_line {
                                if tail.contains(line.as_str()) {
                                    ready = true;
                                    if me.status().state == ServerState::Starting {
                                        me.set_state(ServerState::Running, Some(pid), None);
                                    }
                                }
                            }
                            let keep = tail.len().saturating_sub(4096);
                            if keep > 0 {
                                let cut = (keep..tail.len()).find(|i| tail.is_char_boundary(*i)).unwrap_or(tail.len());
                                tail.drain(..cut);
                            }
                        }
                        me.push_output(buf[..n].to_vec());
                    }
                }
            }
        });

        // exit watcher
        let me = self.clone();
        tokio::spawn(async move {
            let end = ended.await;
            let desc = match &end {
                Ended { note: Some(n), .. } => n.clone(),
                Ended { code: Some(c), .. } => format!("exit code {c}"),
                Ended { signal: Some(sig), .. } => format!("killed by signal {sig}"),
                _ => "exited".into(),
            };
            let clean = end.code == Some(0) && end.note.is_none();
            let (requested, crashes) = {
                let mut i = me.inner.lock().unwrap();
                if i.generation != gen {
                    return;
                }
                i.pty = None;
                i.pid = None;
                i.control = None;
                let t = now();
                if !i.stop_requested && !clean {
                    i.crashes.push_back(t);
                }
                while i.crashes.front().is_some_and(|c| t - c > CRASH_WINDOW_SECS) {
                    i.crashes.pop_front();
                }
                (i.stop_requested, i.crashes.len())
            };
            me.note(&format!("{} stopped: {desc}", me.name()));
            if requested || clean {
                me.set_state(ServerState::Stopped, None, Some(desc));
                me.state.audit(&format!("instance {}", me.id), "stopped");
                return;
            }
            me.set_state(ServerState::Crashed, None, Some(desc.clone()));
            crate::alerts::raise("crash", Some(&me.id), &format!("{} crashed ({desc}).", me.name()));
            me.state.audit(&format!("instance {}", me.id), &format!("crashed: {desc}"));
            if me.status().restart_on_crash {
                if crashes >= MAX_CRASHES {
                    me.note(&format!("crashed {crashes} times in 10 minutes: not restarting again until started by hand"));
                    crate::alerts::raise("not_back", Some(&me.id), &format!("{} crashed {crashes} times in 10 minutes and won't be restarted again until someone starts it.", me.name()));
                    return;
                }
                me.note("restarting in 10 seconds (restart after crash is on)");
                tokio::time::sleep(Duration::from_secs(10)).await;
                if me.status().state == ServerState::Crashed {
                    // back up quickly: updates wait for an ordinary start
                    if let Err(e) = me.launch() {
                        me.note(&format!("restart failed: {e}"));
                    }
                }
            }
        });
        self.state.audit(&format!("instance {}", self.id), "started");
    }

    /// Asks the server to stop (SIGTERM to its process group: Rust saves and quits), and kills it if it hasn't
    /// stopped within stop_timeout_secs.
    pub fn stop(self: &Arc<Self>) -> anyhow::Result<()> {
        if self.cancel_start() {
            return Ok(());
        }
        let (pid, gen, control) = {
            let mut i = self.inner.lock().unwrap();
            let (Some(pid), Some(control)) = (i.pid, i.control.clone()) else { anyhow::bail!("{} isn't running", self.name()) };
            i.stop_requested = true;
            (pid, i.generation, control)
        };
        self.set_state(ServerState::Stopping, Some(pid), None);
        self.note("stopping (saving first)");
        control.signal(Signal::SIGTERM);
        let me = self.clone();
        let timeout = STOP_TIMEOUT_SECS;
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(timeout)).await;
            let still = {
                let i = me.inner.lock().unwrap();
                i.generation == gen && i.pid.is_some()
            };
            if still {
                me.note(&format!("still running after {timeout} s: killing it"));
                control.signal(Signal::SIGKILL);
            }
        });
        Ok(())
    }

    pub fn kill(&self) -> anyhow::Result<()> {
        if self.cancel_start() {
            return Ok(());
        }
        let mut i = self.inner.lock().unwrap();
        let Some(control) = i.control.clone() else { anyhow::bail!("{} isn't running", self.name()) };
        i.stop_requested = true;
        drop(i);
        self.note("killed (not saved)");
        control.signal(Signal::SIGKILL);
        Ok(())
    }

    /// Waits until the server isn't running (or the timeout passes).
    pub async fn wait_stopped(&self, timeout: Duration) -> bool {
        let mut rx = self.status_tx.subscribe();
        let done = |s: &ServerStatus| matches!(s.state, ServerState::Stopped | ServerState::Crashed);
        tokio::time::timeout(timeout, async {
            loop {
                if done(&rx.borrow_and_update()) {
                    return;
                }
                if rx.changed().await.is_err() {
                    return;
                }
            }
        })
        .await
        .is_ok()
    }

    pub fn restart(self: &Arc<Self>) -> anyhow::Result<()> {
        if self.inner.lock().unwrap().pid.is_none() {
            return self.start();
        }
        self.stop()?;
        let me = self.clone();
        tokio::spawn(async move {
            if me.wait_stopped(Duration::from_secs(STOP_TIMEOUT_SECS + 15)).await {
                if let Err(e) = me.start() {
                    me.note(&format!("restart failed: {e}"));
                }
            }
        });
        Ok(())
    }

    pub fn pid(&self) -> Option<u32> {
        self.inner.lock().unwrap().pid
    }
}

/// See `Server::hold`.
pub struct Hold(Arc<Mutex<Option<String>>>);

impl Drop for Hold {
    fn drop(&mut self) {
        *self.0.lock().unwrap() = None;
    }
}
