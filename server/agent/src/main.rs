//! satellite-agent: runs on the device (Raspberry Pi or any Linux machine). Hosts the game server, and lets paired
//! managers control it over an encrypted connection.

mod alerts;
mod backups;
mod config;
mod conn;
mod diag;
mod events;
mod fileops;
mod game;
mod files;
mod games;
mod helper;
mod history;
mod instances;
mod limits;
mod logs;
mod mods;
mod net;
mod own;
mod peer;
mod players;
mod plugins;
mod pty;
mod rcon;
mod reach;
mod sandbox;
mod schedule;
mod server;
mod service;
mod setup;
mod state;
mod stats;
mod steam;
mod update;

use config::Config;
use satellite_proto::identity::Identity;
use satellite_proto::{AgentInfo, Mode};
use state::State;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub struct Agent {
    pub cfg: Config,
    pub config_path: PathBuf,
    pub state: Arc<State>,
    pub identity: Identity,
    pub throttle: conn::Throttle,
    /// Transfers from other devices that a manager announced.
    pub peers: peer::Pending,
}

impl Agent {
    pub fn info(&self) -> AgentInfo {
        let words = satellite_proto::words::device_words(&self.identity.fingerprint);
        AgentInfo {
            name: self.cfg.name.clone().unwrap_or_else(|| words.clone()),
            words,
            hostname: config::hostname(),
            os: os_name(),
            arch: std::env::consts::ARCH.into(),
            version: env!("CARGO_PKG_VERSION").into(),
            mode: self.cfg.mode,
            setup_done: self.cfg.mode.is_some(),
            fingerprint: self.identity.fingerprint.clone(),
            server_name: instances::reg().all().first().map(|s| s.name()),
            page_size: setup::page_size(),
            privileged: pty::is_root(),
            features: FEATURES.iter().map(|f| f.to_string()).collect(),
            full_allowed: self.cfg.mode.is_none() && setup::full_allowed(&self.cfg.state_dir),
            last_update: update::last_update(&self.cfg.state_dir),
        }
    }
}

/// What this agent can do (AgentInfo.features): a manager offers only these.
const FEATURES: [&str; 20] = ["sandbox", "allow_full", "limits", "history", "identity", "agent_update", "backups", "game_update", "wipe", "schedules", "alerts", "reach", "players", "diagnostics", "install_branch", "update_on_start", "mods", "rust_arm", "clear_alerts", "file_search"];

fn os_name() -> String {
    std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("PRETTY_NAME=")).map(|l| l[12..].trim_matches('"').to_string()))
        .unwrap_or_else(|| "Linux".into())
}

const USAGE: &str = "satellite-agent [--config FILE] COMMAND

The agent:
  status            show the agent, paired managers, accounts and servers
  check-update      look for a newer release
  update            install the newest release, once its signature is checked (-y: don't ask)
  start, stop, restart
                    the agent and, with it, its servers (they save first)
  logs              show the agent's log (-f: follow it)
  reset-all         delete all settings and start over, as if just installed; the servers' files stay (-y: don't ask)
  uninstall         remove the agent; the servers' files stay (--purge: its settings go too; -y: don't ask)
  version

Pairing and access:
  code              show the current pairing code, if pairing is open
  new-code [MINUTES]
                    open pairing: prints a new one-time code to type into the manager (default 15 minutes; also: pair)
  forget-manager ID unpair one manager, by its name or the ID that status shows
  forget-managers   unpair every manager (they'll need a new pairing code)
  reset-account     delete the account; the next manager to pair creates a new one
                    (all three end the connections they concern, within seconds)
  allow-full        let the next setup, within 15 minutes, choose full-system mode
  reset-setup       go back to setup (mode, server) in the manager; the agent runs as root again
  allow-addresses   which addresses sandboxed servers may have, in server-only mode:
                    allow-addresses 192.168.88.21-192.168.88.29 [VLAN]; without a range: list them; none: forget them

Used by the services and install.sh:
  run               run the agent (what the systemd service does)
  print-unit USER   print the systemd unit (used by install.sh)
  install-units     write the services that install updates and roll back a failed one (install.sh, as root)
  apply-update      install a checked update the agent left (run by satellite-agent-update.service, as root)
  sandbox-helper    start a sandboxed server for the agent (run by satellite-sandbox@.service, as root)
  sandbox-init      the first program in a sandbox: becomes the server

The config file defaults to /etc/satellite/agent.toml (or $SATELLITE_CONFIG).";

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut config_path = std::env::var("SATELLITE_CONFIG").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("/etc/satellite/agent.toml"));
    if let Some(i) = args.iter().position(|a| a == "--config") {
        if i + 1 < args.len() {
            config_path = PathBuf::from(args.remove(i + 1));
        }
        args.remove(i);
    }
    let cmd = args.first().cloned().unwrap_or_else(|| "help".into());
    if cmd == "version" || cmd == "--version" {
        println!("satellite-agent {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if cmd == "help" || cmd == "--help" || cmd == "-h" {
        println!("{USAGE}");
        return;
    }
    if cmd == "print-unit" {
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("/usr/local/bin/satellite-agent"));
        print!("{}", setup::unit_text(&exe, &config_path, args.get(1).map(String::as_str).unwrap_or("root"), None));
        return;
    }
    // (inside a sandbox there are no settings to read)
    if cmd == "sandbox-init" {
        if let Err(e) = helper::init() {
            eprintln!("satellite-agent: {e:#}");
        }
        std::process::exit(1);
    }
    let result = (|| -> anyhow::Result<()> {
        // (some of these are for when the settings can't be read, too)
        if let Some(r) = service::command(&cmd, args.get(1..).unwrap_or_default(), &config_path) {
            return r;
        }
        let cfg = Config::load(&config_path)?;
        // these only touch the agent's state, so not as root: in server-only mode that folder is the server's user's
        if ["pair", "new-code", "code", "status", "forget-manager", "forget-managers", "reset-account"].contains(&cmd.as_str()) && cfg.state_dir.exists() {
            own::become_owner(&cfg.state_dir.canonicalize()?)?;
        }
        match cmd.as_str() {
            "sandbox-helper" => return helper::serve(&cfg.state_dir),
            "allow-addresses" => return helper::allow_addresses(&args[1..], &cfg.state_dir),
            _ => {}
        }
        let state = Arc::new(State::open(&cfg.state_dir)?);
        match cmd.as_str() {
            "run" => run(cfg, config_path.clone(), state),
            "install-units" => {
                let exe = std::env::current_exe()?;
                update::install_units(&exe, &config_path, &cfg.state_dir)?;
                println!("Update and rollback services written.");
                Ok(())
            }
            "apply-update" => update::apply(&config_path, &cfg.state_dir),
            "reset-setup" => {
                println!("Stopping the agent and its servers first (they save; this can take a minute or two).");
                if setup::reset(&config_path, &cfg.listen, &state)? {
                    println!("Setup re-opened. The server's user could change the list of paired managers and the account until now, so both start again:");
                    println!("run  sudo satellite-agent pair  and add the device in your manager again.");
                } else {
                    println!("Setup re-opened: connect a manager to choose the mode and the server again.");
                }
                Ok(())
            }
            "allow-full" => {
                match cfg.mode {
                    Some(Mode::Full) => println!("This device is in full-system mode already."),
                    Some(Mode::Server) => println!("This device is set up in server-only mode. To choose again:  sudo satellite-agent reset-setup   and then this."),
                    None => {
                        setup::allow_full(&cfg.state_dir)?;
                        println!("Allowed: finish the setup in your manager within 15 minutes and full-system mode can be chosen, once.");
                    }
                }
                Ok(())
            }
            "pair" | "new-code" => {
                let minutes = args.get(1).and_then(|m| m.parse().ok()).unwrap_or(15);
                let p = state.new_pairing(minutes)?;
                service::show_code(&cfg.state_dir, Some((&p.code, &format!("{minutes} minutes, for one manager"))))?;
                println!("In the manager, choose the device and type this code.");
                Ok(())
            }
            "code" => {
                let open = state.pairing().map(|p| (p.code, format!("another {} minutes", p.expires_unix.saturating_sub(state::now()) / 60)));
                service::show_code(&cfg.state_dir, open.as_ref().map(|(code, valid)| (code.as_str(), valid.as_str())))
            }
            "status" => {
                let id = Identity::load_or_create(&cfg.state_dir, "satellite-device")?;
                let words = satellite_proto::words::device_words(&id.fingerprint);
                println!("device      {}   (ID {})", cfg.name.clone().unwrap_or_else(|| words.clone()), satellite_proto::short_fp(&id.fingerprint));
                println!("name        {words}");
                println!("agent       {}, {}", env!("CARGO_PKG_VERSION"), service::state_text());
                println!("mode        {}", mode_text(cfg.mode));
                println!("listening   {}", cfg.listen);
                for m in state.managers() {
                    println!("manager     {} ({})", m.name, satellite_proto::short_fp(&m.fingerprint));
                }
                for u in state.users() {
                    println!("account     {}", u.name);
                }
                let reg = instances::Registry::load(state.clone(), cfg.server.as_ref())?;
                for i in reg.all() {
                    let sp = i.spec();
                    let ports = sp.ports.iter().map(|p| format!("{} {}/{}", p.name, p.port, p.proto)).collect::<Vec<_>>().join(", ");
                    println!("instance    {} ({}) in {}: {}; autostart {}, restart after crash {}", sp.name, sp.id, sp.dir, if ports.is_empty() { "no ports set".into() } else { ports }, sp.autostart, sp.restart_on_crash);
                }
                Ok(())
            }
            "forget-managers" => {
                state.forget_managers()?;
                state.audit("local", "forgot all managers");
                println!("All managers unpaired; their open connections end within seconds. Run 'satellite-agent pair' to pair one again.");
                Ok(())
            }
            "forget-manager" => {
                let which = args[1..].join(" ");
                if which.is_empty() {
                    anyhow::bail!("which one? Its name or ID, as 'satellite-agent status' shows it");
                }
                let name = state.forget_manager(&which)?;
                state.audit("local", &format!("forgot manager '{name}'"));
                println!("{name} is unpaired; its open connections end within seconds.");
                Ok(())
            }
            "reset-account" => {
                state.reset_users()?;
                state.audit("local", "reset the account");
                println!("Account deleted. Pair a manager again (satellite-agent pair) to create a new one.");
                Ok(())
            }
            other => anyhow::bail!("unknown command '{other}'\n\n{USAGE}"),
        }
    })();
    if let Err(e) = result {
        eprintln!("satellite-agent: {e:#}");
        std::process::exit(1);
    }
}

fn mode_text(m: Option<Mode>) -> &'static str {
    match m {
        Some(Mode::Full) => "full system",
        Some(Mode::Server) => "server only",
        None => "not set up yet (finish setup in a manager)",
    }
}

fn run(cfg: Config, config_path: PathBuf, state: Arc<State>) -> anyhow::Result<()> {
    // Keep the agent small: big allocations (Argon2's ~19 MB per password check) go straight to the system and back,
    // instead of staying in the allocator's pools, and only two pools.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 256 * 1024);
        libc::mallopt(libc::M_ARENA_MAX, 2);
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(4).build()?;
    rt.block_on(async move {
        let identity = Identity::load_or_create(&cfg.state_dir, "satellite-device")?;
        // the instances (the first time: the server from the settings becomes the first one)
        let reg = instances::Registry::load(state.clone(), cfg.server.as_ref())?;
        // instance limits (cgroups), and the stats and console logs kept on the device
        limits::init();
        update::refresh_units(&std::env::current_exe()?, &config_path, &cfg.state_dir);
        history::start(&cfg.state_dir);
        let agent = Arc::new(Agent { cfg: cfg.clone(), config_path, state: state.clone(), identity, throttle: Default::default(), peers: Default::default() });
        let info = agent.info();
        // alerts (to webhooks and kept for managers), an update that just happened, schedules, chat
        alerts::init(&cfg.state_dir, &info.name);
        update::announce(&cfg.state_dir);
        schedule::start(&cfg.state_dir);
        players::start();
        println!("satellite-agent {} \"{}\" (ID {}), mode: {}", env!("CARGO_PKG_VERSION"), info.name, satellite_proto::short_fp(&info.fingerprint), mode_text(cfg.mode));
        if state.managers().is_empty() {
            let p = match state.pairing() {
                Some(p) => p,
                None => state.new_pairing(24 * 60)?,
            };
            println!("Not paired yet.  Device: {}   Code: {}   (again: sudo satellite-agent code)", info.words, p.code);
        }

        let tls = tokio_rustls::TlsAcceptor::from(Arc::new(satellite_proto::tls::server_config(&agent.identity)?));
        let listener = tokio::net::TcpListener::bind(&cfg.listen).await.map_err(|e| anyhow::anyhow!("can't listen on {}: {e}", cfg.listen))?;
        let port = listener.local_addr()?.port();
        println!("listening on {}", listener.local_addr()?);

        let _mdns = if cfg.announce { announce(&agent, port) } else { None };

        for s in reg.all() {
            if s.status().autostart {
                if let Err(e) = s.start() {
                    eprintln!("autostart of {} failed: {e}", s.id);
                }
            }
        }

        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        loop {
            tokio::select! {
                _ = term.recv() => break,
                _ = tokio::signal::ctrl_c() => break,
                accepted = listener.accept() => {
                    let Ok((tcp, peer)) = accepted else { continue };
                    let _ = tcp.set_nodelay(true);
                    let agent = agent.clone();
                    let tls = tls.clone();
                    tokio::spawn(async move {
                        let Ok(Ok(stream)) = tokio::time::timeout(Duration::from_secs(10), tls.accept(tcp)).await else { return };
                        let fp = stream.get_ref().1.peer_certificates().and_then(|c| c.first()).map(|c| satellite_proto::identity::fingerprint(c.as_ref()));
                        let Some(fp) = fp else { return };
                        if let Err(e) = conn::handle(agent, stream, peer, fp).await {
                            eprintln!("{peer}: {e}");
                        }
                    });
                }
            }
        }

        // The device is shutting down or the service is stopping: save and stop the game servers first.
        if reg.all().iter().any(|s| s.pid().is_some() || s.preparing()) {
            println!("stopping the servers before exiting");
            conn::stop_all().await;
        }
        Ok(())
    })
}

/// mDNS (Bonjour/Avahi-compatible) announcement, so managers on the network find this device without an address.
fn announce(agent: &Agent, port: u16) -> Option<mdns_sd::ServiceDaemon> {
    let d = mdns_sd::ServiceDaemon::new().map_err(|e| eprintln!("mDNS off: {e}")).ok()?;
    let host = config::hostname();
    let info = agent.info();
    let instance = info.name.clone();
    let mode = match agent.cfg.mode {
        Some(Mode::Full) => "full",
        Some(Mode::Server) => "server",
        None => "setup",
    };
    let props = [("fp", agent.identity.fingerprint.as_str()), ("v", env!("CARGO_PKG_VERSION")), ("mode", mode), ("words", info.words.as_str())];
    let info = mdns_sd::ServiceInfo::new(satellite_proto::MDNS_SERVICE, &instance, &format!("{host}.local."), "", port, &props[..])
        .map_err(|e| eprintln!("mDNS off: {e}"))
        .ok()?
        .enable_addr_auto();
    d.register(info).map_err(|e| eprintln!("mDNS off: {e}")).ok()?;
    Some(d)
}
