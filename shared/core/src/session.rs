//! A connection to one device.

use satellite_proto::identity::Identity;
use satellite_proto::pairing::ManagerPairing;
use satellite_proto::{read_frame, write_frame, AgentInfo, Event, Frame, Msg, Op, StreamKind, PROTOCOL_VERSION};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// What arrives from the device on its own: events, terminal output, closed streams, the connection ending.
#[derive(Debug)]
pub enum Incoming {
    Event(Event),
    Data(u32, Vec<u8>),
    StreamClosed(u32, String),
    Closed(String),
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<serde_json::Value, String>>>>>;
type Uploads = Arc<Mutex<HashMap<u32, oneshot::Sender<Result<String, String>>>>>;

/// What a download receives from the device.
enum Dl {
    Start(u64),
    Data(Vec<u8>),
    Done(Result<String, String>),
}
type Downloads = Arc<Mutex<HashMap<u32, mpsc::Sender<Dl>>>>;

pub struct Session {
    tx: mpsc::Sender<Frame>,
    control: tokio::sync::Mutex<mpsc::Receiver<Msg>>,
    pending: Pending,
    uploads: Uploads,
    downloads: Downloads,
    next_id: AtomicU64,
    next_stream: AtomicU32,
    pub agent: AgentInfo,
    pub device_fp: String,
    pub manager_fp: String,
    /// The device already knows (has paired with) this manager.
    pub known: bool,
    pub has_users: bool,
}

impl Session {
    /// Connects and says hello. `pinned`: the device's fingerprint from an earlier pairing; None to connect to a
    /// device for pairing (any certificate is accepted, and pairing then proves it's the right one).
    pub async fn connect(addr: &str, identity: &Identity, pinned: Option<String>, client_name: &str) -> anyhow::Result<(Session, mpsc::Receiver<Incoming>)> {
        let (cfg, verifier) = satellite_proto::tls::client_config(identity, pinned)?;
        let tcp = tokio::time::timeout(Duration::from_secs(8), tokio::net::TcpStream::connect(addr))
            .await
            .map_err(|_| anyhow::anyhow!("{addr} didn't answer"))?
            .map_err(|e| anyhow::anyhow!("can't reach {addr}: {e}"))?;
        let _ = tcp.set_nodelay(true);
        let connector = tokio_rustls::TlsConnector::from(std::sync::Arc::new(cfg));
        let name = rustls_pki_types::ServerName::try_from("satellite-device")?.to_owned();
        let tls = tokio::time::timeout(Duration::from_secs(10), connector.connect(name, tcp)).await.map_err(|_| anyhow::anyhow!("secure connection timed out"))??;
        let device_fp = verifier.seen.lock().unwrap().clone().ok_or_else(|| anyhow::anyhow!("no device certificate"))?;

        let (mut rd, mut wr) = tokio::io::split(tls);
        let (tx, mut out_rx) = mpsc::channel::<Frame>(256);
        tokio::spawn(async move {
            while let Some(f) = out_rx.recv().await {
                if write_frame(&mut wr, &f).await.is_err() {
                    break;
                }
            }
        });
        let (ctl_tx, ctl_rx) = mpsc::channel::<Msg>(16);
        let (in_tx, in_rx) = mpsc::channel::<Incoming>(1024);
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let p2 = pending.clone();
        let uploads: Uploads = Arc::new(Mutex::new(HashMap::new()));
        let u2 = uploads.clone();
        let downloads: Downloads = Arc::new(Mutex::new(HashMap::new()));
        let d2 = downloads.clone();
        tokio::spawn(async move {
            let dl = |id: u32| d2.lock().unwrap().get(&id).cloned();
            let why = loop {
                match read_frame(&mut rd).await {
                    Ok(Frame::Data(id, d)) => {
                        if let Some(s) = dl(id) {
                            // a slow disk on this side slows the device down, rather than filling memory
                            let _ = s.send(Dl::Data(d)).await;
                        } else if in_tx.send(Incoming::Data(id, d)).await.is_err() {
                            break "closed".to_string();
                        }
                    }
                    Ok(Frame::Msg(Msg::DownloadStart { id, size })) => {
                        if let Some(s) = dl(id) {
                            let _ = s.send(Dl::Start(size)).await;
                        }
                    }
                    Ok(Frame::Msg(Msg::DownloadDone { id, ok, msg, sha256 })) => {
                        if let Some(s) = d2.lock().unwrap().remove(&id) {
                            let _ = s.try_send(Dl::Done(if ok { Ok(sha256) } else { Err(msg) }));
                        }
                    }
                    Ok(Frame::Msg(Msg::Resp { id, ok, data, error })) => {
                        if let Some(s) = p2.lock().unwrap().remove(&id) {
                            let _ = s.send(if ok { Ok(data) } else { Err(error.unwrap_or_else(|| "failed".into())) });
                        }
                    }
                    Ok(Frame::Msg(Msg::Event { ev })) => {
                        let _ = in_tx.send(Incoming::Event(ev)).await;
                    }
                    Ok(Frame::Msg(Msg::UploadDone { id, ok, msg })) => {
                        if let Some(s) = u2.lock().unwrap().remove(&id) {
                            let _ = s.send(if ok { Ok(msg) } else { Err(msg) });
                        }
                    }
                    Ok(Frame::Msg(Msg::StreamClosed { id, reason })) => {
                        let _ = in_tx.send(Incoming::StreamClosed(id, reason)).await;
                    }
                    Ok(Frame::Msg(Msg::Error { msg })) => {
                        let _ = ctl_tx.send(Msg::Error { msg: msg.clone() }).await;
                        break msg;
                    }
                    Ok(Frame::Msg(m)) => {
                        let _ = ctl_tx.send(m).await;
                    }
                    Err(e) => break format!("connection closed ({e})"),
                }
            };
            for (_, s) in p2.lock().unwrap().drain() {
                let _ = s.send(Err(why.clone()));
            }
            for (_, s) in u2.lock().unwrap().drain() {
                let _ = s.send(Err(why.clone()));
            }
            for (_, s) in d2.lock().unwrap().drain() {
                let _ = s.try_send(Dl::Done(Err(why.clone())));
            }
            let _ = in_tx.send(Incoming::Closed(why)).await;
        });

        let mut control = ctl_rx;
        tx.send(Frame::Msg(Msg::Hello { proto: PROTOCOL_VERSION, client: client_name.into() })).await?;
        let welcome = tokio::time::timeout(Duration::from_secs(10), control.recv()).await.map_err(|_| anyhow::anyhow!("the device didn't say hello"))?;
        let (agent, known, has_users) = match welcome {
            Some(Msg::Welcome { agent, client_known, has_users }) => (agent, client_known, has_users),
            Some(Msg::Error { msg }) => anyhow::bail!("{msg}"),
            other => anyhow::bail!("unexpected answer: {other:?}"),
        };
        Ok((
            Session {
                tx,
                control: tokio::sync::Mutex::new(control),
                pending,
                uploads,
                downloads,
                next_id: AtomicU64::new(1),
                next_stream: AtomicU32::new(1),
                agent,
                device_fp,
                manager_fp: identity.fingerprint.clone(),
                known,
                has_users,
            },
            in_rx,
        ))
    }

    async fn control(&self) -> anyhow::Result<Msg> {
        let mut c = self.control.lock().await;
        match tokio::time::timeout(Duration::from_secs(30), c.recv()).await {
            Ok(Some(Msg::Error { msg })) => anyhow::bail!("{msg}"),
            Ok(Some(m)) => Ok(m),
            Ok(None) => anyhow::bail!("connection closed"),
            Err(_) => anyhow::bail!("the device didn't answer"),
        }
    }

    /// Pairs using the code shown on the device. On success the device remembers this manager, and the caller
    /// should remember `device_fp`.
    pub async fn pair(&self, code: &str) -> anyhow::Result<()> {
        let (mut p, msg) = ManagerPairing::start(code);
        self.tx.send(Frame::Msg(Msg::PairBegin { spake: msg })).await?;
        let (spake, mac) = match self.control().await? {
            Msg::PairReply { spake, mac } => (spake, mac),
            Msg::PairDone { ok: false, msg } => anyhow::bail!("{msg}"),
            other => anyhow::bail!("unexpected answer: {other:?}"),
        };
        let confirm = match p.finish(&spake, &mac, &self.device_fp, &self.manager_fp) {
            Ok(c) => c,
            Err(e) => {
                // still tell the device, so it counts the failed attempt
                let _ = self.tx.send(Frame::Msg(Msg::PairConfirm { mac: String::new() })).await;
                let _ = self.control().await;
                return Err(e);
            }
        };
        self.tx.send(Frame::Msg(Msg::PairConfirm { mac: confirm })).await?;
        match self.control().await? {
            Msg::PairDone { ok: true, .. } => Ok(()),
            Msg::PairDone { ok: false, msg } => anyhow::bail!("{msg}"),
            other => anyhow::bail!("unexpected answer: {other:?}"),
        }
    }

    async fn auth(&self, m: Msg) -> anyhow::Result<String> {
        self.tx.send(Frame::Msg(m)).await?;
        match self.control().await? {
            Msg::AuthOk { user } => Ok(user),
            Msg::AuthFail { msg, .. } => anyhow::bail!("{msg}"),
            other => anyhow::bail!("unexpected answer: {other:?}"),
        }
    }

    /// Right after pairing a device that has no account yet: creates it, and logs in.
    pub async fn setup_user(&self, user: &str, password: &str) -> anyhow::Result<String> {
        self.auth(Msg::SetupUser { user: user.into(), password: password.into() }).await
    }

    pub async fn login(&self, user: &str, password: &str) -> anyhow::Result<String> {
        self.auth(Msg::Login { user: user.into(), password: password.into() }).await
    }

    pub async fn request(&self, op: Op) -> anyhow::Result<serde_json::Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (s, r) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, s);
        self.tx.send(Frame::Msg(Msg::Req { id, op })).await?;
        match tokio::time::timeout(Duration::from_secs(120), r).await {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(e))) => anyhow::bail!("{e}"),
            Ok(Err(_)) => anyhow::bail!("connection closed"),
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                anyhow::bail!("the device didn't answer")
            }
        }
    }

    /// Opens a terminal stream; its output arrives as `Incoming::Data(id, ..)`.
    /// Opens a terminal stream: a server's console (`instance` empty: the first instance) or a system shell.
    pub async fn open_stream(&self, kind: StreamKind, cols: u16, rows: u16, instance: &str) -> anyhow::Result<u32> {
        let id = self.next_stream.fetch_add(1, Ordering::Relaxed);
        self.tx.send(Frame::Msg(Msg::StreamOpen { id, kind, cols, rows, instance: instance.into() })).await?;
        Ok(id)
    }

    pub async fn send_input(&self, id: u32, data: Vec<u8>) -> anyhow::Result<()> {
        self.tx.send(Frame::Data(id, data)).await?;
        Ok(())
    }

    pub async fn resize(&self, id: u32, cols: u16, rows: u16) -> anyhow::Result<()> {
        self.tx.send(Frame::Msg(Msg::StreamResize { id, cols, rows })).await?;
        Ok(())
    }

    /// Sends a local file to `remote_path` on the device, in 256 KB pieces, with a SHA-256 check at the end.
    /// `progress(sent, total)` is called as it goes. Returns the path as the device shows it.
    pub async fn upload(&self, local: &std::path::Path, remote_path: &str, progress: impl FnMut(u64, u64)) -> anyhow::Result<String> {
        self.upload_stoppable(local, remote_path, progress, &std::sync::atomic::AtomicBool::new(false)).await
    }

    /// `upload`, which gives up when `stop` is set (the device then discards the partial file).
    pub async fn upload_stoppable(&self, local: &std::path::Path, remote_path: &str, mut progress: impl FnMut(u64, u64), stop: &std::sync::atomic::AtomicBool) -> anyhow::Result<String> {
        use sha2::{Digest, Sha256};
        use tokio::io::AsyncReadExt;
        let mut f = tokio::fs::File::open(local).await.map_err(|e| anyhow::anyhow!("{}: {e}", local.display()))?;
        let size = f.metadata().await?.len();
        let id = self.next_stream.fetch_add(1, Ordering::Relaxed);
        let (s, r) = oneshot::channel();
        self.uploads.lock().unwrap().insert(id, s);
        self.tx.send(Frame::Msg(Msg::UploadBegin { id, path: remote_path.into(), size })).await?;
        let mut hash = Sha256::new();
        let mut buf = vec![0u8; 256 * 1024];
        let mut sent = 0u64;
        let mut r = r;
        loop {
            // the device may refuse early (no space, not allowed): stop sending then
            if let Ok(res) = r.try_recv() {
                return res.map_err(|e| anyhow::anyhow!("{e}"));
            }
            if stop.load(Ordering::Relaxed) {
                // a checksum that can't match: the device drops what it got so far
                let _ = self.tx.send(Frame::Msg(Msg::UploadEnd { id, sha256: "stopped".into() })).await;
                self.uploads.lock().unwrap().remove(&id);
                anyhow::bail!("stopped");
            }
            let n = f.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
            self.tx.send(Frame::Data(id, buf[..n].to_vec())).await?;
            sent += n as u64;
            progress(sent, size);
        }
        self.tx.send(Frame::Msg(Msg::UploadEnd { id, sha256: hex::encode(hash.finalize()) })).await?;
        match tokio::time::timeout(Duration::from_secs(300), r).await {
            Ok(Ok(Ok(p))) => Ok(p),
            Ok(Ok(Err(e))) => anyhow::bail!("{e}"),
            Ok(Err(_)) => anyhow::bail!("connection closed"),
            Err(_) => anyhow::bail!("the device didn't confirm the upload"),
        }
    }

    /// Receives a file from the device: `sink` gets its bytes in order, `progress(received, total)` as they come.
    /// The whole file is checked against the device's SHA-256 at the end. Gives up when `stop` is set.
    pub async fn download(
        &self,
        remote_path: &str,
        mut sink: impl FnMut(&[u8]) -> std::io::Result<()>,
        mut progress: impl FnMut(u64, u64),
        stop: &std::sync::atomic::AtomicBool,
    ) -> anyhow::Result<u64> {
        use sha2::{Digest, Sha256};
        let id = self.next_stream.fetch_add(1, Ordering::Relaxed);
        let (s, mut r) = mpsc::channel(64);
        self.downloads.lock().unwrap().insert(id, s);
        let forget = || {
            self.downloads.lock().unwrap().remove(&id);
        };
        self.tx.send(Frame::Msg(Msg::DownloadBegin { id, path: remote_path.into() })).await?;
        let mut hash = Sha256::new();
        let (mut got, mut total) = (0u64, 0u64);
        loop {
            if stop.load(Ordering::Relaxed) {
                let _ = self.tx.send(Frame::Msg(Msg::DownloadCancel { id })).await;
                forget();
                anyhow::bail!("stopped");
            }
            let m = match tokio::time::timeout(Duration::from_secs(60), r.recv()).await {
                Ok(Some(m)) => m,
                Ok(None) => anyhow::bail!("connection closed"),
                Err(_) => {
                    let _ = self.tx.send(Frame::Msg(Msg::DownloadCancel { id })).await;
                    forget();
                    anyhow::bail!("the device stopped sending");
                }
            };
            match m {
                Dl::Start(size) => {
                    total = size;
                    progress(0, total);
                }
                Dl::Data(d) => {
                    hash.update(&d);
                    got += d.len() as u64;
                    if let Err(e) = sink(&d) {
                        let _ = self.tx.send(Frame::Msg(Msg::DownloadCancel { id })).await;
                        forget();
                        anyhow::bail!("writing on this PC failed: {e}");
                    }
                    progress(got, total);
                }
                Dl::Done(Ok(sha)) => {
                    if hex::encode(hash.finalize()) != sha {
                        anyhow::bail!("{remote_path} arrived damaged (checksum mismatch)");
                    }
                    return Ok(got);
                }
                Dl::Done(Err(e)) => anyhow::bail!("{e}"),
            }
        }
    }

    pub async fn close_stream(&self, id: u32) -> anyhow::Result<()> {
        self.tx.send(Frame::Msg(Msg::StreamClose { id })).await?;
        Ok(())
    }
}
