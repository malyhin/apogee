//! The device's instances: each one a game server with its own folder, ports, console and switches. They're kept in
//! instances.json in the agent's state folder (writable in both modes), together with the folder new instances
//! go in. The first time, the server from the agent's settings (before instances existed) becomes the first one.

use crate::games;
use crate::server::Server;
use crate::state::State;
use satellite_proto::{InstanceSpec, Isolation, Port, ServerStatus};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};
use tokio::sync::broadcast;

/// What managers hear about: a status change, or the list changing.
#[derive(Clone, Debug)]
pub enum Change {
    Status(ServerStatus),
    List,
}

#[derive(Serialize, Deserialize, Default)]
struct Saved {
    /// Where new instances go by default; in server-only mode, the only folder the manager can reach.
    root: PathBuf,
    instances: Vec<InstanceSpec>,
}

pub struct Registry {
    state: Arc<State>,
    root: RwLock<PathBuf>,
    list: RwLock<Vec<Arc<Server>>>,
    pub changes: broadcast::Sender<Change>,
}

static REG: OnceLock<Arc<Registry>> = OnceLock::new();

/// The registry (set up once at start).
pub fn reg() -> &'static Arc<Registry> {
    REG.get().expect("instances not loaded")
}

/// Tells managers about a status change (no-op before the registry exists, as in tests).
pub fn notify(st: ServerStatus) {
    if let Some(r) = REG.get() {
        let _ = r.changes.send(Change::Status(st));
    }
}

/// The RCON password (the same for every instance; it never leaves the device).
/// Writes to the audit log from work no connection asked for (schedules).
pub fn audit(who: &str, what: &str) {
    if let Some(r) = REG.get() {
        r.state.audit(who, what);
    }
}

pub fn reg_secret() -> Option<String> {
    REG.get().and_then(|r| r.state.rcon_secret().ok())
}

/// An identity as the agent accepts it: 1 to 40 lowercase letters, digits and dashes, starting with a letter or
/// digit. It names the instance's folder, logs and cgroup.
pub fn check_identity(id: &str) -> anyhow::Result<()> {
    let ok = !id.is_empty() && id.len() <= 40 && !id.starts_with('-') && !id.ends_with('-') && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !ok {
        anyhow::bail!("an identity is 1 to 40 lowercase letters, digits and dashes (not at the start or end): {id:?} isn't");
    }
    Ok(())
}

/// Letters, digits and dashes from a name: "Rust (main)" → "rust-main".
pub fn slug(name: &str) -> String {
    let mut s = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c);
        } else if !s.ends_with('-') && !s.is_empty() {
            s.push('-');
        }
    }
    let s = s.trim_end_matches('-').chars().take(40).collect::<String>();
    if s.is_empty() {
        "server".into()
    } else {
        s
    }
}

impl Registry {
    /// Loads instances.json; the first time, the server from the agent's settings becomes the first instance.
    pub fn load(state: Arc<State>, legacy: Option<&crate::config::ServerConfig>) -> anyhow::Result<Arc<Registry>> {
        let path = state.dir.join("instances.json");
        let mut saved: Saved = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?,
            Err(_) => match legacy {
                Some(c) => Saved { root: c.dir.parent().map(Path::to_path_buf).unwrap_or_else(|| c.dir.clone()), instances: vec![from_legacy(c, &state)] },
                None => Saved::default(),
            },
        };
        let total_mb = crate::stats::mem_total() >> 20;
        let mut repaired = false;
        for s in &mut saved.instances {
            if crate::limits::repair(&mut s.limits, total_mb) {
                repaired = true;
                eprintln!("{}: its memory limit was above what the device has; it's {} now", s.id, if s.limits.memory_mb > 0 { format!("{} MB", s.limits.memory_mb) } else { "off".into() });
            }
        }
        let (changes, _) = broadcast::channel(256);
        let r = Arc::new(Registry {
            state: state.clone(),
            root: RwLock::new(saved.root),
            list: RwLock::new(saved.instances.into_iter().map(|s| Server::new(s, state.clone())).collect()),
            changes,
        });
        let _ = REG.set(r.clone());
        if repaired || !path.exists() && !r.list.read().unwrap().is_empty() {
            r.save()?;
        }
        Ok(r)
    }

    pub fn all(&self) -> Vec<Arc<Server>> {
        self.list.read().unwrap().clone()
    }

    /// An instance by id; an empty id means the first one (what older managers and scripts ask for).
    pub fn get(&self, id: &str) -> anyhow::Result<Arc<Server>> {
        let l = self.list.read().unwrap();
        let found = if id.is_empty() { l.first() } else { l.iter().find(|s| s.id == id) };
        found.cloned().ok_or_else(|| if id.is_empty() { anyhow::anyhow!("there's no instance on this device yet") } else { anyhow::anyhow!("no instance {id}") })
    }

    pub fn root(&self) -> PathBuf {
        self.root.read().unwrap().clone()
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let saved = Saved { root: self.root(), instances: self.all().iter().map(|s| s.spec()).collect() };
        let p = self.state.dir.join("instances.json");
        satellite_proto::identity::write_private(&p, &serde_json::to_vec_pretty(&saved)?)
    }

    fn changed(&self) {
        let _ = self.changes.send(Change::List);
    }

    /// Checks a new or changed instance: a known game, a command, sane ports, a user that isn't root.
    fn check(spec: &InstanceSpec) -> anyhow::Result<()> {
        if spec.name.trim().is_empty() {
            anyhow::bail!("an instance needs a name");
        }
        if !games::known(&spec.game) {
            anyhow::bail!("unknown game {:?}", spec.game);
        }
        if let Some(a) = games::required_arch(&spec.game) {
            if a != std::env::consts::ARCH {
                anyhow::bail!("{} runs on {a}; this device is {}", spec.game, std::env::consts::ARCH);
            }
        }
        if spec.command.is_empty() {
            anyhow::bail!("an instance needs a command to start it");
        }
        if crate::pty::is_root() {
            if spec.run_as.is_empty() || spec.run_as == "root" {
                anyhow::bail!("choose the user it runs as (never root)");
            }
            crate::pty::lookup_user(&spec.run_as)?;
        }
        if !Path::new(&spec.dir).is_dir() {
            anyhow::bail!("no folder {}", spec.dir);
        }
        crate::limits::check(&spec.limits)?;
        crate::sandbox::check(spec)?;
        games::check_ports(&spec.ports)
    }

    /// Refuses a sandbox whose folder has another instance's in it, and an address another instance has.
    fn check_apart(id: &str, spec: &InstanceSpec, all: &[Arc<Server>]) -> anyhow::Result<()> {
        if spec.isolation == Isolation::Process {
            return Ok(());
        }
        let ip = |s: &InstanceSpec| crate::sandbox::own_network(s).then(|| crate::sandbox::parse_address(&s.network.address).ok().map(|a| (a.0, s.network.vlan))).flatten();
        for o in all.iter().filter(|o| o.id != id) {
            let other = o.spec();
            if Path::new(&other.dir).starts_with(&spec.dir) {
                anyhow::bail!("the folder of {} is inside {}, so a sandbox there would reach it", other.name, spec.dir);
            }
            if ip(spec).is_some() && ip(spec) == ip(&other) {
                anyhow::bail!("{} is the address of {} already", spec.network.address, other.name);
            }
        }
        Ok(())
    }

    /// Adds an instance for a folder that's ready. Its id comes from its name.
    pub fn create(&self, mut spec: InstanceSpec) -> anyhow::Result<InstanceSpec> {
        spec.name = spec.name.trim().chars().take(64).collect();
        if spec.ready_line.is_none() {
            spec.ready_line = games::ready_line(&spec.game);
        }
        if !crate::pty::is_root() {
            // server-only mode: everything runs as the agent's own user
            spec.run_as = nix::unistd::User::from_uid(nix::unistd::geteuid()).ok().flatten().map(|u| u.name).unwrap_or_default();
        }
        Self::check(&spec)?;
        if spec.game == games::RUST && spec.branch.is_empty() {
            // a server that's there already stays on the branch it was installed from
            spec.branch = crate::steam::installed(Path::new(&spec.dir)).map(|x| x.1).filter(|b| b != "public").unwrap_or_default();
        }
        let mut l = self.list.write().unwrap();
        if let Some(o) = l.iter().find(|s| Path::new(&s.spec().dir) == Path::new(&spec.dir)) {
            anyhow::bail!("{} is already the folder of {}", spec.dir, o.name());
        }
        Self::check_apart("", &spec, &l)?;
        if spec.id.is_empty() {
            // none chosen: from the name, numbered if taken
            let base = slug(&spec.name);
            let mut id = base.clone();
            let mut n = 2;
            while l.iter().any(|s| s.id == id) {
                id = format!("{base}-{n}");
                n += 1;
            }
            spec.id = id;
        } else {
            check_identity(&spec.id)?;
            if let Some(o) = l.iter().find(|s| s.id == spec.id) {
                anyhow::bail!("the identity {} is taken on this device (by {})", spec.id, o.name());
            }
        }
        l.push(Server::new(spec.clone(), self.state.clone()));
        drop(l);
        self.save()?;
        self.changed();
        Ok(spec)
    }

    /// New settings for an instance; folder, command and ports apply at its next start.
    pub fn update(&self, id: &str, mut spec: InstanceSpec) -> anyhow::Result<InstanceSpec> {
        let s = self.get(id)?;
        spec.id = s.id.clone();
        spec.name = spec.name.trim().chars().take(64).collect();
        if !crate::pty::is_root() {
            spec.run_as = s.spec().run_as;
        }
        Self::check(&spec)?;
        Self::check_apart(&s.id, &spec, &self.all())?;
        let old = s.spec();
        if (old.isolation, &old.network) != (spec.isolation, &spec.network) && (s.pid().is_some() || s.preparing()) {
            anyhow::bail!("stop {} first: its sandbox and its address change only while it's stopped", s.name());
        }
        s.set_spec(spec);
        self.save()?;
        self.changed();
        Ok(s.spec())
    }

    /// Whether an identity is free here (for a transfer, checked before anything is sent).
    pub fn identity_free(&self, id: &str) -> anyhow::Result<()> {
        check_identity(id)?;
        if let Ok(o) = self.get(id) {
            if o.id == id {
                anyhow::bail!("the identity {id} is taken on this device (by {})", o.name());
            }
        }
        Ok(())
    }

    /// A new identity for a stopped instance. With `rename_folder`, its folder is renamed to it (in the same
    /// place). Its console logs move along; its stats history keeps the old name for the time before.
    pub fn rename(&self, id: &str, new_id: &str, rename_folder: bool) -> anyhow::Result<InstanceSpec> {
        check_identity(new_id)?;
        let s = self.get(id)?;
        if s.id == new_id && !rename_folder {
            return Ok(s.spec());
        }
        if s.pid().is_some() {
            anyhow::bail!("stop {} first: its identity changes only while it's stopped", s.name());
        }
        let _hold = s.hold("being renamed")?;
        let mut spec = s.spec();
        if s.id != new_id && self.list.read().unwrap().iter().any(|o| o.id == new_id) {
            anyhow::bail!("the identity {new_id} is taken on this device");
        }
        if rename_folder {
            let from = PathBuf::from(&spec.dir);
            let to = from.parent().ok_or_else(|| anyhow::anyhow!("its folder has no parent"))?.join(new_id);
            if to != from {
                if to.exists() {
                    anyhow::bail!("{} already exists: choose another identity, or keep the folder's name", to.display());
                }
                let real = from.canonicalize()?;
                crate::own::rename(&real, &real.with_file_name(new_id)).map_err(|e| anyhow::anyhow!("couldn't rename {} to {}: {e}", from.display(), to.display()))?;
                spec.dir = to.to_string_lossy().into();
            }
        }
        let old = s.id.clone();
        spec.id = new_id.to_string();
        {
            let mut l = self.list.write().unwrap();
            if let Some(slot) = l.iter_mut().find(|x| x.id == old) {
                *slot = Server::new(spec.clone(), self.state.clone());
            }
        }
        self.save()?;
        if old != new_id {
            crate::history::rename_instance(&old, new_id);
            crate::backups::rename_instance(&old, new_id);
            crate::schedule::instance_renamed(&old, Some(new_id));
            if let Some(g) = crate::limits::groups() {
                g.remove(&old);
            }
        }
        self.changed();
        Ok(spec)
    }

    pub fn remove(&self, id: &str) -> anyhow::Result<InstanceSpec> {
        let s = self.get(id)?;
        if s.pid().is_some() || s.preparing() {
            anyhow::bail!("stop {} first", s.name());
        }
        self.list.write().unwrap().retain(|x| x.id != s.id);
        self.save()?;
        self.changed();
        if let Some(g) = crate::limits::groups() {
            g.remove(&s.id);
        }
        crate::history::forget_instance(&s.id);
        crate::schedule::instance_renamed(&s.id, None);
        Ok(s.spec())
    }

    /// Refuses ports another running instance uses, or something else on the device listens on.
    /// (Not for one with an address of its own: there all ports are its own.)
    pub fn check_ports_free(&self, spec: &InstanceSpec) -> anyhow::Result<()> {
        let ports = &spec.ports;
        if crate::sandbox::own_network(spec) {
            return Ok(());
        }
        for other in self.all() {
            if other.id == spec.id || other.pid().is_none() || crate::sandbox::own_network(&other.spec()) {
                continue;
            }
            let theirs = other.spec().ports;
            if let Some(p) = ports.iter().find(|p| theirs.iter().any(|q| q.port == p.port && q.proto == p.proto)) {
                anyhow::bail!("port {}/{} ({}) is used by {}, which is running: change one of them", p.port, p.proto, p.name, other.name());
            }
        }
        for p in ports {
            if !port_free_on_device(p) {
                anyhow::bail!("port {}/{} ({}) is already in use on this device by another program", p.port, p.proto, p.name);
            }
        }
        Ok(())
    }

    /// Free ports for a new instance: used by no instance (running or not) and free on the device.
    pub fn suggest_ports(&self, game: &str) -> anyhow::Result<Vec<Port>> {
        let used: Vec<Port> = self.all().iter().flat_map(|s| s.spec().ports).collect();
        games::suggest_ports(game, |p| !used.iter().any(|q| q.port == p.port) && port_free_on_device(p)).ok_or_else(|| anyhow::anyhow!("no free set of ports found"))
    }
}

/// Whether nothing on the device listens on this port (tried by binding it for a moment).
pub fn port_free_on_device(p: &Port) -> bool {
    match p.proto.as_str() {
        "udp" => std::net::UdpSocket::bind(("0.0.0.0", p.port)).is_ok(),
        _ => std::net::TcpListener::bind(("0.0.0.0", p.port)).is_ok() && std::net::TcpListener::bind(("127.0.0.1", p.port)).is_ok(),
    }
}

/// A port from a server.env line such as `PORT=28015   # comment`.
fn env_port(env: &str, key: &str) -> Option<u16> {
    env.lines().find_map(|l| {
        let l = l.trim();
        let v = l.strip_prefix(key)?.strip_prefix('=')?;
        v.split_whitespace().next()?.trim_matches('"').parse::<u16>().ok()
    })
}

/// Ports for a server that didn't say: its game port from its server.env, and its RCON port.
fn ports_found(dir: &Path, rcon: Option<u16>) -> Vec<Port> {
    let env = std::fs::read_to_string(dir.join("server.env")).unwrap_or_default();
    let mut ports = vec![];
    if let Some(p) = env_port(&env, "PORT").or(env_port(&env, "SERVER_PORT")) {
        ports.push(Port { name: "game".into(), proto: "udp".into(), port: p });
    }
    if let Some(r) = rcon {
        ports.push(Port { name: "rcon".into(), proto: "tcp".into(), port: r });
    }
    ports
}

/// What a server is, when it doesn't say: Rust with RCON (Ferrite on ARM, the official server elsewhere), or custom.
fn guess_game(dir: &Path, has_rcon: bool) -> &'static str {
    let ferrite = dir.join("dotnet").exists() || dir.ends_with("ferrite-arm64") || std::env::consts::ARCH == "aarch64";
    match (has_rcon, ferrite) {
        (true, true) => games::RUST_FERRITE,
        (true, false) => games::RUST,
        _ => games::CUSTOM,
    }
}

/// Has every saved instance run as this user, whatever the list says (it was theirs to write).
pub fn only_as(state_dir: &Path, user: &str) -> anyhow::Result<()> {
    let path = state_dir.join("instances.json");
    let Ok(b) = std::fs::read(&path) else { return Ok(()) };
    let mut saved: Saved = serde_json::from_slice(&b).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    for i in saved.instances.iter_mut() {
        i.run_as = user.to_string();
    }
    satellite_proto::identity::write_private(&path, &serde_json::to_vec_pretty(&saved)?)
}

/// The game server chosen in setup, as an instance (unless one already has its folder); the instances' folder
/// becomes the one it's in.
pub fn add_from_setup(s: &satellite_proto::SetupServer) -> anyhow::Result<()> {
    let r = reg();
    let dir = PathBuf::from(&s.dir);
    if let Some(p) = dir.parent() {
        *r.root.write().unwrap() = p.to_path_buf();
    }
    if r.all().iter().any(|i| Path::new(&i.spec().dir) == dir) {
        return r.save();
    }
    let game = if s.game.is_empty() { guess_game(&dir, s.rcon_port.is_some()).to_string() } else { s.game.clone() };
    let ports = if s.ports.is_empty() { ports_found(&dir, s.rcon_port) } else { s.ports.clone() };
    r.create(InstanceSpec {
        id: String::new(),
        name: s.name.clone(),
        game,
        dir: s.dir.clone(),
        command: s.command.clone(),
        run_as: s.run_as.clone(),
        autostart: s.autostart,
        restart_on_crash: s.restart_on_crash,
        ready_line: s.ready_line.clone(),
        ports,
        description: None,
        limits: Default::default(),
        branch: String::new(),
        update_on_start: false,
        keep_backups: 10,
        isolation: s.isolation,
        network: Default::default(),
    })?;
    Ok(())
}

/// The server from the agent's settings, as an instance. Its game port is read from its server.env (PORT=),
/// so nothing it already uses changes.
fn from_legacy(c: &crate::config::ServerConfig, state: &State) -> InstanceSpec {
    let opts = state.server_options(crate::state::ServerOptions { autostart: c.autostart, restart_on_crash: c.restart_on_crash });
    let game = guess_game(&c.dir, c.rcon.is_some());
    let ports = ports_found(&c.dir, c.rcon.as_ref().map(|r| r.port));
    InstanceSpec {
        id: slug(&c.name),
        name: c.name.clone(),
        game: game.into(),
        dir: c.dir.to_string_lossy().into(),
        command: c.command.clone(),
        run_as: c.run_as.clone().unwrap_or_default(),
        autostart: opts.autostart,
        restart_on_crash: opts.restart_on_crash,
        ready_line: c.ready_line.clone(),
        ports,
        description: None,
        limits: Default::default(),
        branch: String::new(),
        update_on_start: false,
        keep_backups: 10,
        isolation: Default::default(),
        network: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ports_from_server_env() {
        let env = "IDENTITY=x\nPORT=28115                 # UDP\nRCON_PORT=28016\n";
        assert_eq!(env_port(env, "PORT"), Some(28115));
        assert_eq!(env_port(env, "RCON_PORT"), Some(28016));
        assert_eq!(env_port("SERVER_PORT=\"28015\"", "SERVER_PORT"), Some(28015));
    }

    #[test]
    fn create_update_remove_and_ports() {
        let d = std::env::temp_dir().join(format!("sat-inst-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for f in ["state", "a", "b"] {
            std::fs::create_dir_all(d.join(f)).unwrap();
        }
        let state = Arc::new(State::open(&d.join("state")).unwrap());
        let r = Registry::load(state, None).unwrap();
        // as root (some test machines) the server needs a user of its own
        let user = if crate::pty::is_root() { "nobody".to_string() } else { String::new() };
        let spec = |name: &str, dir: &str| InstanceSpec {
            name: name.into(),
            game: games::CUSTOM.into(),
            dir: d.join(dir).to_string_lossy().into(),
            command: vec!["./run.sh".into()],
            run_as: user.clone(),
            ports: vec![Port { name: "game".into(), proto: "udp".into(), port: 41015 }],
            ..Default::default()
        };
        let a = r.create(spec("Main server", "a")).unwrap();
        assert_eq!(a.id, "main-server");
        assert!(r.create(spec("Other", "a")).is_err(), "one folder, one instance");
        let b = r.create(spec("Main server", "b")).unwrap();
        assert_eq!(b.id, "main-server-2");
        // suggestions skip ports any instance has, running or not
        let sug = r.suggest_ports(games::RUST).unwrap();
        assert!(sug.iter().all(|p| p.port != 41015));
        // a change keeps the id; folder and ports apply at the next start
        let mut c = r.get("main-server-2").unwrap().spec();
        c.name = "Second".into();
        c.ports[0].port = 41115;
        assert_eq!(r.update("main-server-2", c).unwrap().id, "main-server-2");
        assert_eq!(r.get("main-server-2").unwrap().name(), "Second");
        // nothing runs, so no clash
        assert!(r.check_ports_free(&r.get("main-server").unwrap().spec()).is_ok());
        // a sandbox can't hold another instance's folder, nor two of them one address
        let sandboxed = |name: &str, dir: &str, a: &str| InstanceSpec { isolation: Isolation::Sandbox, network: satellite_proto::Network { address: a.into(), ..Default::default() }, ..spec(name, dir) };
        assert!(Registry::check_apart("", &sandboxed("Outer", ".", ""), &r.all()).is_err());
        let one = [Server::new(InstanceSpec { id: "one".into(), ..sandboxed("One", "a", "192.168.88.21") }, r.state.clone())];
        assert!(Registry::check_apart("two", &sandboxed("Two", "b", "192.168.88.21/24"), &one).is_err());
        assert!(Registry::check_apart("two", &sandboxed("Two", "b", "192.168.88.22"), &one).is_ok() && Registry::check_apart("one", &one[0].spec(), &one).is_ok());
        // the list survives a restart (saved in the state folder)
        let saved: Saved = serde_json::from_slice(&std::fs::read(d.join("state/instances.json")).unwrap()).unwrap();
        assert_eq!(saved.instances.len(), 2);
        assert_eq!(saved.instances[1].ports[0].port, 41115);
        r.remove("main-server").unwrap();
        assert_eq!(r.all().len(), 1);
        assert_eq!(r.get("").unwrap().id, "main-server-2", "an empty id means the first instance");
        assert!(r.create(InstanceSpec { game: "minecraft".into(), ..spec("X", "a") }).is_err(), "unknown games are refused");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn identities() {
        assert!(check_identity("rust-2").is_ok());
        for bad in ["", "Rust", "-x", "x-", "a/b", "a b", &"x".repeat(41)] {
            assert!(check_identity(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("Rust (Ferrite)"), "rust-ferrite");
        assert_eq!(slug("  Main server #2 "), "main-server-2");
        assert_eq!(slug("!!!"), "server");
    }

    #[test]
    fn busy_ports_are_seen() {
        let held = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        let port = held.local_addr().unwrap().port();
        assert!(!port_free_on_device(&Port { name: "game".into(), proto: "udp".into(), port }));
        let tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let tport = tcp.local_addr().unwrap().port();
        assert!(!port_free_on_device(&Port { name: "rcon".into(), proto: "tcp".into(), port: tport }));
    }
}
