//! Satellite wire protocol, shared by the agent (on the device) and the manager.
//!
//! Transport: TLS 1.3 over TCP. Both sides present self-signed Ed25519 certificates; trust comes from pairing,
//! not from certificate authorities. A connection carries frames:
//!   u32 big-endian length | u8 kind | payload
//!   kind 1: a JSON [`Msg`]
//!   kind 2: stream data: u32 big-endian stream id, then raw bytes (terminal output or keystrokes)

pub mod identity;
pub mod pairing;
pub mod tls;
pub mod words;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// 2: downloads, and the file operations of the file manager. 3: instances (several servers per device) and
/// direct transfers between devices.
pub const PROTOCOL_VERSION: u32 = 3;
pub const DEFAULT_PORT: u16 = 47860;
pub const MDNS_SERVICE: &str = "_satellite._tcp.local.";
pub const MAX_FRAME: usize = 8 * 1024 * 1024;

const KIND_MSG: u8 = 1;
const KIND_DATA: u8 = 2;

#[derive(Debug)]
pub enum Frame {
    Msg(Msg),
    Data(u32, Vec<u8>),
}

pub async fn write_frame<W: AsyncWrite + Unpin>(w: &mut W, f: &Frame) -> anyhow::Result<()> {
    let mut buf = Vec::with_capacity(64);
    match f {
        Frame::Msg(m) => {
            let body = serde_json::to_vec(m)?;
            buf.extend_from_slice(&((body.len() + 1) as u32).to_be_bytes());
            buf.push(KIND_MSG);
            buf.extend_from_slice(&body);
        }
        Frame::Data(id, data) => {
            buf.extend_from_slice(&((data.len() + 5) as u32).to_be_bytes());
            buf.push(KIND_DATA);
            buf.extend_from_slice(&id.to_be_bytes());
            buf.extend_from_slice(data);
        }
    }
    w.write_all(&buf).await?;
    w.flush().await?;
    Ok(())
}

pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> anyhow::Result<Frame> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).await?;
    let len = u32::from_be_bytes(len) as usize;
    if len == 0 || len > MAX_FRAME {
        anyhow::bail!("bad frame length {len}");
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).await?;
    match body[0] {
        KIND_MSG => Ok(Frame::Msg(serde_json::from_slice(&body[1..])?)),
        KIND_DATA if len >= 5 => {
            let id = u32::from_be_bytes([body[1], body[2], body[3], body[4]]);
            Ok(Frame::Data(id, body[5..].to_vec()))
        }
        k => anyhow::bail!("unknown frame kind {k}"),
    }
}

/// Everything that isn't raw stream data.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t")]
pub enum Msg {
    // ---- manager -> agent ----
    Hello { proto: u32, client: String },
    /// Start pairing: the manager's SPAKE2 message (base64), keyed by the pairing code shown on the device.
    PairBegin { spake: String },
    /// The manager's key confirmation (base64 HMAC over both certificate fingerprints).
    PairConfirm { mac: String },
    /// Create the first (admin) account. Only right after a successful pairing, on a device with no accounts.
    SetupUser { user: String, password: String },
    Login { user: String, password: String },
    Req { id: u64, op: Op },
    /// `instance`: which server's console (ServerConsole); empty for the first instance.
    StreamOpen { id: u32, kind: StreamKind, cols: u16, rows: u16, #[serde(default)] instance: String },
    StreamResize { id: u32, cols: u16, rows: u16 },
    StreamClose { id: u32 },
    /// Start sending a file to `path` on the device; its bytes follow as stream data on `id`, then `UploadEnd`.
    UploadBegin { id: u32, path: String, size: u64 },
    UploadEnd { id: u32, sha256: String },
    /// Device to device, after a manager introduced them (Op::PeerReceive / Op::PeerSend): the first message of
    /// the sending agent. The instance's folder follows as a tar stream (stream data on id 0), then `PeerEnd`.
    PeerHello { token: String, bytes: u64 },
    PeerEnd { sha256: String },
    /// Ask for a file from the device: `DownloadStart`, its bytes as stream data on `id`, then `DownloadDone`.
    DownloadBegin { id: u32, path: String },
    DownloadCancel { id: u32 },

    // ---- agent -> manager ----
    Welcome { agent: AgentInfo, client_known: bool, has_users: bool },
    PairReply { spake: String, mac: String },
    PairDone { ok: bool, msg: String },
    AuthOk { user: String },
    AuthFail { msg: String, retry_after_secs: u64 },
    Resp { id: u64, ok: bool, #[serde(default)] data: serde_json::Value, #[serde(default)] error: Option<String> },
    Event { ev: Event },
    StreamClosed { id: u32, reason: String },
    UploadDone { id: u32, ok: bool, msg: String },
    DownloadStart { id: u32, size: u64 },
    /// The receiving agent's answer to a transfer: the new instance's id on success.
    PeerResult { ok: bool, msg: String, #[serde(default)] id: String },
    /// `sha256` of everything sent (hex), to check against what arrived.
    DownloadDone { id: u32, ok: bool, msg: String, #[serde(default)] sha256: String },
    Error { msg: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Files limited to the server folder; no system terminal; no power actions.
    Server,
    /// Whole system: files anywhere, system terminal, reboot/shutdown.
    Full,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentInfo {
    pub name: String,
    /// The two-word name derived from the device's identity ("Aquila Ferox"), shown at install for checking.
    pub words: String,
    pub hostname: String,
    pub os: String,
    pub arch: String,
    pub version: String,
    /// None until setup is finished in a manager.
    pub mode: Option<Mode>,
    pub setup_done: bool,
    pub fingerprint: String,
    pub server_name: Option<String>,
    /// Memory page size: Ferrite needs 4096 (some Raspberry Pi kernels use 16384).
    pub page_size: u64,
    /// The agent runs as root (setup and full-system mode).
    pub privileged: bool,
    /// What this agent can do, for a manager that's newer or older: "limits", "history", "identity",
    /// "agent_update", "backups", "game_update", "wipe", "schedules", "alerts", "reach", "players", "diagnostics".
    #[serde(default)]
    pub features: Vec<String>,
    /// Until setup is finished: full-system mode was allowed on the device (`sudo satellite-agent allow-full`).
    #[serde(default)]
    pub full_allowed: bool,
    /// The last agent update: {"from", "to", "at", "rolled_back"} (none since install: null).
    #[serde(default)]
    pub last_update: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamKind {
    /// The game server's console: output since start-up, then live; keystrokes go to the server.
    ServerConsole,
    /// A login shell on the device (full mode only).
    SystemShell,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    Info,
    // ---- an instance's server; `instance` empty: the first instance ----
    ServerStatus { #[serde(default)] instance: String },
    ServerStart { #[serde(default)] instance: String },
    ServerStop { #[serde(default)] instance: String },
    ServerRestart { #[serde(default)] instance: String },
    ServerKill { #[serde(default)] instance: String },
    /// Turn the 2-second stats events on or off for this connection.
    Stats { on: bool },
    GetServerOptions { #[serde(default)] instance: String },
    SetServerOptions { #[serde(default)] instance: String, autostart: Option<bool>, restart_on_crash: Option<bool> },

    // ---- instances ----
    /// Every instance with its status, and the folder new ones go in.
    ListInstances,
    /// Adds an instance for a folder that's ready (installed, unpacked or copied). Returns it, with its id.
    CreateInstance { spec: InstanceSpec },
    /// Changes an instance; folder, command and ports apply at its next start.
    UpdateInstance { id: String, spec: InstanceSpec },
    /// Removes a stopped instance; with `trash_files` its folder goes to the trash too.
    DeleteInstance { id: String, #[serde(default)] trash_files: bool },
    /// Copies a stopped instance (its whole folder) into a new one. Returns a job id.
    CopyInstance { id: String, name: String, dir: String, ports: Vec<Port>, #[serde(default)] identity: String },
    /// Free ports for a new instance of `game`: not used by another instance and free on the device.
    SuggestPorts { game: String },
    /// Whether instances can run in a sandbox here, and have addresses of their own: { ready, why, own_address:
    /// { ready, why, device, address, prefix, gateway, allowed: [{ from, to, vlan }] or null (any) } }.
    SandboxSupport,
    // ---- agent updates (signed builds only; see the agent's update.rs) ----
    /// Is there a newer agent on GitHub? `repo`: "owner/name" (default: the one this agent was built from).
    AgentUpdateCheck { #[serde(default)] repo: String },
    /// Fetch the agent from GitHub (`tag` empty: the latest release) and install it. A job.
    AgentUpdateDownload { #[serde(default)] repo: String, #[serde(default)] tag: String },
    /// Install an agent the manager uploaded (UploadBegin to any path, then this), with its signature file's text.
    AgentUpdateInstall { path: String, signature: String },
    // ---- backups: <instances folder>/.backups/<identity>/ ----
    ListBackups { #[serde(default)] instance: String },
    /// A backup now. `scope`: "saves" (game saves, settings and plugins) or "full" (the whole folder). A job.
    CreateBackup { instance: String, #[serde(default)] scope: String, #[serde(default)] label: String },
    /// Puts a backup back (the instance must be stopped); a "before-restore" backup is taken first. A job.
    RestoreBackup { instance: String, name: String },
    DeleteBackup { instance: String, name: String },
    // ---- the game: updates (Rust, x86-64, through SteamCMD) and wipes ----
    /// The installed build and branch, and every branch Steam offers with its latest build.
    GameUpdateCheck { instance: String },
    /// Every branch Steam offers for Rust, before there's an instance to ask about: SteamCMD runs as `user`
    /// (downloaded for them the first time). A job.
    RustBranches { user: String },
    /// Updates (stopping it first if it runs, starting it again after). A job.
    GameUpdate { instance: String, #[serde(default)] backup_first: bool },
    /// A wipe (stopping it first if it runs): the map, and with `blueprints` the blueprints too. `seed`: "keep",
    /// "random" or a number; `size`: the map's size (none: keep it). Rust (Ferrite) keeps its map files (they're
    /// made on a PC) and takes only a seed and size it has a map for (ListMaps). A job.
    Wipe { instance: String, #[serde(default)] blueprints: bool, #[serde(default)] seed: String, #[serde(default)] size: Option<u32>, #[serde(default)] backup_first: bool },
    /// The map now in use and the maps in the world's folder: { current: {size, seed}, maps: [{size, seed, file}],
    /// generates } (generates: the server can make a new map itself; false for Ferrite).
    ListMaps { instance: String },
    // ---- schedules ----
    ListSchedules,
    /// Adds (empty id) or replaces a schedule.
    SaveSchedule { schedule: Schedule },
    DeleteSchedule { id: String },
    /// Runs a schedule's action now, without warnings. A job.
    RunSchedule { id: String },
    // ---- alerts ----
    GetAlertSettings,
    SetAlertSettings { settings: AlertSettings },
    /// Alerts kept on the device after `after` (an alert id; 0: all kept).
    ListAlerts { #[serde(default)] after: u64 },
    /// Forgets these alerts (by id), on the device and so for every manager.
    ClearAlerts { ids: Vec<u64> },
    /// Sends a test alert everywhere alerts go.
    TestAlert,
    // ---- outside reachability (through Steam's server list) ----
    Reachability { instance: String },
    // ---- players, over RCON (Rust) ----
    Players { instance: String },
    Bans { instance: String },
    /// "kick", "ban", "unban", "owner", "moderator", "remove_owner", "remove_moderator", "mute", "unmute".
    PlayerAction { instance: String, action: String, steam_id: String, #[serde(default)] name: String, #[serde(default)] reason: String },
    /// A message to everyone in game.
    Say { instance: String, message: String },
    /// Any RCON command; its reply.
    Rcon { instance: String, command: String },
    /// The last chat messages (live ones come as Event::Chat).
    ChatHistory { instance: String },
    // ---- mods: Carbon on the official Rust server (x86-64), and its plugins ----
    /// Whether Carbon is installed, its version, and whether the running server loaded it.
    ModsStatus { instance: String },
    /// Carbon's newest build for the instance's branch.
    ModsCheck { instance: String },
    /// Installs Carbon, or updates or repairs it (plugins, their data and settings stay). A running server is
    /// stopped for it and started again. A job.
    ModsInstall { instance: String, #[serde(default)] backup_first: bool },
    /// Takes Carbon out, into the trash; with `everything`, plugins, their data and settings too. A job.
    ModsRemove { instance: String, #[serde(default)] everything: bool, #[serde(default)] backup_first: bool },
    /// Whether the server loads Carbon, from its next start on.
    ModsEnable { instance: String, on: bool },
    /// Carbon's settings (carbon/config.json) as they are.
    ModsSettings { instance: String },
    /// Changes settings that are there, by their path ("Watchers.ScriptWatchers"), and has a running server take
    /// them. With `expect_mtime_ms` (from ModsSettings), refuses if the file changed since.
    SetModsSettings { instance: String, changes: serde_json::Map<String, serde_json::Value>, #[serde(default)] expect_mtime_ms: Option<u64> },
    /// The plugins: the files, and what the running server says about each.
    ListPlugins { instance: String },
    /// Adds the plugins uploaded into `from`, a folder in the instance's .apogee-plugins (removed afterwards).
    /// A plugin that's there already is replaced, and its old version kept.
    AddPlugins { instance: String, from: String },
    /// "reload", "off", "on", "previous" (back to the version before) or "remove" (to the trash).
    PluginAction { instance: String, file: String, action: String },
    // ---- support ----
    /// Everything useful for a bug report, secrets left out.
    Diagnostics,
    /// Gives a stopped instance a new identity; with `rename_folder`, its folder takes the new name too.
    RenameInstance { id: String, identity: String, #[serde(default)] rename_folder: bool },
    // ---- history: stats and console logs kept on the device ----
    /// Stats between two times (unix seconds), as `points` evenly spaced averages: the system's, and with
    /// `instance`, that instance's.
    StatsHistory { from: u64, to: u64, #[serde(default)] instance: String, #[serde(default)] points: u32 },
    /// How long stats and console logs are kept, and how much space they use.
    GetHistorySettings,
    /// Days to keep each (0: off, and what's kept is deleted).
    SetHistorySettings { #[serde(default)] stats_days: Option<u32>, #[serde(default)] console_days: Option<u32> },
    /// An instance's console logs: one per day.
    ListLogs { instance: String },
    /// Part of one day's log as text, ending at byte `before` (default: the end), at most `max` bytes.
    ReadLog { instance: String, day: String, #[serde(default)] before: Option<u64>, #[serde(default)] max: u32 },
    /// Lines with `query` in an instance's logs, newest first.
    SearchLogs { instance: String, query: String, #[serde(default)] max: u32 },
    /// Receiving side of a direct transfer: expect the device `from_fp` to connect within 15 minutes with
    /// `token`, and make its folder into a new instance `spec`.
    PeerReceive { token: String, from_fp: String, spec: InstanceSpec },
    /// Sending side: send stopped instance `id` straight to the device `to_fp` (at one of `to_addrs`), which
    /// expects `token`. With `remove_after` it's a move: the instance is removed here, its folder trashed. Job id.
    PeerSend { id: String, to_addrs: Vec<String>, to_fp: String, token: String, #[serde(default)] remove_after: bool },
    ListDir { path: String },
    ReadText { path: String },
    /// Writes a text file. With `expect_mtime_ms` (from ReadText), refuses if the file changed since.
    WriteText { path: String, text: String, #[serde(default)] expect_mtime_ms: Option<u64> },
    Power { action: PowerAction },
    ChangePassword { old: String, new: String },
    MakeDir { path: String },

    // ---- file manager ----
    /// A new, empty file (refused if something is already there).
    CreateFile { path: String },
    /// Rename or move one item; `to` must not exist yet.
    Rename { from: String, to: String },
    /// Move items to a .satellite-trash folder (near them, so it's quick); returns where each one went.
    Trash { paths: Vec<String> },
    /// Delete for good; only for items already in a .satellite-trash folder.
    DeleteForever { paths: Vec<String> },
    /// Copy (or move) items into `dest_dir`. Returns a job id; progress arrives as Job events.
    Transfer { paths: Vec<String>, dest_dir: String, #[serde(default)] copy: bool },
    /// Unpack a .zip, .tar, .tar.gz, .tgz, .tar.xz or .tar.bz2 into `dest_dir`. Returns a job id.
    Extract { archive: String, dest_dir: String },
    /// Items anywhere under `path` whose name has `query` in it (any case; with "*", the whole name: "*.json"). A job;
    /// its result: { path, entries, truncated }, each entry's name being its path from there, the nearest first.
    SearchFiles { path: String, query: String },
    /// Stop a running copy, move, unpack or search.
    StopJob { job: u64 },

    // ---- setup (only until setup is finished; afterwards on the device: sudo satellite-agent reset-setup) ----
    /// Accounts on the device that a server can run as.
    ListUsers,
    /// Switch a Raspberry Pi to the 4 KB page kernel (takes effect after a restart).
    FixPageSize,
    /// Unpack a package uploaded earlier (e.g. ferrite-arm64.tar.gz) into `dest_parent`, owned by `user`.
    /// Returns a job id; progress arrives as Job events.
    /// With `name`, the package's top folder is named that instead (a second copy of the same package).
    InstallPackage { archive: String, dest_parent: String, user: String, delete_archive: bool, #[serde(default)] name: Option<String> },
    /// x86-64 only: download (or update) the official Rust dedicated server with SteamCMD into `dir`, owned by
    /// `user`, and write a start.sh and server.env for it. Returns a job id; progress arrives as Job events.
    /// `branch`: "" or "public" for the normal game, or another of RustBranches.
    InstallRustServer { dir: String, user: String, #[serde(default)] branch: String },
    /// Finish setup: writes the agent's settings and restarts it in the chosen mode.
    SetupApply { setup: Setup },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Setup {
    pub mode: Mode,
    pub name: Option<String>,
    pub shell_user: Option<String>,
    pub server: Option<SetupServer>,
}

/// One server on a device: its folder, how to start it, its ports, and how it's looked after.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct InstanceSpec {
    /// The instance's identity: lowercase letters, digits and dashes, unique on the device, and the name of its
    /// folder. Chosen when it's created (or made from the name); it can change while the instance is stopped.
    #[serde(default)]
    pub id: String,
    pub name: String,
    /// What it runs: "rust-ferrite" (Rust on ARM64 via Ferrite), "rust" (the official server, x86-64), or
    /// "custom". Decides how ports and RCON are handed to the server.
    pub game: String,
    pub dir: String,
    pub command: Vec<String>,
    /// The account it runs as (never root). In server-only mode, the agent's own.
    #[serde(default)]
    pub run_as: String,
    #[serde(default)]
    pub autostart: bool,
    #[serde(default)]
    pub restart_on_crash: bool,
    /// A line printed once the server is ready ("Server startup complete" for Rust).
    #[serde(default)]
    pub ready_line: Option<String>,
    #[serde(default)]
    pub ports: Vec<Port>,
    #[serde(default)]
    pub description: Option<String>,
    /// How much of the device it may use (nothing set: no limit).
    #[serde(default)]
    pub limits: Limits,
    /// The game's update branch on Steam ("" or "public": the normal one; "staging", "aux01", …). Rust (x86-64).
    #[serde(default)]
    pub branch: String,
    /// Ask Steam for an update on that branch each time it's started, and install it first. Rust (x86-64).
    #[serde(default)]
    pub update_on_start: bool,
    /// Backups kept for it (the oldest automatic ones go first; 0: all kept).
    #[serde(default = "default_keep_backups")]
    pub keep_backups: u32,
    /// How it's kept apart from the device. It changes only while the instance is stopped.
    #[serde(default)]
    pub isolation: Isolation,
    /// In a sandbox: the device's own network address, or one of its own.
    #[serde(default)]
    pub network: Network,
}

/// What a server can reach.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Isolation {
    /// An ordinary program of its user: whatever that user can reach, and the network.
    #[default]
    Process,
    /// Its own folder and the internet; not the rest of the device, nor the other machines on the network.
    Sandbox,
}

/// A sandboxed server's place on the network. Nothing set: it shares the device's address.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Network {
    /// An IPv4 address of its own, "192.168.88.21" (or with the network's size, "192.168.20.21/24"); "": the device's.
    pub address: String,
    /// The router there; "": the device's own router, or on a VLAN the network's first address.
    pub gateway: String,
    /// The VLAN it's on (0: the device's own network): a DMZ is one the router keeps apart from the rest.
    pub vlan: u16,
}

fn default_keep_backups() -> u32 {
    10
}

/// An instance's share of the device, enforced by the kernel (cgroups). 0 means no limit.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Limits {
    /// Memory (RAM) in MiB; past it, the kernel reclaims and swaps, and kills the server if it can't.
    #[serde(default)]
    pub memory_mb: u64,
    /// CPU time in percent of one CPU thread: 150 is one and a half threads' worth.
    #[serde(default)]
    pub cpu_percent: u32,
}

/// A port an instance uses: "game", "query", "rcon", "app", or a custom game's own names.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Port {
    pub name: String,
    /// "udp" or "tcp"
    pub proto: String,
    pub port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetupServer {
    pub name: String,
    pub dir: String,
    pub command: Vec<String>,
    pub run_as: String,
    pub autostart: bool,
    pub restart_on_crash: bool,
    pub ready_line: Option<String>,
    /// Rust WebRCON on this port, kept on 127.0.0.1 by the agent (None: no RCON).
    pub rcon_port: Option<u16>,
    /// The first instance's game and ports (see InstanceSpec).
    #[serde(default)]
    pub game: String,
    #[serde(default)]
    pub ports: Vec<Port>,
    #[serde(default)]
    pub isolation: Isolation,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserInfo {
    pub name: String,
    pub uid: u32,
    pub home: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PowerAction {
    Reboot,
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    Stats(Stats),
    Server(ServerStatus),
    Job(JobEvent),
    /// Instances were added, changed or removed: ask ListInstances again.
    Instances,
    Alert(Alert),
    Chat(ChatMessage),
    /// Schedules changed or one ran: ask ListSchedules again.
    Schedules,
}

/// A scheduled action on an instance.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Schedule {
    #[serde(default)]
    pub id: String,
    pub instance: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// What it does: {"kind": "restart" | "start" | "stop" | "backup" | "update" | "wipe" | "command", …}
    /// backup: "scope"; update: "only_if_new", "backup_first"; wipe: "blueprints", "seed", "backup_first",
    /// "update_first"; command: "command".
    pub action: serde_json::Value,
    pub when: When,
    /// Minutes before it, when players are warned in game (restart, stop, update, wipe): e.g. [15, 5, 1].
    #[serde(default)]
    pub warn_minutes: Vec<u32>,
    /// The warning; "{minutes}" and "{action}" are filled in. Empty: the usual one.
    #[serde(default)]
    pub warn_message: String,
    /// Filled in by the device.
    #[serde(default)]
    pub next_unix: Option<u64>,
    #[serde(default)]
    pub last_unix: Option<u64>,
    #[serde(default)]
    pub last_result: Option<String>,
}

fn yes() -> bool {
    true
}

/// When a schedule runs, in the device's local time.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct When {
    /// "HH:MM".
    #[serde(default)]
    pub time: String,
    /// Weekdays, 1 = Monday … 7 = Sunday; empty: every day.
    #[serde(default)]
    pub days: Vec<u8>,
    /// With one weekday: only its n-th in the month (1 = the first: Rust's forced wipe is the first Thursday).
    #[serde(default)]
    pub nth: Option<u8>,
    /// Instead of a time: every so many hours (from the last run).
    #[serde(default)]
    pub every_hours: Option<u32>,
}

/// Where alerts go and which ones are raised.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AlertSettings {
    #[serde(default)]
    pub discord_url: String,
    /// Any URL: gets a JSON POST {device, instance, kind, message, time}.
    #[serde(default)]
    pub webhook_url: String,
    #[serde(default = "yes")]
    pub crash: bool,
    /// A server that should be running and isn't after a restart, update or wipe.
    #[serde(default = "yes")]
    pub not_back: bool,
    #[serde(default = "yes")]
    pub task_failed: bool,
    /// A disk this full (percent; 0: off).
    #[serde(default = "disk_default")]
    pub disk_percent: u8,
    /// This hot (°C; 0: off).
    #[serde(default = "temp_default")]
    pub temp_c: u8,
    #[serde(default = "yes")]
    pub update_available: bool,
}

fn disk_default() -> u8 {
    90
}
fn temp_default() -> u8 {
    80
}

impl Default for AlertSettings {
    fn default() -> Self {
        AlertSettings { discord_url: String::new(), webhook_url: String::new(), crash: true, not_back: true, task_failed: true, disk_percent: 90, temp_c: 80, update_available: true }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Alert {
    pub id: u64,
    pub time_unix: u64,
    /// "crash", "not_back", "task_failed", "disk", "temperature", "update_available", "agent_updated",
    /// "agent_rolled_back", "test". ("type" in JSON: events already use "kind".)
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub instance: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ChatMessage {
    pub instance: String,
    pub time_unix: u64,
    /// 0 global, 1 team, …: as the game says.
    #[serde(default)]
    pub channel: i64,
    pub steam_id: String,
    pub name: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct JobEvent {
    pub id: u64,
    pub line: Option<String>,
    pub progress: Option<f32>,
    pub done: bool,
    pub ok: bool,
    pub result: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerState {
    NotConfigured,
    Stopped,
    Starting,
    Running,
    Stopping,
    Crashed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerStatus {
    /// The instance this is about.
    #[serde(default)]
    pub instance: String,
    pub state: ServerState,
    pub pid: Option<u32>,
    pub since_unix: u64,
    pub last_exit: Option<String>,
    pub autostart: bool,
    pub restart_on_crash: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Stats {
    pub time_unix: u64,
    pub system: SystemStats,
    /// Each running instance's process and game figures.
    #[serde(default)]
    pub instances: Vec<InstanceStats>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InstanceStats {
    pub id: String,
    pub process: Option<ProcessStats>,
    pub game: Option<GameStats>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SystemStats {
    pub cpu_percent: f32,
    /// One figure per logical CPU (thread).
    pub cpu_cores: Vec<f32>,
    /// Physical cores, when the device says (0: unknown). Older agents don't send it.
    #[serde(default)]
    pub cpu_physical: u32,
    pub load: [f32; 3],
    pub mem_total: u64,
    pub mem_available: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    pub temp_c: Option<f32>,
    pub uptime_secs: u64,
    pub net_rx_bps: u64,
    pub net_tx_bps: u64,
    pub disks: Vec<DiskStats>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiskStats {
    pub mount: String,
    pub total: u64,
    pub used: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProcessStats {
    pub pid: u32,
    pub rss: u64,
    pub swap: u64,
    pub cpu_percent: f32,
    pub threads: u32,
    pub uptime_secs: u64,
}

/// What the game itself reports (Rust: `serverinfo` over local RCON).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GameStats {
    pub fps: Option<f32>,
    pub players: Option<u32>,
    pub max_players: Option<u32>,
    pub queued: Option<u32>,
    pub entities: Option<u64>,
    pub managed_memory_mb: Option<u64>,
    pub hostname: Option<String>,
    pub map: Option<String>,
    pub protocol: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_unix: u64,
    /// Unix permission bits (e.g. 0o644).
    #[serde(default)]
    pub mode: u32,
    /// A symbolic link (`is_dir` and `size` describe what it points to).
    #[serde(default)]
    pub is_link: bool,
}

/// The fingerprint in a short, readable form: 4 groups of 4 hex digits.
pub fn short_fp(fp: &str) -> String {
    fp.chars().take(16).collect::<Vec<_>>().chunks(4).map(|c| c.iter().collect::<String>()).collect::<Vec<_>>().join("-").to_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every event survives JSON both ways (an event's fields mustn't clash with its "kind" tag).
    #[test]
    fn events_round_trip() {
        let evs = vec![
            Event::Alert(Alert { id: 1, time_unix: 2, kind: "crash".into(), instance: Some("a".into()), message: "m".into() }),
            Event::Chat(ChatMessage { instance: "a".into(), time_unix: 1, channel: 0, steam_id: "7".into(), name: "n".into(), message: "hi".into() }),
            Event::Schedules,
            Event::Instances,
            Event::Job(JobEvent { id: 3, line: Some("x".into()), ..Default::default() }),
        ];
        for ev in evs {
            let m = Msg::Event { ev };
            let t = serde_json::to_string(&m).unwrap();
            let back: Msg = serde_json::from_str(&t).unwrap_or_else(|e| panic!("{t}: {e}"));
            assert_eq!(serde_json::to_string(&back).unwrap(), t);
        }
        // and the new ops parse as the manager will send them
        for op in [
            r#"{"op":"save_schedule","schedule":{"instance":"a","action":{"kind":"restart"},"when":{"time":"06:00"},"warn_minutes":[10,1]}}"#,
            r#"{"op":"wipe","instance":"a","blueprints":true,"seed":"random"}"#,
            r#"{"op":"set_alert_settings","settings":{"discord_url":"https://x"}}"#,
            r#"{"op":"agent_update_check"}"#,
            r#"{"op":"mods_install","instance":"a"}"#,
            r#"{"op":"set_mods_settings","instance":"a","changes":{"Watchers.ScriptWatchers":false}}"#,
            r#"{"op":"plugin_action","instance":"a","file":"Kits.cs","action":"reload"}"#,
            r#"{"op":"sandbox_support"}"#,
        ] {
            serde_json::from_str::<Op>(op).unwrap_or_else(|e| panic!("{op}: {e}"));
        }
    }
    

    /// Instances saved by an earlier agent, or sent by an earlier manager, stay what they were.
    #[test]
    fn instances_without_isolation_are_processes() {
        let old: InstanceSpec = serde_json::from_str(r#"{"name":"a","game":"rust","dir":"/srv/a","command":["./start.sh"]}"#).unwrap();
        assert!(old.isolation == Isolation::Process && old.network == Network::default());
        let new: InstanceSpec = serde_json::from_str(r#"{"name":"a","game":"rust","dir":"/srv/a","command":["./start.sh"],"isolation":"sandbox","network":{"address":"192.168.88.21"}}"#).unwrap();
        assert!(new.isolation == Isolation::Sandbox && new.network.address == "192.168.88.21" && new.network.vlan == 0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn frames_round_trip() {
        let (mut a, mut b) = tokio::io::duplex(1 << 16);
        write_frame(&mut a, &Frame::Msg(Msg::Req { id: 7, op: Op::ListDir { path: "/x".into() } })).await.unwrap();
        write_frame(&mut a, &Frame::Data(3, b"hello".to_vec())).await.unwrap();
        match read_frame(&mut b).await.unwrap() {
            Frame::Msg(Msg::Req { id: 7, op: Op::ListDir { path } }) => assert_eq!(path, "/x"),
            f => panic!("{f:?}"),
        }
        match read_frame(&mut b).await.unwrap() {
            Frame::Data(3, d) => assert_eq!(d, b"hello"),
            f => panic!("{f:?}"),
        }
    }
}
