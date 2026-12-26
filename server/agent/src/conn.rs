//! One manager connection: hello, then pairing (unknown managers) or login (paired managers), then requests,
//! stats, and terminal streams. Nothing but pairing is possible before login, and nothing at all from a manager
//! that isn't paired.

use crate::files::Files;
use crate::server::Server;
use crate::state::State;
use crate::Agent;
use satellite_proto::pairing::{device_respond, DevicePending};
use satellite_proto::{read_frame, write_frame, Event, Frame, InstanceSpec, JobEvent, Mode, Msg, Op, PowerAction, StreamKind, PROTOCOL_VERSION};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Failed logins and pairing attempts per address: after 3 failures, a growing wait (5 s, 10 s, ... up to 15 min).
#[derive(Default)]
pub struct Throttle {
    map: Mutex<HashMap<IpAddr, (u32, Instant)>>,
}

impl Throttle {
    pub fn wait(&self, ip: IpAddr) -> Option<u64> {
        let m = self.map.lock().unwrap();
        let (_, until) = m.get(&ip)?;
        let now = Instant::now();
        (*until > now).then(|| (*until - now).as_secs() + 1)
    }
    pub fn fail(&self, ip: IpAddr) {
        let mut m = self.map.lock().unwrap();
        let e = m.entry(ip).or_insert((0, Instant::now()));
        e.0 += 1;
        if e.0 >= 3 {
            let secs = (5u64 << (e.0 - 3).min(8)).min(900);
            e.1 = Instant::now() + Duration::from_secs(secs);
        }
    }
    pub fn ok(&self, ip: IpAddr) {
        self.map.lock().unwrap().remove(&ip);
    }
}

type Tx = mpsc::Sender<Frame>;

/// Where the manager puts a new agent before there are any instances (their folder is where it goes otherwise).
const EARLY_UPDATE: &str = "/.satellite-agent-update";

struct Upload {
    file: tokio::fs::File,
    part: std::path::PathBuf,
    dest: std::path::PathBuf,
    size: u64,
    got: u64,
    hash: Sha256,
}

enum Stream {
    Console(JoinHandle<()>, Arc<Server>),
    Shell { pty: Arc<crate::pty::Pty>, pid: u32, task: JoinHandle<()> },
}

pub async fn handle<S>(agent: Arc<Agent>, tls: S, peer: SocketAddr, manager_fp: String) -> anyhow::Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (mut rd, mut wr) = tokio::io::split(tls);
    let (tx, mut rx) = mpsc::channel::<Frame>(256);
    let writer = tokio::spawn(async move {
        while let Some(f) = rx.recv().await {
            if write_frame(&mut wr, &f).await.is_err() {
                break;
            }
        }
    });
    let ip = peer.ip();
    let mut c = Conn {
        agent: agent.clone(),
        tx: tx.clone(),
        ip,
        manager_fp: manager_fp.clone(),
        client_name: String::new(),
        known: agent.state.is_trusted(&manager_fp),
        just_paired: false,
        user: None,
        login_mark: None,
        pending: None,
        streams: HashMap::new(),
        uploads: HashMap::new(),
        downloads: HashMap::new(),
        jobs: HashMap::new(),
        next_job: 1,
        stats_task: None,
        status_task: None,
        peer: None,
    };

    // Unauthenticated connections get 2 minutes; then they must have logged in.
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut look = tokio::time::interval(Duration::from_secs(2));
    look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let result = 'conn: loop {
        let f = {
            // (kept across the looks: a frame can be half read)
            let next = read_frame(&mut rd);
            tokio::pin!(next);
            loop {
                tokio::select! {
                    f = &mut next => match f {
                        Ok(f) => break f,
                        Err(_) => break 'conn Ok(()),
                    },
                    _ = look.tick() => {
                        if c.user.is_none() && c.peer.is_none() && Instant::now() > deadline {
                            break 'conn Ok(());
                        }
                        // unpaired, or the password changed, since it logged in
                        if let Some(why) = c.ended() {
                            agent.state.audit(&c.who(), &format!("connection ended: {why}"));
                            let _ = c.tx.send(Frame::Msg(Msg::Error { msg: why.into() })).await;
                            break 'conn Ok(());
                        }
                    }
                }
            }
        };
        if let Some(why) = c.ended() {
            let _ = c.tx.send(Frame::Msg(Msg::Error { msg: why.into() })).await;
            break Ok(());
        }
        if let Err(e) = c.on_frame(f).await {
            let _ = c.tx.send(Frame::Msg(Msg::Error { msg: e.to_string() })).await;
            break Err(e);
        }
    };
    c.close();
    drop(c);
    drop(tx);
    let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
    result
}

struct Conn {
    agent: Arc<Agent>,
    tx: Tx,
    ip: IpAddr,
    manager_fp: String,
    client_name: String,
    known: bool,
    just_paired: bool,
    user: Option<String>,
    /// The account as it was at login (see State::login_mark): when it changes, this login is over.
    login_mark: Option<String>,
    /// A pairing in progress: the code it was started with, and the tries left after it.
    pending: Option<(DevicePending, String, u32)>,
    streams: HashMap<u32, Stream>,
    uploads: HashMap<u32, Upload>,
    /// Files being sent to the manager.
    downloads: HashMap<u32, JoinHandle<()>>,
    /// Stop switches of running file jobs.
    jobs: HashMap<u64, Arc<std::sync::atomic::AtomicBool>>,
    next_job: u64,
    stats_task: Option<JoinHandle<()>>,
    status_task: Option<JoinHandle<()>>,
    /// Another device sending an instance (see peer.rs): only its data and end can follow.
    peer: Option<crate::peer::Receiving>,
}

impl Conn {
    async fn send(&self, m: Msg) {
        let _ = self.tx.send(Frame::Msg(m)).await;
    }

    fn state(&self) -> &State {
        &self.agent.state
    }

    fn who(&self) -> String {
        format!("{}@{} ({})", self.user.as_deref().unwrap_or("-"), self.ip, satellite_proto::short_fp(&self.manager_fp))
    }

    /// Why this connection can't go on, if so: its manager was unpaired, or its account's password changed.
    fn ended(&self) -> Option<&'static str> {
        if self.known && !self.state().is_trusted(&self.manager_fp) {
            return Some("this manager was unpaired on the device");
        }
        match &self.user {
            Some(u) if self.state().login_mark(u) != self.login_mark => Some("the password was changed: log in again"),
            _ => None,
        }
    }

    fn logged_in(&mut self, user: String) {
        self.login_mark = self.state().login_mark(&user);
        self.user = Some(user);
    }

    /// Until setup is finished the agent is root, whatever mode will be chosen: a manager then only gets what setup
    /// needs, or it could take full-system mode without the device's say-so.
    fn allowed_before_setup(&self, op: &Op) -> anyhow::Result<()> {
        if self.agent.cfg.mode.is_some() {
            return Ok(());
        }
        let user_ok = |user: &str| match crate::setup::list_users().iter().any(|u| u.name == user) {
            true => Ok(()),
            false => Err(anyhow::anyhow!("{user} isn't an ordinary account on this device")),
        };
        match op {
            Op::Info | Op::ListUsers | Op::ListDir { .. } | Op::FixPageSize | Op::Power { .. } | Op::SetupApply { .. } | Op::ChangePassword { .. } | Op::StopJob { .. } => Ok(()),
            // only looking, at the agent's own things
            Op::ListInstances | Op::SandboxSupport | Op::ServerStatus { .. } | Op::GetServerOptions { .. } | Op::Stats { .. } | Op::StatsHistory { .. } | Op::GetHistorySettings | Op::ListSchedules | Op::GetAlertSettings | Op::ListAlerts { .. } | Op::ListLogs { .. } | Op::ReadLog { .. } | Op::SearchLogs { .. } | Op::Diagnostics => Ok(()),
            // signed builds only, and only newer ones
            Op::AgentUpdateCheck { .. } | Op::AgentUpdateDownload { .. } => Ok(()),
            Op::AgentUpdateInstall { path, .. } if std::path::Path::new(path) == std::path::Path::new(EARLY_UPDATE) => Ok(()),
            Op::MakeDir { path } => {
                // (one that's there is fine: nothing happens then)
                let p = self.files().resolve_new_tree(path)?;
                if p.is_dir() { Ok(()) } else { crate::setup::place_for_setup(&p) }
            }
            Op::InstallPackage { archive, dest_parent, user, .. } => {
                user_ok(user)?;
                crate::setup::place_for_setup(&self.files().resolve(archive, true)?)?;
                crate::setup::place_for_setup(&self.files().resolve_new_tree(dest_parent)?)
            }
            Op::InstallRustServer { dir, user, .. } => {
                user_ok(user)?;
                crate::setup::place_for_setup(&self.files().resolve_new_tree(dir)?)
            }
            _ => anyhow::bail!("finish setup first"),
        }
    }

    /// Until setup is finished, only packages (and a new agent, whose signature is checked) can be sent.
    fn before_setup_only_here(&self, dest: &std::path::Path) -> anyhow::Result<()> {
        if self.agent.cfg.mode.is_some() || dest == std::path::Path::new(EARLY_UPDATE) {
            return Ok(());
        }
        let name = dest.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        if !(name.ends_with(".tar.gz") || name.ends_with(".tgz")) || dest.exists() && !dest.is_file() {
            anyhow::bail!("until setup is finished, only a server package (.tar.gz) can be sent");
        }
        crate::setup::place_for_setup(dest)
    }

    fn close(&mut self) {
        for (_, u) in self.uploads.drain() {
            let _ = std::fs::remove_file(&u.part);
        }
        for (_, d) in self.downloads.drain() {
            d.abort();
        }
        for (_, j) in self.jobs.drain() {
            j.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(mut p) = self.peer.take() {
            p.abort();
        }
        for (_, s) in self.streams.drain() {
            match s {
                Stream::Console(t, _) => t.abort(),
                Stream::Shell { pid, task, .. } => {
                    crate::pty::signal_group(pid, nix::sys::signal::Signal::SIGHUP);
                    task.abort();
                }
            }
        }
        if let Some(t) = self.stats_task.take() {
            t.abort();
        }
        if let Some(t) = self.status_task.take() {
            t.abort();
        }
    }

    async fn on_frame(&mut self, f: Frame) -> anyhow::Result<()> {
        let m = match f {
            Frame::Data(id, data) => {
                // an instance arriving from another device (after PeerHello)
                if id == 0 {
                    if let Some(p) = self.peer.as_mut() {
                        if let Err(e) = p.data(&data).await {
                            let mut p = self.peer.take().unwrap();
                            p.abort();
                            self.send(Msg::PeerResult { ok: false, msg: e.to_string(), id: String::new() }).await;
                            anyhow::bail!("{e}");
                        }
                        return Ok(());
                    }
                }
                if self.user.is_none() {
                    anyhow::bail!("not logged in");
                }
                if let Some(u) = self.uploads.get_mut(&id) {
                    u.got += data.len() as u64;
                    if u.got > u.size {
                        let u = self.uploads.remove(&id).unwrap();
                        let _ = tokio::fs::remove_file(&u.part).await;
                        self.send(Msg::UploadDone { id, ok: false, msg: "more data than announced".into() }).await;
                        return Ok(());
                    }
                    u.hash.update(&data);
                    if let Err(e) = u.file.write_all(&data).await {
                        let u = self.uploads.remove(&id).unwrap();
                        let _ = tokio::fs::remove_file(&u.part).await;
                        self.send(Msg::UploadDone { id, ok: false, msg: format!("writing failed: {e}") }).await;
                    }
                    return Ok(());
                }
                match self.streams.get(&id) {
                    Some(Stream::Console(_, s)) => {
                        s.input(&data).await;
                    }
                    Some(Stream::Shell { pty, .. }) => {
                        let _ = pty.write_all(&data).await;
                    }
                    None => {}
                }
                return Ok(());
            }
            Frame::Msg(m) => m,
        };
        // a connection from another device sending an instance can do nothing else
        if self.peer.is_some() && !matches!(m, Msg::PeerEnd { .. }) {
            anyhow::bail!("unexpected message during a transfer");
        }
        match m {
            Msg::PeerHello { token, bytes } => {
                if self.user.is_some() || self.peer.is_some() {
                    anyhow::bail!("not a transfer connection");
                }
                // the device's certificate must be the one the manager announced, with the token it gave
                let spec = match self.agent.peers.take(&token, &self.manager_fp) {
                    Ok(s) => s,
                    Err(e) => {
                        self.send(Msg::PeerResult { ok: false, msg: e.to_string(), id: String::new() }).await;
                        anyhow::bail!("refused a transfer from {}: {e}", self.ip);
                    }
                };
                match crate::peer::Receiving::start(&self.files(), spec.clone()) {
                    Ok(r) => {
                        self.state().audit(&format!("device {}@{}", satellite_proto::short_fp(&self.manager_fp), self.ip), &format!("receiving instance {} ({} MB) into {}", spec.name, bytes / 1_000_000, spec.dir));
                        self.peer = Some(r);
                    }
                    Err(e) => {
                        self.send(Msg::PeerResult { ok: false, msg: e.to_string(), id: String::new() }).await;
                        anyhow::bail!("{e}");
                    }
                }
            }
            Msg::PeerEnd { sha256 } => {
                let Some(r) = self.peer.take() else { anyhow::bail!("no transfer in progress") };
                match r.finish(&sha256).await {
                    Ok(spec) => {
                        self.state().audit(&format!("device {}", satellite_proto::short_fp(&self.manager_fp)), &format!("received instance {} ({})", spec.name, spec.id));
                        self.send(Msg::PeerResult { ok: true, msg: String::new(), id: spec.id }).await;
                    }
                    Err(e) => self.send(Msg::PeerResult { ok: false, msg: e.to_string(), id: String::new() }).await,
                }
            }
            Msg::Hello { proto, client } => {
                if proto != PROTOCOL_VERSION {
                    anyhow::bail!("protocol version {proto} isn't supported (this agent speaks {PROTOCOL_VERSION}); update the agent or the manager");
                }
                self.client_name = client.chars().take(64).collect();
                let has_users = !self.state().users().is_empty();
                self.send(Msg::Welcome { agent: self.agent.info(), client_known: self.known, has_users }).await;
            }

            Msg::PairBegin { spake } => {
                if let Some(w) = self.agent.throttle.wait(self.ip) {
                    self.send(Msg::PairDone { ok: false, msg: format!("too many attempts: wait {w} s") }).await;
                    return Ok(());
                }
                // counted now, not when it turns out wrong: the reply already lets the other side check its guess
                let Some((code, left)) = self.state().pairing_try()? else {
                    self.send(Msg::PairDone { ok: false, msg: "pairing isn't open on this device. On the device, run:  sudo satellite-agent pair".into() }).await;
                    return Ok(());
                };
                self.agent.throttle.fail(self.ip);
                let (reply, mac, pending) = device_respond(&code, &spake, &self.agent.identity.fingerprint, &self.manager_fp)?;
                self.pending = Some((pending, code, left));
                self.send(Msg::PairReply { spake: reply, mac }).await;
            }
            Msg::PairConfirm { mac } => {
                let Some((pending, code, left)) = self.pending.take() else { anyhow::bail!("no pairing in progress") };
                if pending.confirm(&mac, &self.agent.identity.fingerprint, &self.manager_fp) {
                    if !self.state().pairing_take(&code) {
                        self.send(Msg::PairDone { ok: false, msg: "that code was used or ran out meanwhile: make a new one on the device (sudo satellite-agent pair)".into() }).await;
                        return Ok(());
                    }
                    self.state().add_manager(&self.manager_fp, &self.client_name)?;
                    self.agent.throttle.ok(self.ip);
                    self.known = true;
                    self.just_paired = true;
                    self.state().audit(&self.who(), &format!("paired manager '{}'", self.client_name));
                    self.send(Msg::PairDone { ok: true, msg: "paired".into() }).await;
                } else {
                    self.state().audit(&self.who(), "pairing failed: wrong code");
                    let msg = if left == 0 { "wrong code. Too many wrong codes: make a new one on the device (sudo satellite-agent pair)".to_string() } else { format!("wrong code ({left} tries left)") };
                    self.send(Msg::PairDone { ok: false, msg }).await;
                }
            }
            Msg::UploadBegin { id, path, size } => {
                if self.user.is_none() {
                    anyhow::bail!("not logged in");
                }
                let r: anyhow::Result<Upload> = async {
                    let dest = self.files().resolve_to_write(&path, false)?;
                    self.before_setup_only_here(&dest)?;
                    // in a user's folder, as that user; the name can't be guessed, so nothing waits there
                    let part = dest.with_file_name(crate::own::part_name(&dest.file_name().unwrap_or_default().to_string_lossy()));
                    let file = crate::own::as_owner(dest.parent().unwrap_or(std::path::Path::new("/")), || std::fs::OpenOptions::new().write(true).create_new(true).open(&part)).map_err(|e| anyhow::anyhow!("{path}: {e}"))?;
                    let file = tokio::fs::File::from_std(file);
                    Ok(Upload { file, part, dest, size, got: 0, hash: Sha256::new() })
                }
                .await;
                match r {
                    Ok(u) => {
                        self.state().audit(&self.who(), &format!("upload started: {} ({size} bytes)", u.dest.display()));
                        self.uploads.insert(id, u);
                    }
                    Err(e) => self.send(Msg::UploadDone { id, ok: false, msg: e.to_string() }).await,
                }
            }
            Msg::UploadEnd { id, sha256 } => {
                let Some(mut u) = self.uploads.remove(&id) else { return Ok(()) };
                let _ = u.file.flush().await;
                let _ = u.file.sync_all().await;
                drop(u.file);
                let got = hex::encode(u.hash.finalize());
                let (ok, msg) = if u.got != u.size {
                    (false, format!("incomplete: {} of {} bytes", u.got, u.size))
                } else if got != sha256.to_lowercase() {
                    (false, "the file arrived damaged (checksum mismatch)".into())
                } else {
                    match crate::own::as_owner(u.dest.parent().unwrap_or(std::path::Path::new("/")), || std::fs::rename(&u.part, &u.dest)) {
                        Ok(()) => (true, self.files().shown(&u.dest)),
                        Err(e) => (false, e.to_string()),
                    }
                };
                if !ok {
                    let _ = tokio::fs::remove_file(&u.part).await;
                }
                self.state().audit(&self.who(), &format!("upload {}: {}", if ok { "finished" } else { "failed" }, u.dest.display()));
                self.send(Msg::UploadDone { id, ok, msg }).await;
            }
            Msg::DownloadBegin { id, path } => {
                if self.user.is_none() {
                    anyhow::bail!("not logged in");
                }
                let r: anyhow::Result<(std::path::PathBuf, u64)> = (|| {
                    let p = self.files().resolve(&path, true)?;
                    let md = std::fs::metadata(&p)?;
                    if !md.is_file() {
                        anyhow::bail!("{} isn't a file", self.files().shown(&p));
                    }
                    Ok((p, md.len()))
                })();
                match r {
                    Err(e) => self.send(Msg::DownloadDone { id, ok: false, msg: e.to_string(), sha256: String::new() }).await,
                    Ok((p, size)) => {
                        self.state().audit(&self.who(), &format!("download: {}", p.display()));
                        self.send(Msg::DownloadStart { id, size }).await;
                        let tx = self.tx.clone();
                        let task = tokio::spawn(async move {
                            use tokio::io::AsyncReadExt;
                            let done = async {
                                let mut f = tokio::fs::File::open(&p).await?;
                                let mut hash = Sha256::new();
                                let mut buf = vec![0u8; 256 * 1024];
                                loop {
                                    let n = f.read(&mut buf).await?;
                                    if n == 0 {
                                        break;
                                    }
                                    hash.update(&buf[..n]);
                                    // waits when the manager is slower than the disk
                                    tx.send(Frame::Data(id, buf[..n].to_vec())).await.map_err(|_| anyhow::anyhow!("connection closed"))?;
                                }
                                anyhow::Ok(hex::encode(hash.finalize()))
                            }
                            .await;
                            let m = match done {
                                Ok(sha256) => Msg::DownloadDone { id, ok: true, msg: String::new(), sha256 },
                                Err(e) => Msg::DownloadDone { id, ok: false, msg: e.to_string(), sha256: String::new() },
                            };
                            let _ = tx.send(Frame::Msg(m)).await;
                        });
                        self.downloads.retain(|_, t| !t.is_finished());
                        self.downloads.insert(id, task);
                    }
                }
            }
            Msg::DownloadCancel { id } => {
                if let Some(t) = self.downloads.remove(&id) {
                    t.abort();
                }
            }
            Msg::PairReply { .. } | Msg::PairDone { .. } | Msg::Welcome { .. } | Msg::AuthOk { .. } | Msg::AuthFail { .. } | Msg::Resp { .. } | Msg::Event { .. } | Msg::StreamClosed { .. } | Msg::UploadDone { .. } | Msg::DownloadStart { .. } | Msg::DownloadDone { .. } | Msg::PeerResult { .. } | Msg::Error { .. } => {
                anyhow::bail!("unexpected message");
            }

            Msg::SetupUser { user, password } => {
                if !self.just_paired || !self.state().users().is_empty() {
                    anyhow::bail!("accounts can only be created right after pairing a new device");
                }
                let user = user.trim().to_string();
                if user.is_empty() || user.len() > 64 || password.len() < 8 || password.len() > 1024 {
                    self.send(Msg::AuthFail { msg: "a user name, and a password of at least 8 characters".into(), retry_after_secs: 0 }).await;
                    return Ok(());
                }
                let st = self.agent.clone();
                let (u, p) = (user.clone(), password);
                tokio::task::spawn_blocking(move || st.state.set_password(&u, &p)).await??;
                self.logged_in(user);
                self.state().audit(&self.who(), "created the account");
                self.after_login().await;
            }
            Msg::Login { user, password } => {
                if !self.known || !self.state().is_trusted(&self.manager_fp) {
                    anyhow::bail!("this manager isn't paired with this device");
                }
                if let Some(w) = self.agent.throttle.wait(self.ip) {
                    self.send(Msg::AuthFail { msg: format!("too many failed logins: wait {w} s"), retry_after_secs: w }).await;
                    return Ok(());
                }
                let st = self.agent.clone();
                let (u, p) = (user.clone(), password);
                let ok = tokio::task::spawn_blocking(move || st.state.check_password(&u, &p)).await?;
                if ok {
                    self.agent.throttle.ok(self.ip);
                    self.logged_in(user);
                    self.state().audit(&self.who(), "logged in");
                    self.after_login().await;
                } else {
                    self.agent.throttle.fail(self.ip);
                    self.state().audit(&format!("{user}@{}", self.ip), "login failed");
                    let w = self.agent.throttle.wait(self.ip).unwrap_or(0);
                    self.send(Msg::AuthFail { msg: "wrong user name or password".into(), retry_after_secs: w }).await;
                }
            }

            Msg::Req { id, op } => {
                if self.user.is_none() {
                    anyhow::bail!("not logged in");
                }
                let (ok, data, error) = match self.op(op).await {
                    Ok(v) => (true, v, None),
                    Err(e) => (false, serde_json::Value::Null, Some(e.to_string())),
                };
                self.send(Msg::Resp { id, ok, data, error }).await;
            }

            Msg::StreamOpen { id, kind, cols, rows, instance } => {
                if self.user.is_none() {
                    anyhow::bail!("not logged in");
                }
                if let Err(e) = self.open_stream(id, kind, cols, rows, &instance).await {
                    self.send(Msg::StreamClosed { id, reason: e.to_string() }).await;
                }
            }
            Msg::StreamResize { id, cols, rows } => match self.streams.get(&id) {
                Some(Stream::Shell { pty, .. }) => pty.resize(cols, rows),
                Some(Stream::Console(_, s)) => s.resize(cols, rows),
                None => {}
            },
            Msg::StreamClose { id } => {
                if let Some(s) = self.streams.remove(&id) {
                    match s {
                        Stream::Console(t, _) => t.abort(),
                        Stream::Shell { pid, task, .. } => {
                            crate::pty::signal_group(pid, nix::sys::signal::Signal::SIGHUP);
                            task.abort();
                        }
                    }
                }
            }
        }
        Ok(())
    }

    async fn after_login(&mut self) {
        let user = self.user.clone().unwrap_or_default();
        self.send(Msg::AuthOk { user }).await;
        // every instance's status now, then changes as they happen (and when instances come and go)
        let reg = crate::instances::reg();
        let mut rx = reg.changes.subscribe();
        for s in reg.all() {
            self.send(Msg::Event { ev: Event::Server(s.status()) }).await;
        }
        let tx = self.tx.clone();
        // and the device's own events: alerts, chat, schedules
        let mut dev = crate::events::subscribe();
        self.status_task = Some(tokio::spawn(async move {
            loop {
                let ev = tokio::select! {
                    r = rx.recv() => match r {
                        Ok(crate::instances::Change::Status(st)) => Event::Server(st),
                        Ok(crate::instances::Change::List) => Event::Instances,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => Event::Instances,
                        Err(_) => return,
                    },
                    r = dev.recv() => match r {
                        Ok(ev) => ev,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => return,
                    },
                };
                if tx.send(Frame::Msg(Msg::Event { ev })).await.is_err() {
                    return;
                }
            }
        }));
    }

    fn setup_only(&self) -> anyhow::Result<()> {
        if self.agent.cfg.mode.is_some() {
            anyhow::bail!("setup is finished. To change the mode or server, run on the device:  sudo satellite-agent reset-setup");
        }
        Ok(())
    }

    fn server(&self, id: &str) -> anyhow::Result<Arc<Server>> {
        crate::instances::reg().get(id)
    }

    fn files(&self) -> Files {
        // server-only mode: the instances' folder is all the manager can reach; full mode: relative paths start there
        let r = crate::instances::reg().root();
        let root = if r.as_os_str().is_empty() || self.agent.cfg.mode.is_none() { "/".into() } else { r };
        // until setup is finished the agent runs as root and the manager that set it up can reach everything
        Files { mode: self.agent.cfg.mode.unwrap_or(Mode::Full), root, trash_fallback: self.agent.cfg.state_dir.join("trash") }
    }

    /// Runs a file job in the background; its progress and result arrive as Job events.
    fn spawn_job(&mut self, work: impl FnOnce(&Files, &(dyn Fn(JobEvent) + Send + Sync), &std::sync::atomic::AtomicBool) -> anyhow::Result<serde_json::Value> + Send + 'static) -> serde_json::Value {
        let id = self.next_job;
        self.next_job += 1;
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.jobs.insert(id, stop.clone());
        let tx = self.tx.clone();
        let files = self.files();
        tokio::spawn(async move {
            let t2 = tx.clone();
            let r = tokio::task::spawn_blocking(move || {
                let emit = move |mut e: JobEvent| {
                    e.id = id;
                    let _ = t2.try_send(Frame::Msg(Msg::Event { ev: Event::Job(e) }));
                };
                work(&files, &emit, &stop)
            })
            .await
            .unwrap_or_else(|e| Err(anyhow::anyhow!("{e}")));
            let ev = match r {
                Ok(v) => JobEvent { id, done: true, ok: true, result: Some(v), ..Default::default() },
                Err(e) => JobEvent { id, done: true, ok: false, line: Some(e.to_string()), ..Default::default() },
            };
            let _ = tx.send(Frame::Msg(Msg::Event { ev: Event::Job(ev) })).await;
        });
        serde_json::json!({ "job": id })
    }

    /// Like spawn_job, for work that's async (RCON, SteamCMD, waiting for a server). Not stoppable.
    fn spawn_task<F>(&mut self, work: impl FnOnce(Arc<dyn Fn(JobEvent) + Send + Sync>) -> F) -> serde_json::Value
    where
        F: std::future::Future<Output = anyhow::Result<serde_json::Value>> + Send + 'static,
    {
        let id = self.next_job;
        self.next_job += 1;
        let tx = self.tx.clone();
        let t2 = tx.clone();
        let emit: Arc<dyn Fn(JobEvent) + Send + Sync> = Arc::new(move |mut e: JobEvent| {
            e.id = id;
            let _ = t2.try_send(Frame::Msg(Msg::Event { ev: Event::Job(e) }));
        });
        let fut = work(emit);
        tokio::spawn(async move {
            // in a task of its own: if it breaks, the manager hears that too, and doesn't wait for ever
            let r = tokio::spawn(fut).await.unwrap_or_else(|e| Err(anyhow::anyhow!("something went wrong on the device: {e}")));
            let ev = match r {
                Ok(v) => JobEvent { id, done: true, ok: true, result: Some(v), ..Default::default() },
                Err(e) => JobEvent { id, done: true, ok: false, line: Some(e.to_string()), ..Default::default() },
            };
            let _ = tx.send(Frame::Msg(Msg::Event { ev: Event::Job(ev) })).await;
        });
        serde_json::json!({ "job": id })
    }

    async fn op(&mut self, op: Op) -> anyhow::Result<serde_json::Value> {
        let who = self.who();
        self.allowed_before_setup(&op)?;
        Ok(match op {
            Op::Info => serde_json::to_value(self.agent.info())?,
            Op::ServerStatus { instance } => serde_json::to_value(self.server(&instance)?.status())?,
            Op::ServerStart { instance } => {
                let s = self.server(&instance)?;
                s.start()?;
                self.state().audit(&who, &format!("start {}", s.id));
                serde_json::Value::Null
            }
            Op::ServerStop { instance } => {
                let s = self.server(&instance)?;
                s.stop()?;
                self.state().audit(&who, &format!("stop {}", s.id));
                serde_json::Value::Null
            }
            Op::ServerRestart { instance } => {
                let s = self.server(&instance)?;
                s.restart()?;
                self.state().audit(&who, &format!("restart {}", s.id));
                serde_json::Value::Null
            }
            Op::ServerKill { instance } => {
                let s = self.server(&instance)?;
                s.kill()?;
                self.state().audit(&who, &format!("kill {}", s.id));
                serde_json::Value::Null
            }
            Op::GetServerOptions { instance } => serde_json::to_value(self.server(&instance)?.options())?,
            Op::SetServerOptions { instance, autostart, restart_on_crash } => {
                let s = self.server(&instance)?;
                s.set_options(autostart, restart_on_crash)?;
                self.state().audit(&who, &format!("{} options autostart={autostart:?} restart_on_crash={restart_on_crash:?}", s.id));
                serde_json::to_value(s.options())?
            }
            Op::ListInstances => {
                let reg = crate::instances::reg();
                let files = self.files();
                let list: Vec<serde_json::Value> = reg
                    .all()
                    .iter()
                    .map(|s| {
                        let spec = s.spec();
                        let mut v = serde_json::to_value(&spec).unwrap_or_default();
                        v["dir_shown"] = files.shown(std::path::Path::new(&spec.dir)).into();
                        v["status"] = serde_json::to_value(s.status()).unwrap_or_default();
                        v
                    })
                    .collect();
                // the agent's own user: what every instance runs as in server-only mode
                let me = nix::unistd::User::from_uid(nix::unistd::geteuid()).ok().flatten().map(|u| u.name).unwrap_or_default();
                serde_json::json!({ "root": files.shown(&reg.root()), "root_real": reg.root(), "arch": std::env::consts::ARCH, "agent_user": me, "limits": crate::limits::support(), "threads": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1), "mem_total": crate::stats::mem_total(), "instances": list })
            }
            Op::CreateInstance { spec } => {
                self.require_setup()?;
                // a folder that isn't there yet is made (an empty instance, filled through Files later)
                let made = match self.files().new_dir(&spec.dir) {
                    Ok(p) => {
                        if crate::pty::is_root() && !spec.run_as.is_empty() {
                            crate::own::folder_for(&p, crate::setup::owner_ids(&spec.run_as)?)?;
                        }
                        Some(p)
                    }
                    Err(_) => None,
                };
                let spec = self.with_real_dir(spec)?;
                let r = match crate::instances::reg().create(spec) {
                    Ok(r) => r,
                    Err(e) => {
                        if let Some(p) = made {
                            let _ = std::fs::remove_dir(p);
                        }
                        return Err(e);
                    }
                };
                self.state().audit(&who, &format!("created instance {} in {}", r.id, r.dir));
                serde_json::to_value(r)?
            }
            Op::UpdateInstance { id, spec } => {
                let spec = self.with_real_dir(spec)?;
                let r = crate::instances::reg().update(&id, spec)?;
                self.state().audit(&who, &format!("changed instance {id}"));
                serde_json::to_value(r)?
            }
            Op::DeleteInstance { id, trash_files } => {
                let spec = crate::instances::reg().remove(&id)?;
                self.state().audit(&who, &format!("removed instance {id}{}", if trash_files { " and trashed its folder" } else { "" }));
                if trash_files {
                    let f = self.files();
                    let shown = f.shown(std::path::Path::new(&spec.dir));
                    f.trash(&[shown])?;
                }
                serde_json::Value::Null
            }
            Op::CopyInstance { id, name, dir, ports, identity } => {
                let src = self.server(&id)?;
                if !identity.is_empty() {
                    crate::instances::reg().identity_free(&identity)?;
                }
                if src.pid().is_some() {
                    anyhow::bail!("stop {} before copying it (a running server's files change while they're read)", src.name());
                }
                crate::games::check_ports(&ports)?;
                let hold = src.hold("being copied")?;
                self.state().audit(&who, &format!("copying instance {id} to {dir}"));
                self.spawn_job(move |files, emit, stop| {
                    let _hold = hold;
                    let mut spec = src.spec();
                    let to = files.free_dir(&dir)?;
                    let from = src.dir().canonicalize()?;
                    let whose = if crate::pty::is_root() { Some(crate::setup::owner_ids(&spec.run_as)?) } else { None };
                    // the folder is made for the server's user, who then fills it
                    crate::own::make_dirs(&to, whose)?;
                    let total = crate::fileops::tree_size(&from).max(1);
                    let mut done = 0u64;
                    let mut last = Instant::now();
                    emit(JobEvent { line: Some(format!("Copying {} ({} MB)", src.name(), total / 1_000_000)), ..Default::default() });
                    let r = crate::fileops::copy_into(&from, &to, (whose, whose), &mut |n| {
                        done += n;
                        if last.elapsed() > Duration::from_millis(300) {
                            last = Instant::now();
                            emit(JobEvent { progress: Some(done as f32 / total as f32), ..Default::default() });
                        }
                    }, stop);
                    if let Err(e) = r {
                        let _ = crate::files::remove_tree(&to);
                        return Err(e);
                    }
                    spec.id = identity;
                    spec.name = name;
                    spec.dir = to.to_string_lossy().into();
                    spec.ports = ports;
                    // (an address is only one server's)
                    spec.network = Default::default();
                    spec.autostart = false;
                    match crate::instances::reg().create(spec) {
                        Ok(s) => Ok(serde_json::to_value(s)?),
                        Err(e) => {
                            let _ = crate::files::remove_tree(&to);
                            Err(e)
                        }
                    }
                })
            }
            Op::SandboxSupport => tokio::task::spawn_blocking(crate::sandbox::support).await?,
            Op::SuggestPorts { game } => serde_json::to_value(crate::instances::reg().suggest_ports(&game)?)?,
            // ---- agent updates ----
            Op::AgentUpdateCheck { repo } => tokio::task::spawn_blocking(move || crate::update::check(&repo)).await??,
            Op::AgentUpdateDownload { repo, tag } => {
                crate::update::ready_here()?;
                self.state().audit(&who, &format!("agent update from GitHub {}", if tag.is_empty() { "(latest)" } else { &tag }));
                let state_dir = self.agent.cfg.state_dir.clone();
                self.spawn_job(move |_, emit, _| {
                    emit(JobEvent { line: Some("Downloading the signed agent from GitHub".into()), ..Default::default() });
                    let v = crate::update::download(&state_dir, &repo, &tag, &|done, total| {
                        if let Some(t) = total {
                            emit(JobEvent { progress: Some(done as f32 / t as f32), ..Default::default() });
                        }
                    })?;
                    emit(JobEvent { line: Some(format!("Checked: version {v}. Installing; the agent restarts in a moment")), ..Default::default() });
                    Ok(serde_json::json!({ "version": v }))
                })
            }
            Op::AgentUpdateInstall { path, signature } => {
                let p = self.files().resolve(&path, true)?;
                let state_dir = self.agent.cfg.state_dir.clone();
                let v = tokio::task::spawn_blocking(move || -> anyhow::Result<String> {
                    let data = std::fs::read(&p)?;
                    let r = crate::update::stage(&state_dir, &data, &signature);
                    let _ = crate::files::remove_tree(&p);
                    r
                })
                .await??;
                self.state().audit(&who, &format!("agent update to {v} sent by the manager: checked, installing"));
                serde_json::json!({ "version": v })
            }
            // ---- backups ----
            Op::ListBackups { instance } => {
                let s = self.server(&instance)?;
                let files = self.files();
                let list: Vec<crate::backups::Meta> = crate::backups::list(&s.id)
                    .into_iter()
                    .map(|mut m| {
                        m.path_shown = Some(files.shown(&crate::backups::dir_for(&s.id).join(&m.name)));
                        m
                    })
                    .collect();
                serde_json::json!({ "backups": list, "folder": files.shown(&crate::backups::dir_for(&s.id)), "keep": s.spec().keep_backups })
            }
            Op::CreateBackup { instance, scope, label } => {
                let s = self.server(&instance)?;
                self.state().audit(&who, &format!("backup of {}", s.id));
                self.spawn_task(move |emit| async move { Ok(serde_json::to_value(crate::backups::create(&s, &scope, "manual", &label, &*emit).await?)?) })
            }
            Op::RestoreBackup { instance, name } => {
                let s = self.server(&instance)?;
                if s.pid().is_some() {
                    anyhow::bail!("stop {} first: a backup goes back only while it's stopped", s.name());
                }
                self.state().audit(&who, &format!("restoring backup {name} into {}", s.id));
                self.spawn_task(move |emit| async move { crate::backups::restore(&s, &name, &*emit).await })
            }
            Op::DeleteBackup { instance, name } => {
                let s = self.server(&instance)?;
                crate::backups::delete(&s.id, &name)?;
                self.state().audit(&who, &format!("deleted backup {name} of {}", s.id));
                serde_json::Value::Null
            }
            // ---- the game ----
            Op::GameUpdateCheck { instance } => {
                let s = self.server(&instance)?;
                crate::game::check(&s).await?
            }
            Op::RustBranches { user } => {
                self.require_setup()?;
                self.steam_user(&user)?;
                self.spawn_task(move |emit| async move {
                    let emit = &*emit;
                    crate::setup::need_x86()?;
                    let steam = crate::steam::prepare(&user, &emit).await?;
                    emit(JobEvent { line: Some("Asking Steam for its branches".into()), ..Default::default() });
                    Ok(serde_json::json!({ "branches": crate::steam::branches(&steam).await? }))
                })
            }
            Op::GameUpdate { instance, backup_first } => {
                let s = self.server(&instance)?;
                self.state().audit(&who, &format!("game update of {}", s.id));
                self.spawn_task(move |emit| async move { crate::game::update(&s, backup_first, &*emit).await })
            }
            Op::Wipe { instance, blueprints, seed, size, backup_first } => {
                let s = self.server(&instance)?;
                crate::game::check_map(&s, &seed, size)?;
                self.state().audit(&who, &format!("{} wipe of {}", if blueprints { "map and blueprint" } else { "map" }, s.id));
                self.spawn_task(move |emit| async move { crate::game::wipe(&s, blueprints, &seed, size, backup_first, &*emit).await })
            }
            Op::ListMaps { instance } => crate::game::maps(&self.server(&instance)?)?,
            // ---- schedules ----
            Op::ListSchedules => serde_json::json!({ "schedules": crate::schedule::list() }),
            Op::SaveSchedule { schedule } => {
                let x = crate::schedule::put(schedule)?;
                self.state().audit(&who, &format!("schedule {} saved", x.id));
                serde_json::to_value(x)?
            }
            Op::DeleteSchedule { id } => {
                crate::schedule::delete(&id)?;
                self.state().audit(&who, &format!("schedule {id} deleted"));
                serde_json::Value::Null
            }
            Op::RunSchedule { id } => {
                let (x, s) = crate::schedule::find(&id)?;
                self.state().audit(&who, &format!("schedule {id} run now"));
                self.spawn_task(move |_| async move { Ok(serde_json::json!({ "result": crate::schedule::run(x, s).await? })) })
            }
            // ---- alerts ----
            Op::GetAlertSettings => crate::alerts::settings_shown(),
            Op::SetAlertSettings { settings } => {
                crate::alerts::set_settings(settings)?;
                self.state().audit(&who, "alert settings changed");
                crate::alerts::settings_shown()
            }
            Op::ListAlerts { after } => serde_json::json!({ "alerts": crate::alerts::list(after) }),
            Op::ClearAlerts { ids } => {
                let n = crate::alerts::clear(&ids)?;
                self.state().audit(&who, &format!("cleared {n} alert{}", if n == 1 { "" } else { "s" }));
                serde_json::json!({ "cleared": n })
            }
            Op::TestAlert => tokio::task::spawn_blocking(crate::alerts::test).await??,
            // ---- reachability, players ----
            Op::Reachability { instance } => {
                let s = self.server(&instance)?;
                crate::reach::check(&s).await?
            }
            Op::Players { instance } => crate::players::players(&self.server(&instance)?).await?,
            Op::Bans { instance } => crate::players::bans(&self.server(&instance)?).await?,
            Op::PlayerAction { instance, action, steam_id, name, reason } => {
                let s = self.server(&instance)?;
                let reply = crate::players::action(&s, &action, &steam_id, &name, &reason).await?;
                self.state().audit(&who, &format!("{action} {steam_id} on {}", s.id));
                serde_json::json!({ "reply": reply })
            }
            Op::Say { instance, message } => {
                crate::players::say(&self.server(&instance)?, &message).await?;
                serde_json::Value::Null
            }
            Op::Rcon { instance, command } => {
                let s = self.server(&instance)?;
                let reply = crate::players::command(&s, &command).await?;
                self.state().audit(&who, &format!("rcon on {}: {}", s.id, command.chars().take(80).collect::<String>()));
                serde_json::json!({ "reply": reply })
            }
            Op::ChatHistory { instance } => {
                let s = self.server(&instance)?;
                serde_json::json!({ "messages": crate::players::history(&s.id) })
            }
            // ---- mods ----
            Op::ModsStatus { instance } => crate::mods::status(&self.server(&instance)?).await?,
            Op::ModsCheck { instance } => crate::mods::check(&self.server(&instance)?).await?,
            Op::ModsInstall { instance, backup_first } => {
                let s = self.server(&instance)?;
                crate::mods::can_install(&s).await?;
                self.state().audit(&who, &format!("installing Carbon in {}", s.id));
                let state_dir = self.agent.cfg.state_dir.clone();
                self.spawn_task(move |emit| async move { crate::mods::install(&s, &state_dir, backup_first, emit).await })
            }
            Op::ModsRemove { instance, everything, backup_first } => {
                let s = self.server(&instance)?;
                crate::mods::need_rust(&s)?;
                self.state().audit(&who, &format!("removing Carbon from {}{}", s.id, if everything { ", with its plugins and settings" } else { "" }));
                let files = self.files();
                self.spawn_task(move |emit| async move { crate::mods::remove(&s, files, everything, backup_first, emit).await })
            }
            Op::ModsEnable { instance, on } => {
                let s = self.server(&instance)?;
                crate::mods::enable(&s, on).await?;
                self.state().audit(&who, &format!("{} starts {} Carbon", s.id, if on { "with" } else { "without" }));
                serde_json::Value::Null
            }
            Op::ModsSettings { instance } => crate::mods::settings(&self.server(&instance)?, &self.files()).await?,
            Op::SetModsSettings { instance, changes, expect_mtime_ms } => {
                let s = self.server(&instance)?;
                let what = changes.iter().map(|(k, v)| format!("{k} = {v}")).collect::<Vec<_>>().join(", ");
                let r = crate::mods::set_settings(&s, &self.files(), changes, expect_mtime_ms).await?;
                self.state().audit(&who, &format!("Carbon settings of {}: {}", s.id, if what.is_empty() { "read again".into() } else { what.chars().take(300).collect::<String>() }));
                r
            }
            Op::ListPlugins { instance } => crate::plugins::list(&self.server(&instance)?, &self.files()).await?,
            Op::AddPlugins { instance, from } => {
                let s = self.server(&instance)?;
                let r = crate::plugins::add(&s, &self.files(), &from).await?;
                for a in r["added"].as_array().into_iter().flatten() {
                    self.state().audit(&who, &format!("plugin {} {} added to {}", a["file"], a["version"], s.id));
                }
                r
            }
            Op::PluginAction { instance, file, action } => {
                let s = self.server(&instance)?;
                let r = crate::plugins::action(&s, &self.files(), &file, &action).await?;
                self.state().audit(&who, &format!("plugin {file} of {}: {action}", s.id));
                r
            }
            Op::Diagnostics => {
                let a = self.agent.clone();
                tokio::task::spawn_blocking(move || crate::diag::bundle(&a)).await?
            }
            Op::RenameInstance { id, identity, rename_folder } => {
                self.require_setup()?;
                let r = crate::instances::reg().rename(&id, &identity, rename_folder)?;
                self.state().audit(&who, &format!("instance {id} is now {identity}{}", if rename_folder { format!(", folder {}", r.dir) } else { String::new() }));
                let mut v = serde_json::to_value(&r)?;
                v["dir_shown"] = self.files().shown(std::path::Path::new(&r.dir)).into();
                v
            }
            Op::StatsHistory { from, to, instance, points } => {
                if !instance.is_empty() {
                    self.server(&instance)?;
                }
                tokio::task::spawn_blocking(move || crate::history::query(from, to, &instance, points)).await??
            }
            Op::GetHistorySettings => crate::history::report(),
            Op::SetHistorySettings { stats_days, console_days } => {
                let s = tokio::task::spawn_blocking(move || crate::history::set_settings(stats_days, console_days)).await??;
                self.state().audit(&self.who(), &format!("history kept: stats {} days, console logs {} days", s.stats_days, s.console_days));
                crate::history::report()
            }
            Op::ListLogs { instance } => {
                let id = self.server(&instance)?.id.clone();
                tokio::task::spawn_blocking(move || crate::logs::list(&id)).await??
            }
            Op::ReadLog { instance, day, before, max } => {
                let id = self.server(&instance)?.id.clone();
                tokio::task::spawn_blocking(move || crate::logs::read(&id, &day, before, if max == 0 { 512 * 1024 } else { max })).await??
            }
            Op::SearchLogs { instance, query, max } => {
                let id = self.server(&instance)?.id.clone();
                tokio::task::spawn_blocking(move || crate::logs::search(&id, &query, if max == 0 { 300 } else { max })).await??
            }
            Op::PeerReceive { token, from_fp, spec } => {
                self.require_setup()?;
                if token.len() < 32 {
                    anyhow::bail!("bad token");
                }
                if let Some(a) = crate::games::required_arch(&spec.game) {
                    if a != std::env::consts::ARCH {
                        anyhow::bail!("{} needs {a}; this device is {}", spec.game, std::env::consts::ARCH);
                    }
                }
                crate::games::check_ports(&spec.ports)?;
                // said now, not when all of it has arrived
                crate::sandbox::check(&spec)?;
                if !spec.id.is_empty() {
                    crate::instances::reg().identity_free(&spec.id)?;
                }
                let spec = self.with_real_dir(spec)?;
                // the folder must be new and allowed here; it's made when the data arrives
                let real = std::path::Path::new(&spec.dir);
                if real.exists() {
                    anyhow::bail!("{} already exists: choose another folder", spec.dir);
                }
                self.agent.peers.add(token, crate::peer::Expected { from_fp: from_fp.clone(), spec: spec.clone(), expires: Instant::now() + Duration::from_secs(15 * 60) });
                self.state().audit(&who, &format!("expecting instance {} from device {}", spec.name, satellite_proto::short_fp(&from_fp)));
                serde_json::Value::Null
            }
            Op::PeerSend { id, to_addrs, to_fp, token, remove_after } => {
                let src = self.server(&id)?;
                if src.pid().is_some() {
                    anyhow::bail!("stop {} before sending it", src.name());
                }
                self.state().audit(&who, &format!("{} instance {id} to device {}", if remove_after { "moving" } else { "copying" }, satellite_proto::short_fp(&to_fp)));
                let job = self.next_job;
                self.next_job += 1;
                let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
                self.jobs.insert(job, stop.clone());
                let (tx, agent, files) = (self.tx.clone(), self.agent.clone(), self.files());
                tokio::spawn(async move {
                    let t2 = tx.clone();
                    let emit = move |mut e: JobEvent| {
                        e.id = job;
                        let _ = t2.try_send(Frame::Msg(Msg::Event { ev: Event::Job(e) }));
                    };
                    let r = crate::peer::send(agent, src, files, to_addrs, to_fp, token, remove_after, emit, stop).await;
                    let ev = match r {
                        Ok(v) => JobEvent { id: job, done: true, ok: true, result: Some(v), ..Default::default() },
                        Err(e) => JobEvent { id: job, done: true, ok: false, line: Some(e.to_string()), ..Default::default() },
                    };
                    let _ = tx.send(Frame::Msg(Msg::Event { ev: Event::Job(ev) })).await;
                });
                serde_json::json!({ "job": job })
            }
            Op::Stats { on } => {
                if let Some(t) = self.stats_task.take() {
                    t.abort();
                }
                if on {
                    self.stats_task = Some(spawn_stats(self.agent.clone(), self.tx.clone()));
                }
                serde_json::Value::Null
            }
            Op::ListDir { path } => match self.agent.cfg.mode {
                Some(_) => self.files().list(&path)?,
                // not with root's eyes until setup is finished: as whoever the place belongs to, or as nobody
                None => {
                    let p = self.files().resolve(&path, true)?;
                    let whose = crate::own::owner_of(&p).filter(|(uid, _)| crate::setup::list_users().iter().any(|u| u.uid == *uid));
                    crate::own::as_user(whose.unwrap_or((65534, 65534)), || self.files().list(&path))?
                }
            },
            Op::ReadText { path } => self.files().read_text(&path)?,
            Op::WriteText { path, text, expect_mtime_ms } => {
                let r = self.files().write_text(&path, &text, expect_mtime_ms)?;
                self.state().audit(&who, &format!("wrote {}", r["path"]));
                r
            }
            Op::Power { action } => {
                if self.agent.cfg.mode == Some(Mode::Server) {
                    anyhow::bail!("power actions need full-system mode");
                }
                if !crate::pty::is_root() {
                    anyhow::bail!("the agent doesn't run as root, so it can't do that");
                }
                self.state().audit(&who, &format!("power {action:?}"));
                // stop the game servers gracefully first
                stop_all().await;
                let arg = match action {
                    PowerAction::Reboot => "reboot",
                    PowerAction::Shutdown => "poweroff",
                };
                tokio::process::Command::new("systemctl").arg(arg).spawn()?;
                serde_json::Value::Null
            }
            Op::MakeDir { path } => self.files().make_dir(&path)?,
            Op::CreateFile { path } => {
                let r = self.files().create_file(&path)?;
                self.state().audit(&who, &format!("created {}", r["path"]));
                r
            }
            Op::Rename { from, to } => {
                let r = self.files().rename(&from, &to)?;
                self.state().audit(&who, &format!("renamed {from} to {}", r["path"]));
                r
            }
            Op::Trash { paths } => {
                let r = self.files().trash(&paths)?;
                self.state().audit(&who, &format!("moved to the trash: {}", paths.join(", ")));
                r
            }
            Op::DeleteForever { paths } => {
                let r = self.files().delete_forever(&paths)?;
                self.state().audit(&who, &format!("deleted for good: {}", paths.join(", ")));
                r
            }
            Op::Transfer { paths, dest_dir, copy } => {
                self.state().audit(&who, &format!("{} {} into {dest_dir}", if copy { "copying" } else { "moving" }, paths.join(", ")));
                self.spawn_job(move |f, emit, stop| crate::fileops::transfer(f, &paths, &dest_dir, copy, emit, stop))
            }
            Op::Extract { archive, dest_dir } => {
                self.state().audit(&who, &format!("unpacking {archive} into {dest_dir}"));
                self.spawn_job(move |f, emit, stop| crate::fileops::extract(f, &archive, &dest_dir, emit, stop))
            }
            Op::SearchFiles { path, query } => self.spawn_job(move |f, _, stop| crate::fileops::search(f, &path, &query, stop)),
            Op::StopJob { job } => {
                if let Some(s) = self.jobs.get(&job) {
                    s.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                serde_json::Value::Null
            }
            Op::ListUsers => serde_json::to_value(crate::setup::list_users())?,
            Op::FixPageSize => {
                self.setup_only()?;
                let r = crate::setup::fix_page_size()?;
                self.state().audit(&who, "switched to the 4 KB page kernel");
                r
            }
            Op::InstallPackage { archive, dest_parent, user, delete_archive, name } => {
                // server-only mode: only for the agent's own user (the one everything runs as there)
                if self.agent.cfg.mode == Some(Mode::Server) && nix::unistd::User::from_name(&user)?.map(|u| u.uid) != Some(nix::unistd::geteuid()) {
                    anyhow::bail!("in server-only mode, packages are installed for the server's own user");
                }
                if let Some(n) = &name {
                    if n.is_empty() || n.contains('/') || n == "." || n == ".." {
                        anyhow::bail!("bad folder name {n:?}");
                    }
                }
                let archive = self.files().resolve(&archive, true)?;
                let dest = self.files().resolve_new_tree(&dest_parent)?;
                let id = self.next_job;
                self.next_job += 1;
                let tx = self.tx.clone();
                self.state().audit(&who, &format!("installing {} into {}", archive.display(), dest.display()));
                tokio::spawn(async move {
                    let t2 = tx.clone();
                    let emit = move |mut e: JobEvent| {
                        e.id = id;
                        let _ = t2.try_send(Frame::Msg(Msg::Event { ev: Event::Job(e) }));
                    };
                    let r = crate::setup::install_package(archive, dest, user, delete_archive, name, emit).await;
                    let ev = match r {
                        Ok(v) => JobEvent { id, done: true, ok: true, result: Some(v), ..Default::default() },
                        Err(e) => JobEvent { id, done: true, ok: false, line: Some(e.to_string()), ..Default::default() },
                    };
                    let _ = tx.send(Frame::Msg(Msg::Event { ev: Event::Job(ev) })).await;
                });
                serde_json::json!({ "job": id })
            }
            Op::InstallRustServer { dir, user, branch } => {
                self.steam_user(&user)?;
                crate::steam::check_branch(&branch)?;
                let dir = self.files().resolve_new_tree(&dir)?;
                let id = self.next_job;
                self.next_job += 1;
                let tx = self.tx.clone();
                self.state().audit(&who, &format!("installing the Rust server into {} for {user}", dir.display()));
                tokio::spawn(async move {
                    let t2 = tx.clone();
                    let emit = move |mut e: JobEvent| {
                        e.id = id;
                        let _ = t2.try_send(Frame::Msg(Msg::Event { ev: Event::Job(e) }));
                    };
                    let r = crate::setup::install_rust_server(dir, user, branch, emit).await;
                    let ev = match r {
                        Ok(v) => JobEvent { id, done: true, ok: true, result: Some(v), ..Default::default() },
                        Err(e) => JobEvent { id, done: true, ok: false, line: Some(e.to_string()), ..Default::default() },
                    };
                    let _ = tx.send(Frame::Msg(Msg::Event { ev: Event::Job(ev) })).await;
                });
                serde_json::json!({ "job": id })
            }
            Op::SetupApply { setup } => {
                self.setup_only()?;
                crate::setup::apply(&setup, &self.agent.config_path, &self.agent.cfg.listen, self.state())?;
                self.state().audit(&who, &format!("setup applied: {:?}", setup.mode));
                // restart in the new mode (systemd starts it again: Restart=always)
                tokio::spawn(async {
                    tokio::time::sleep(Duration::from_millis(800)).await;
                    std::process::exit(0);
                });
                serde_json::json!({ "restarting": true })
            }
            Op::ChangePassword { old, new } => {
                let user = self.user.clone().unwrap_or_default();
                if new.len() < 8 {
                    anyhow::bail!("the new password needs at least 8 characters");
                }
                let st = self.agent.clone();
                let u = user.clone();
                let ok = tokio::task::spawn_blocking(move || st.state.check_password(&u, &old)).await?;
                if !ok {
                    anyhow::bail!("the current password is wrong");
                }
                let st = self.agent.clone();
                tokio::task::spawn_blocking(move || st.state.set_password(&user, &new)).await??;
                // this login goes on; every other one ends
                self.login_mark = self.state().login_mark(&self.user.clone().unwrap_or_default());
                self.state().audit(&who, "changed password");
                serde_json::Value::Null
            }
        })
    }

    /// Instances can be made once setup is finished (setup itself makes the first one).
    /// Server-only mode: SteamCMD only for the agent's own user (the one every instance runs as there).
    fn steam_user(&self, user: &str) -> anyhow::Result<()> {
        if self.agent.cfg.mode == Some(Mode::Server) && nix::unistd::User::from_name(user)?.map(|u| u.uid) != Some(nix::unistd::geteuid()) {
            anyhow::bail!("in server-only mode, servers are installed for the server's own user");
        }
        Ok(())
    }

    fn require_setup(&self) -> anyhow::Result<()> {
        if self.agent.cfg.mode.is_none() {
            anyhow::bail!("finish setup first");
        }
        Ok(())
    }

    /// The manager gives folders as it shows them (in server-only mode, relative to the instances' folder): the
    /// agent keeps real paths, checked against what this mode allows.
    fn with_real_dir(&self, mut spec: InstanceSpec) -> anyhow::Result<InstanceSpec> {
        let f = self.files();
        let real = f.resolve_new_tree(&spec.dir)?;
        spec.dir = real.to_string_lossy().into();
        Ok(spec)
    }

    async fn open_stream(&mut self, id: u32, kind: StreamKind, cols: u16, rows: u16, instance: &str) -> anyhow::Result<()> {
        if self.streams.contains_key(&id) {
            anyhow::bail!("stream {id} is already open");
        }
        match kind {
            StreamKind::ServerConsole => {
                let s = self.server(instance)?;
                let s2 = s.clone();
                let mut rx = s.output.subscribe();
                let backlog = s.backlog();
                let tx = self.tx.clone();
                if cols > 0 {
                    // remembered even while stopped, for the next start
                    s.resize(cols, rows);
                }
                let task = tokio::spawn(async move {
                    if !backlog.is_empty() && tx.send(Frame::Data(id, backlog)).await.is_err() {
                        return;
                    }
                    loop {
                        match rx.recv().await {
                            Ok(d) => {
                                if tx.send(Frame::Data(id, d.as_ref().clone())).await.is_err() {
                                    return;
                                }
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(_) => return,
                        }
                    }
                });
                self.streams.insert(id, Stream::Console(task, s2));
            }
            StreamKind::SystemShell => {
                match self.agent.cfg.mode {
                    Some(Mode::Full) => {}
                    Some(Mode::Server) => anyhow::bail!("the system terminal needs full-system mode (this device is in server-only mode)"),
                    None => anyhow::bail!("finish setup first"),
                }
                let (cmd, run_as) = shell_command(&self.agent)?;
                let (pty, mut child) = crate::pty::spawn(cmd, cols.max(20), rows.max(5), run_as.as_ref(), None)?;
                let pid = child.id().unwrap_or(0);
                let pty = Arc::new(pty);
                let tx = self.tx.clone();
                let reader = pty.clone();
                self.state().audit(&self.who(), "opened a system terminal");
                let task = tokio::spawn(async move {
                    let mut buf = vec![0u8; 16 * 1024];
                    loop {
                        match reader.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if tx.send(Frame::Data(id, buf[..n].to_vec())).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    let _ = child.wait().await;
                    let _ = tx.send(Frame::Msg(Msg::StreamClosed { id, reason: "the shell exited".into() })).await;
                });
                self.streams.insert(id, Stream::Shell { pty, pid, task });
            }
        }
        Ok(())
    }
}

/// The system terminal: a login shell. When the agent runs as root it logs in as `shell_user` (if set), so the
/// terminal doesn't silently hand out root; that user can still use sudo.
fn shell_command(agent: &Agent) -> anyhow::Result<(tokio::process::Command, Option<crate::pty::RunAs>)> {
    let run_as = match (&agent.cfg.shell_user, crate::pty::is_root()) {
        (Some(u), true) => Some(crate::pty::lookup_user(u)?),
        _ => None,
    };
    let (shell, home) = match &run_as {
        Some(r) => (r.shell.clone(), r.home.clone()),
        None => (std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into()), std::env::var("HOME").unwrap_or_else(|_| "/".into())),
    };
    let shell = if shell.is_empty() || shell.ends_with("nologin") || shell.ends_with("false") { "/bin/bash".to_string() } else { shell };
    let mut cmd = tokio::process::Command::new(&shell);
    let base = std::path::Path::new(&shell).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "sh".into());
    use std::os::unix::process::CommandExt;
    cmd.as_std_mut().arg0(format!("-{base}"));
    cmd.current_dir(&home);
    Ok((cmd, run_as))
}

/// Stops every running server and waits for them (device shutdown, power actions).
pub async fn stop_all() {
    let running: Vec<_> = crate::instances::reg().all().into_iter().filter(|s| s.pid().is_some() || s.preparing()).collect();
    for s in &running {
        let _ = s.stop();
    }
    for s in &running {
        s.wait_stopped(Duration::from_secs(crate::server::STOP_TIMEOUT_SECS + 5)).await;
    }
}

/// Live stats for this connection: every sample of the agent's one sampler (history.rs), every 2 seconds.
fn spawn_stats(_agent: Arc<Agent>, tx: Tx) -> JoinHandle<()> {
    tokio::spawn(async move {
        let Some(mut rx) = crate::history::subscribe() else { return };
        loop {
            match rx.recv().await {
                Ok(stats) => {
                    if tx.send(Frame::Msg(Msg::Event { ev: Event::Stats((*stats).clone()) })).await.is_err() {
                        return;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => return,
            }
        }
    })
}
