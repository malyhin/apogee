//! Rust's WebRCON on 127.0.0.1: game figures (`serverinfo`, one request per sample) and any command (players,
//! bans, chat, saving, plugins). The password never leaves the device and the port isn't reachable from the network (the
//! server listens on 127.0.0.1 only).

use futures_util::{SinkExt, StreamExt};
use satellite_proto::GameStats;
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::{self, Message};

/// A command on its way to a server, and where its reply goes.
struct Ask {
    id: i64,
    text: String,
    reply: oneshot::Sender<String>,
}

/// Where a server's RCON is: a port on the device's loopback, or on the server's own when it has a network of its own
/// (then the instance's identity, too).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct At {
    port: u16,
    inside: Option<String>,
}

impl From<u16> for At {
    fn from(port: u16) -> At {
        At { port, inside: None }
    }
}

type Ws = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

async fn connect(at: &At, password: &str) -> Result<Ws, tungstenite::Error> {
    let tcp = match &at.inside {
        None => tokio::net::TcpStream::connect(("127.0.0.1", at.port)).await?,
        Some(id) => {
            let (id, port) = (id.clone(), at.port);
            let fd = tokio::task::spawn_blocking(move || crate::sandbox::connect(&id, port, false)).await.map_err(std::io::Error::other)??;
            let s = std::net::TcpStream::from(fd);
            s.set_nonblocking(true)?;
            tokio::net::TcpStream::from_std(s)?
        }
    };
    Ok(tokio_tungstenite::client_async(format!("ws://127.0.0.1:{}/{password}", at.port), tcp).await?.0)
}

/// The open connection to each server, by where it is. Every command goes over the same one: Rust allows 5 connections from
/// an address, and takes a while to notice that one is gone, so a connection for each command soon gets refused.
fn lines() -> &'static Mutex<HashMap<At, mpsc::UnboundedSender<Ask>>> {
    static L: OnceLock<Mutex<HashMap<At, mpsc::UnboundedSender<Ask>>>> = OnceLock::new();
    L.get_or_init(Default::default)
}

/// Hands a command to the server's connection, opening one if there's none (any more).
fn send(at: At, password: &str, ask: Ask) {
    let mut lines = lines().lock().unwrap();
    let ask = match lines.get(&at) {
        Some(l) => match l.send(ask) {
            Ok(()) => return,
            Err(back) => back.0,
        },
        None => ask,
    };
    let (tx, rx) = mpsc::unbounded_channel();
    let _ = tx.send(ask);
    lines.insert(at.clone(), tx);
    tokio::spawn(line(at, password.to_string(), rx));
}

/// One connection, until the server ends it. The commands still waiting then fail: they aren't sent again, as they
/// may have been carried out.
async fn line(at: At, password: String, mut asks: mpsc::UnboundedReceiver<Ask>) {
    let mut tries = 0;
    let mut ws = loop {
        match connect(&at, &password).await {
            Ok(ws) => break ws,
            // refused by the game, not by the system: it has too many connections for now
            Err(e) if tries < 8 && !matches!(&e, tungstenite::Error::Io(e) if e.kind() == std::io::ErrorKind::ConnectionRefused) => tries += 1,
            Err(_) => return,
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    let mut waiting: HashMap<i64, oneshot::Sender<String>> = HashMap::new();
    loop {
        tokio::select! {
            ask = asks.recv() => {
                let Some(ask) = ask else { return };
                // whoever gave up, or never gets a reply (some commands have none), is forgotten here
                waiting.retain(|_, w| !w.is_closed());
                let text = serde_json::json!({ "Identifier": ask.id, "Message": ask.text, "Name": "satellite" }).to_string();
                waiting.insert(ask.id, ask.reply);
                if ws.send(Message::Text(text.into())).await.is_err() {
                    return;
                }
            }
            m = ws.next() => {
                let Some(Ok(m)) = m else { return };
                let Message::Text(t) = m else { continue };
                // the server also sends everything it prints, with other numbers
                let Ok(v) = serde_json::from_str::<serde_json::Value>(t.as_str()) else { continue };
                if let Some(w) = v["Identifier"].as_i64().and_then(|id| waiting.remove(&id)) {
                    let _ = w.send(v["Message"].as_str().unwrap_or_default().to_string());
                }
            }
        }
    }
}

pub async fn serverinfo(at: impl Into<At>, password: &str) -> Option<GameStats> {
    let info: serde_json::Value = serde_json::from_str(&command(at, password, "serverinfo", 3).await.ok()?).ok()?;
    let u = |k: &str| info.get(k).and_then(|x| x.as_u64());
    let s = |k: &str| info.get(k).map(|x| x.as_str().map(String::from).unwrap_or_else(|| x.to_string()));
    Some(GameStats {
        fps: info.get("Framerate").and_then(|x| x.as_f64()).map(|f| f as f32),
        players: u("Players").map(|x| x as u32),
        max_players: u("MaxPlayers").map(|x| x as u32),
        queued: u("Queued").map(|x| x as u32),
        entities: u("EntityCount"),
        managed_memory_mb: u("Memory"),
        hostname: s("Hostname"),
        map: s("Map"),
        protocol: s("Protocol"),
    })
}

/// Where the RCON is and its password, of an instance that has RCON (Rust), while it runs.
pub fn of(s: &crate::server::Server) -> anyhow::Result<(At, String)> {
    let port = s.rcon_port().ok_or_else(|| anyhow::anyhow!("{} has no RCON (only Rust servers do)", s.name()))?;
    if s.pid().is_none() {
        anyhow::bail!("{} isn't running", s.name());
    }
    let pw = crate::instances::reg_secret().ok_or_else(|| anyhow::anyhow!("no RCON password on this device"))?;
    Ok((At { port, inside: crate::sandbox::own_network(&s.spec()).then(|| s.id.clone()) }, pw))
}

/// Runs a command and returns the server's reply (its "Message"). Waits up to `secs` (a save can take a while).
pub async fn command(at: impl Into<At>, password: &str, cmd: &str, secs: u64) -> anyhow::Result<String> {
    static NEXT: AtomicI64 = AtomicI64::new(7100);
    // a number of its own, and one the game reads as an int
    let id = 7100 + NEXT.fetch_add(1, Ordering::Relaxed) % 1_000_000_000;
    let (reply, answer) = oneshot::channel();
    send(at.into(), password, Ask { id, text: cmd.to_string(), reply });
    match tokio::time::timeout(Duration::from_secs(secs), answer).await {
        Ok(Ok(r)) => Ok(r),
        Ok(Err(_)) => anyhow::bail!("RCON isn't answering (is the server fully started?)"),
        Err(_) => anyhow::bail!("RCON didn't answer within {secs} s"),
    }
}

/// Quotes an argument for a Rust console command.
pub fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace(['"', '\n', '\r'], " "))
}

/// Everything RCON sends, live (chat comes this way): calls `on` for each message until the connection ends.
pub async fn listen(at: At, password: &str, mut on: impl FnMut(serde_json::Value)) {
    let Ok(mut ws) = connect(&at, password).await else { return };
    while let Some(Ok(m)) = ws.next().await {
        if let Message::Text(t) = m {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(t.as_str()) {
                on(v);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in game server: takes `limit` connections in all, answers after some output of its own (never to
    /// "quiet"), and hangs up on "bye". Gives its port and how many connections it took.
    async fn game(limit: usize) -> (u16, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let seen = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = seen.clone();
        tokio::spawn(async move {
            while let Ok((c, _)) = l.accept().await {
                if n.fetch_add(1, Ordering::SeqCst) >= limit {
                    continue;
                }
                tokio::spawn(async move {
                    let mut ws = tokio_tungstenite::accept_async(c).await.unwrap();
                    while let Some(Ok(Message::Text(t))) = ws.next().await {
                        let v: serde_json::Value = serde_json::from_str(t.as_str()).unwrap();
                        let say = |id: i64, m: String| Message::Text(serde_json::json!({ "Identifier": id, "Message": m, "Type": "Generic" }).to_string().into());
                        ws.send(say(0, "something the server prints".into())).await.unwrap();
                        match v["Message"].as_str().unwrap() {
                            "quiet" => {}
                            "bye" => return,
                            m => ws.send(say(v["Identifier"].as_i64().unwrap(), format!("did {m}"))).await.unwrap(),
                        }
                    }
                });
            }
        });
        (port, seen)
    }

    #[tokio::test]
    async fn commands_share_a_connection() {
        let (port, seen) = game(2).await;
        let (a, b, q) = tokio::join!(command(port, "pw", "one", 3), command(port, "pw", "two", 3), command(port, "pw", "quiet", 1));
        assert_eq!((a.unwrap().as_str(), b.unwrap().as_str()), ("did one", "did two"));
        // no reply isn't a broken connection
        assert!(q.unwrap_err().to_string().contains("didn't answer within"));
        for i in 0..20 {
            assert_eq!(command(port, "pw", &format!("n{i}"), 3).await.unwrap(), format!("did n{i}"));
        }
        assert_eq!(seen.load(Ordering::SeqCst), 1);
        // the server restarts: what was waiting fails at once, and the next command connects again
        assert!(command(port, "pw", "bye", 3).await.unwrap_err().to_string().contains("isn't answering"));
        assert_eq!(command(port, "pw", "again", 3).await.unwrap(), "did again");
        assert_eq!(seen.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn no_server_is_said_at_once() {
        let port = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
        let t = std::time::Instant::now();
        assert!(command(port, "pw", "one", 5).await.is_err() && t.elapsed().as_secs() < 2);
    }
}
