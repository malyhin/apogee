//! satellite-cli: a command-line manager, for testing agents and for scripts.
//!
//!   satellite-cli discover [SECONDS]
//!   satellite-cli pair ADDR CODE [USER PASSWORD]     (USER/PASSWORD create the account on a new device)
//!   satellite-cli do ADDR USER PASSWORD 'OP-JSON'     e.g. '{"op":"server_status"}'
//!   satellite-cli console ADDR USER PASSWORD [SECONDS] [TEXT-TO-TYPE]
//!   satellite-cli shell ADDR USER PASSWORD [SECONDS] [TEXT-TO-TYPE]
//!   satellite-cli stats ADDR USER PASSWORD [SECONDS]
//!   satellite-cli upload ADDR USER PASSWORD LOCAL-FILE REMOTE-PATH
//!   satellite-cli download ADDR USER PASSWORD REMOTE-PATH LOCAL-FILE
//! The manager identity and paired devices live in $SATELLITE_HOME (default ~/.config/satellite-cli).
//!
//! Release signing (agent updates are only installed when signed with the release key):
//!   satellite-cli keygen                 makes a key pair: the public key goes in server/keys/update.pub, the private
//!                                        key into the GitHub secret SATELLITE_SIGNING_KEY
//!   satellite-cli sign FILE...           writes FILE.sig for each, with the key in $SATELLITE_SIGNING_KEY
//!   satellite-cli verify FILE PUBKEY     checks FILE.sig

use satellite_core::{Incoming, KnownDevice, Session, Store};
use satellite_proto::{Op, StreamKind};
use std::io::Write;
use std::time::Duration;

fn home() -> std::path::PathBuf {
    std::env::var("SATELLITE_HOME").map(Into::into).unwrap_or_else(|_| std::path::PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into())).join(".config/satellite-cli"))
}

fn arg(a: &[String], i: usize, what: &str) -> anyhow::Result<String> {
    a.get(i).cloned().ok_or_else(|| anyhow::anyhow!("missing {what}"))
}

async fn open(store: &Store, addr: &str, user: &str, pw: &str) -> anyhow::Result<(Session, tokio::sync::mpsc::Receiver<Incoming>)> {
    let pinned = store.devices().into_iter().find(|d| d.addr == addr).map(|d| d.fingerprint).ok_or_else(|| anyhow::anyhow!("not paired with {addr} yet"))?;
    let (s, rx) = Session::connect(addr, &store.identity, Some(pinned), "satellite-cli").await?;
    s.login(user, pw).await?;
    Ok((s, rx))
}

async fn stream(store: &Store, a: &[String], kind: StreamKind) -> anyhow::Result<()> {
    let (s, mut rx) = open(store, &arg(a, 1, "address")?, &arg(a, 2, "user")?, &arg(a, 3, "password")?).await?;
    let secs: u64 = a.get(4).and_then(|x| x.parse().ok()).unwrap_or(5);
    // console of a given instance: SATELLITE_INSTANCE=<id> (default: the first)
    let id = s.open_stream(kind, 120, 30, &std::env::var("SATELLITE_INSTANCE").unwrap_or_default()).await?;
    if let Some(t) = a.get(5) {
        tokio::time::sleep(Duration::from_millis(700)).await;
        s.send_input(id, format!("{t}\n").into_bytes()).await?;
    }
    let end = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        match tokio::time::timeout_at(end, rx.recv()).await {
            Err(_) | Ok(None) => break,
            Ok(Some(Incoming::Data(i, d))) if i == id => {
                std::io::stdout().write_all(&d)?;
                std::io::stdout().flush()?;
            }
            Ok(Some(Incoming::StreamClosed(i, r))) if i == id => {
                println!("\n[stream closed: {r}]");
                break;
            }
            Ok(Some(Incoming::Closed(r))) => {
                println!("\n[connection closed: {r}]");
                break;
            }
            Ok(Some(_)) => {}
        }
    }
    s.close_stream(id).await?;
    println!();
    Ok(())
}

/// What's signed for a release file: its name and SHA-256 (the agent checks the same; see agent/src/update.rs).
fn signed_message(name: &str, data: &[u8]) -> Vec<u8> {
    use sha2_shim::digest;
    format!("satellite-update-v1\n{name}\n{}\n", digest(data)).into_bytes()
}

mod sha2_shim {
    /// SHA-256 as hex, with ring (no extra crate).
    pub fn digest(data: &[u8]) -> String {
        ring::digest::digest(&ring::digest::SHA256, data).as_ref().iter().map(|b| format!("{b:02x}")).collect()
    }
}

fn signing(a: &[String]) -> Option<anyhow::Result<()>> {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD;
    let name_of = |f: &str| std::path::Path::new(f).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    Some(match a.first().map(String::as_str)? {
        "keygen" => (|| {
            let rng = ring::rand::SystemRandom::new();
            let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| anyhow::anyhow!("couldn't make a key"))?;
            let kp = ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).map_err(|_| anyhow::anyhow!("bad key"))?;
            println!("Public key (put it in server/keys/update.pub, replacing NONE, and commit it):\n  {}\n", b64.encode(ring::signature::KeyPair::public_key(&kp).as_ref()));
            println!("Private key (the GitHub secret SATELLITE_SIGNING_KEY; keep a copy somewhere safe, offline; never commit it):\n  {}", b64.encode(pkcs8.as_ref()));
            Ok(())
        })(),
        "sign" => (|| {
            let key = std::env::var("SATELLITE_SIGNING_KEY").map_err(|_| anyhow::anyhow!("set SATELLITE_SIGNING_KEY to the private key"))?;
            let kp = ring::signature::Ed25519KeyPair::from_pkcs8(&b64.decode(key.trim())?).map_err(|_| anyhow::anyhow!("SATELLITE_SIGNING_KEY isn't a key from keygen"))?;
            if a.len() < 2 {
                anyhow::bail!("which files?");
            }
            for f in &a[1..] {
                let data = std::fs::read(f)?;
                let sig = kp.sign(&signed_message(&name_of(f), &data));
                std::fs::write(format!("{f}.sig"), format!("satellite-sig-v1 {}\n", b64.encode(sig.as_ref())))?;
                println!("signed {f}");
            }
            Ok(())
        })(),
        "verify" => (|| {
            let f = arg(a, 1, "file")?;
            let key = b64.decode(arg(a, 2, "public key")?.trim())?;
            let sig_text = std::fs::read_to_string(format!("{f}.sig"))?;
            let sig = b64.decode(sig_text.split_whitespace().nth(1).unwrap_or_default())?;
            ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key).verify(&signed_message(&name_of(&f), &std::fs::read(&f)?), &sig).map_err(|_| anyhow::anyhow!("the signature doesn't match"))?;
            println!("{f}: good signature");
            Ok(())
        })(),
        _ => return None,
    })
}

async fn main_() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if let Some(r) = signing(&a) {
        return r;
    }
    let store = Store::open(&home())?;
    match a.first().map(String::as_str) {
        Some("discover") => {
            let secs = a.get(1).and_then(|x| x.parse().ok()).unwrap_or(3);
            for f in tokio::task::spawn_blocking(move || satellite_core::discovery::scan(secs)).await?? {
                println!("{}  {}  mode={} fp={} v{}", f.addr(), f.name, f.mode, satellite_proto::short_fp(&f.fingerprint), f.version);
            }
        }
        Some("pair") => {
            let addr = arg(&a, 1, "address")?;
            let (s, _rx) = Session::connect(&addr, &store.identity, None, "satellite-cli").await?;
            println!("device: {} \"{}\" ({}), mode {:?}", s.agent.name, s.agent.words, satellite_proto::short_fp(&s.device_fp), s.agent.mode);
            s.pair(&arg(&a, 2, "code")?).await?;
            println!("paired");
            if let (Some(u), Some(p)) = (a.get(3), a.get(4)) {
                if s.has_users {
                    s.login(u, p).await?;
                    println!("logged in as {u}");
                } else {
                    s.setup_user(u, p).await?;
                    println!("account {u} created");
                }
            }
            store.save_device(KnownDevice { fingerprint: s.device_fp.clone(), name: s.agent.name.clone(), addr, user: a.get(3).cloned(), mode: s.agent.mode, paired_unix: 0, description: None })?;
        }
        Some("do") => {
            let (s, _rx) = open(&store, &arg(&a, 1, "address")?, &arg(&a, 2, "user")?, &arg(&a, 3, "password")?).await?;
            let (s, mut rx) = (s, _rx);
            let op: Op = serde_json::from_str(&arg(&a, 4, "op json")?)?;
            let v = s.request(op).await?;
            println!("{}", serde_json::to_string_pretty(&v)?);
            // a job: follow its progress until it ends
            if let Some(job) = v.get("job").and_then(|j| j.as_u64()) {
                while let Some(m) = rx.recv().await {
                    if let Incoming::Event(satellite_proto::Event::Job(e)) = m {
                        if e.id != job { continue; }
                        if let Some(l) = &e.line { println!("job: {l}"); }
                        if e.done {
                            println!("job {}: {}", if e.ok { "finished" } else { "failed" }, e.result.map(|r| r.to_string()).unwrap_or_default());
                            break;
                        }
                    }
                }
            }
        }
        Some("upload") => {
            let (s, _rx) = open(&store, &arg(&a, 1, "address")?, &arg(&a, 2, "user")?, &arg(&a, 3, "password")?).await?;
            let mut last = 0u64;
            let p = s
                .upload(std::path::Path::new(&arg(&a, 4, "local file")?), &arg(&a, 5, "remote path")?, |sent, total| {
                    if sent - last > total / 10 || sent == total {
                        last = sent;
                        eprintln!("{} / {} bytes", sent, total);
                    }
                })
                .await?;
            println!("uploaded to {p}");
        }
        Some("download") => {
            let (s, _rx) = open(&store, &arg(&a, 1, "address")?, &arg(&a, 2, "user")?, &arg(&a, 3, "password")?).await?;
            let local = arg(&a, 5, "local file")?;
            let mut f = std::fs::File::create(&local)?;
            let mut last = 0u64;
            let n = s
                .download(&arg(&a, 4, "remote path")?, |b| f.write_all(b), |got, total| {
                    if got - last > total / 10 || got == total {
                        last = got;
                        eprintln!("{got} / {total} bytes");
                    }
                }, &std::sync::atomic::AtomicBool::new(false))
                .await?;
            println!("downloaded {n} bytes to {local}");
        }
        Some("console") => stream(&store, &a, StreamKind::ServerConsole).await?,
        Some("shell") => stream(&store, &a, StreamKind::SystemShell).await?,
        Some("stats") => {
            let (s, mut rx) = open(&store, &arg(&a, 1, "address")?, &arg(&a, 2, "user")?, &arg(&a, 3, "password")?).await?;
            let secs: u64 = a.get(4).and_then(|x| x.parse().ok()).unwrap_or(5);
            s.request(Op::Stats { on: true }).await?;
            let end = tokio::time::Instant::now() + Duration::from_secs(secs);
            while let Ok(Some(m)) = tokio::time::timeout_at(end, rx.recv()).await {
                if let Incoming::Event(e) = m {
                    println!("{}", serde_json::to_string(&e)?);
                }
            }
        }
        _ => println!("{}", include_str!("main.rs").lines().take(10).map(|l| l.trim_start_matches("//!").trim_start_matches(' ')).collect::<Vec<_>>().join("\n")),
    }
    Ok(())
}

fn main() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    if let Err(e) = rt.block_on(main_()) {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}
