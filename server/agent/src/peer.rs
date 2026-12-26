//! Direct transfers between two devices, introduced by a manager that's connected to both.
//!
//! 1. The manager tells the receiving agent what to expect (`PeerReceive`): a one-time token, the sending device's
//!    fingerprint, and the new instance's settings. It's good for 15 minutes.
//! 2. It tells the sending agent where to send (`PeerSend`): the receiver's addresses, its fingerprint, the token.
//! 3. The sender connects to the receiver's usual port as a TLS client with its own device certificate. Each side
//!    pins the other's certificate (the fingerprints came from the manager, which both already trust), the token
//!    must match, and it works once. The folder goes across as a tar stream, checked with SHA-256 at the end.
//!
//! Nothing but these messages is possible on such a connection, and a device that wasn't introduced gets nowhere.

use crate::files::Files;
use crate::server::Server;
use crate::Agent;
use satellite_proto::{read_frame, write_frame, Frame, InstanceSpec, JobEvent, Msg};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A transfer the manager announced: expected from `from_fp`, until `expires`.
pub struct Expected {
    pub from_fp: String,
    pub spec: InstanceSpec,
    pub expires: Instant,
}

#[derive(Default)]
pub struct Pending(Mutex<HashMap<String, Expected>>);

impl Pending {
    pub fn add(&self, token: String, e: Expected) {
        let mut m = self.0.lock().unwrap();
        m.retain(|_, x| x.expires > Instant::now());
        m.insert(token, e);
    }
    /// Takes the transfer for `token`, if it's still good and meant for the device `fp`.
    pub fn take(&self, token: &str, fp: &str) -> anyhow::Result<InstanceSpec> {
        let mut m = self.0.lock().unwrap();
        let e = m.remove(token).ok_or_else(|| anyhow::anyhow!("no such transfer (it may have expired)"))?;
        if e.expires < Instant::now() {
            anyhow::bail!("the transfer expired");
        }
        if e.from_fp != fp {
            anyhow::bail!("this transfer was meant for another device");
        }
        Ok(e.spec)
    }
}

/// The receiving end, while the folder arrives: tar unpacks it into the new folder as it comes.
pub struct Receiving {
    spec: InstanceSpec,
    dir: PathBuf,
    child: tokio::process::Child,
    stdin: Option<tokio::process::ChildStdin>,
    hash: Sha256,
}

impl Receiving {
    /// Makes the new instance's folder (it must not exist yet) and starts unpacking into it.
    pub fn start(files: &Files, spec: InstanceSpec) -> anyhow::Result<Receiving> {
        if let Some(a) = crate::games::required_arch(&spec.game) {
            if a != std::env::consts::ARCH {
                anyhow::bail!("this is a {a} server and this device is {}", std::env::consts::ARCH);
            }
        }
        // spec.dir is already the real path (checked against the allowed folders by PeerReceive)
        let _ = files;
        let dir = std::path::PathBuf::from(&spec.dir);
        if std::fs::symlink_metadata(&dir).is_ok() {
            anyhow::bail!("{} already exists", dir.display());
        }
        // the folder is made for the instance's user, who then unpacks into it
        let ids = if crate::pty::is_root() { Some(crate::setup::owner_ids(&spec.run_as)?) } else { None };
        crate::own::make_dirs(&dir, ids)?;
        let mut cmd = tokio::process::Command::new("tar");
        crate::own::command_as(&mut cmd, ids);
        let mut child = cmd
            .args(["-x", "-f", "-", "--no-same-owner"])
            .current_dir(&dir)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| anyhow::anyhow!("can't run tar: {e}"))?;
        let stdin = child.stdin.take();
        Ok(Receiving { spec, dir, child, stdin, hash: Sha256::new() })
    }

    pub async fn data(&mut self, d: &[u8]) -> anyhow::Result<()> {
        self.hash.update(d);
        let Some(w) = self.stdin.as_mut() else { anyhow::bail!("already finished") };
        w.write_all(d).await.map_err(|e| anyhow::anyhow!("unpacking failed: {e}"))
    }

    /// The end: checks the checksum, gives the folder to the instance's user, and adds the instance.
    pub async fn finish(mut self, sha256: &str) -> anyhow::Result<InstanceSpec> {
        drop(self.stdin.take());
        let mut err = String::new();
        if let Some(mut e) = self.child.stderr.take() {
            let _ = e.read_to_string(&mut err).await;
        }
        let st = self.child.wait().await?;
        let r = async {
            if !st.success() {
                anyhow::bail!("unpacking failed: {}", err.lines().last().unwrap_or(""));
            }
            if hex::encode(self.hash.clone().finalize()) != sha256 {
                anyhow::bail!("the folder arrived damaged (checksum mismatch)");
            }
            let mut spec = self.spec.clone();
            spec.dir = self.dir.to_string_lossy().into();
            spec.autostart = false;
            crate::instances::reg().create(spec)
        }
        .await;
        if r.is_err() {
            self.abort();
        }
        r
    }

    /// Gives up: stops tar and removes what arrived.
    pub fn abort(&mut self) {
        let _ = self.child.start_kill();
        let _ = crate::files::remove_tree(&self.dir);
    }
}

/// Sends a stopped instance's folder to another device. Returns the new instance's id there.
#[allow(clippy::too_many_arguments)]
pub async fn send(agent: Arc<Agent>, server: Arc<Server>, files: Files, to_addrs: Vec<String>, to_fp: String, token: String, remove_after: bool, emit: impl Fn(JobEvent), stop: Arc<AtomicBool>) -> anyhow::Result<serde_json::Value> {
    if server.pid().is_some() {
        anyhow::bail!("stop {} before sending it", server.name());
    }
    let _busy = server.hold("being sent to another device")?;
    let dir = server.dir();
    let d2 = dir.clone();
    let total = tokio::task::spawn_blocking(move || crate::fileops::tree_size(&d2)).await?;
    let line = |l: String| emit(JobEvent { line: Some(l), ..Default::default() });

    // the receiver, pinned to the fingerprint the manager gave
    let (cfg, _) = satellite_proto::tls::client_config(&agent.identity, Some(to_fp.clone()))?;
    let connector = tokio_rustls::TlsConnector::from(Arc::new(cfg));
    let mut last_err = String::from("no address to try");
    let mut tls = None;
    for a in &to_addrs {
        line(format!("Connecting to {a}"));
        match tokio::time::timeout(Duration::from_secs(8), tokio::net::TcpStream::connect(a)).await {
            Ok(Ok(tcp)) => {
                let name = rustls_pki_types::ServerName::try_from("satellite-device")?.to_owned();
                match tokio::time::timeout(Duration::from_secs(10), connector.connect(name, tcp)).await {
                    Ok(Ok(t)) => {
                        tls = Some(t);
                        break;
                    }
                    Ok(Err(e)) => last_err = format!("{a}: {e}"),
                    Err(_) => last_err = format!("{a}: no secure connection"),
                }
            }
            Ok(Err(e)) => last_err = format!("{a}: {e}"),
            Err(_) => last_err = format!("{a}: no answer"),
        }
    }
    let Some(tls) = tls else { anyhow::bail!("couldn't reach the other device ({last_err}); both devices must be able to reach each other") };
    let (mut rd, mut wr) = tokio::io::split(tls);
    write_frame(&mut wr, &Frame::Msg(Msg::PeerHello { token, bytes: total })).await?;

    // the folder as a tar stream
    let mut cmd = tokio::process::Command::new("tar");
    crate::own::command_as(&mut cmd, if crate::pty::is_root() { Some(crate::mods::owner(&server)?) } else { None });
    let mut tar = cmd
        .arg("-cf")
        .arg("-")
        .arg("-C")
        .arg(&dir)
        .arg(".")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut out = tar.stdout.take().unwrap();
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let (mut sent, mut last) = (0u64, Instant::now());
    line(format!("Sending {} ({} MB)", server.name(), total / 1_000_000));
    let send_result: anyhow::Result<()> = async {
        loop {
            if stop.load(Ordering::Relaxed) {
                anyhow::bail!("stopped");
            }
            let n = out.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
            write_frame(&mut wr, &Frame::Data(0, buf[..n].to_vec())).await?;
            sent += n as u64;
            if last.elapsed() > Duration::from_millis(300) {
                last = Instant::now();
                emit(JobEvent { progress: Some((sent as f32 / total.max(1) as f32).min(0.99)), ..Default::default() });
            }
        }
        if !tar.wait().await?.success() {
            anyhow::bail!("couldn't read the folder");
        }
        write_frame(&mut wr, &Frame::Msg(Msg::PeerEnd { sha256: hex::encode(hash.clone().finalize()) })).await?;
        Ok(())
    }
    .await;
    // the receiver's answer (it may have refused early, e.g. no space)
    let answer = tokio::time::timeout(Duration::from_secs(30 * 60), async {
        loop {
            match read_frame(&mut rd).await {
                Ok(Frame::Msg(Msg::PeerResult { ok, msg, id })) => return Some((ok, msg, id)),
                Ok(Frame::Msg(Msg::Error { msg })) => return Some((false, msg, String::new())),
                Ok(_) => continue,
                Err(_) => return None,
            }
        }
    })
    .await
    .ok()
    .flatten();
    let new_id = match (send_result, answer) {
        (_, Some((true, _, id))) => id,
        (_, Some((false, msg, _))) => anyhow::bail!("the other device refused: {msg}"),
        (Err(e), None) => return Err(e),
        (Ok(()), None) => anyhow::bail!("the other device didn't confirm"),
    };
    agent.state.audit(&format!("instance {}", server.id), &format!("sent to device {}", satellite_proto::short_fp(&to_fp)));
    if remove_after {
        drop(_busy);
        crate::instances::reg().remove(&server.id)?;
        let shown = files.shown(&dir);
        files.trash(&[shown])?;
        line(format!("Moved; the folder here went to the trash ({})", dir.display()));
    }
    Ok(serde_json::json!({ "id": new_id, "moved": remove_after }))
}
