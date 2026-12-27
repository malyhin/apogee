//! /etc/satellite/agent.toml (written by the setup script).

use satellite_proto::Mode;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    /// Shown in the manager. Defaults to the host name.
    pub name: Option<String>,
    /// Unset until setup is finished from a manager.
    pub mode: Option<Mode>,
    #[serde(default = "default_listen")]
    pub listen: String,
    #[serde(default = "default_state")]
    pub state_dir: PathBuf,
    /// Full mode, agent running as root: the system terminal logs in as this user (it can still use sudo).
    pub shell_user: Option<String>,
    /// Announce on the local network with mDNS so managers find the device.
    #[serde(default = "yes")]
    pub announce: bool,
    pub server: Option<ServerConfig>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ServerConfig {
    #[serde(default = "default_server_name")]
    pub name: String,
    /// The server's folder: its working directory and, in server mode, the only folder the manager can reach.
    pub dir: PathBuf,
    /// The command line, relative to `dir` (e.g. ["./start.sh"]).
    pub command: Vec<String>,
    /// When the agent runs as root: the user the server runs as (never root).
    pub run_as: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default = "default_stop_timeout")]
    pub stop_timeout_secs: u64,
    /// Defaults for these two; the manager can change them (kept in the state folder).
    #[serde(default)]
    pub autostart: bool,
    #[serde(default = "yes")]
    pub restart_on_crash: bool,
    pub rcon: Option<RconConfig>,
    /// A line the server prints once it's ready ("Server startup complete" for Rust). Until then it shows as
    /// starting. Without one, it counts as running as soon as it starts.
    pub ready_line: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RconConfig {
    /// "rust-webrcon": Rust's WebRCON. The agent generates the password, makes the server listen on 127.0.0.1
    /// only, and passes both through FERRITE_RCON_PASSWORD / FERRITE_RCON_IP / FERRITE_RCON_PORT.
    #[serde(default = "default_rcon_kind")]
    pub kind: String,
    #[serde(default = "default_rcon_port")]
    pub port: u16,
}

pub fn default_listen() -> String {
    format!("0.0.0.0:{}", satellite_proto::DEFAULT_PORT)
}
pub fn default_state() -> PathBuf {
    PathBuf::from("/var/lib/satellite")
}
fn default_server_name() -> String {
    "Game server".into()
}
fn default_stop_timeout() -> u64 {
    90
}
fn default_rcon_kind() -> String {
    "rust-webrcon".into()
}
fn default_rcon_port() -> u16 {
    28016
}
fn yes() -> bool {
    true
}

impl Config {
    pub fn load(path: &Path) -> anyhow::Result<Config> {
        let text = std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("can't read {}: {e}", path.display()))?;
        let cfg: Config = toml::from_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        if let Some(s) = &cfg.server {
            if s.command.is_empty() {
                anyhow::bail!("{}: server.command is empty", path.display());
            }
            if s.run_as.as_deref() == Some("root") {
                anyhow::bail!("{}: server.run_as must not be root", path.display());
            }
        }
        Ok(cfg)
    }


}

pub fn hostname() -> String {
    nix::unistd::gethostname().ok().and_then(|h| h.into_string().ok()).unwrap_or_else(|| "device".into())
}
