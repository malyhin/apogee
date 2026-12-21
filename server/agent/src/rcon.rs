//! Rust's WebRCON on 127.0.0.1: game figures (`serverinfo`, one request per sample) and any command (players,
//! bans, chat, saving). The password never leaves the device and the port isn't reachable from the network (the
//! server listens on 127.0.0.1 only).

use futures_util::{SinkExt, StreamExt};
use satellite_proto::GameStats;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

pub async fn serverinfo(port: u16, password: &str) -> Option<GameStats> {
    let url = format!("ws://127.0.0.1:{port}/{password}");
    let work = async {
        let (mut ws, _) = tokio_tungstenite::connect_async(url).await.ok()?;
        let id = 7001;
        ws.send(Message::Text(serde_json::json!({"Identifier": id, "Message": "serverinfo", "Name": "satellite"}).to_string().into())).await.ok()?;
        while let Some(Ok(m)) = ws.next().await {
            let Message::Text(t) = m else { continue };
            let v: serde_json::Value = serde_json::from_str(t.as_str()).ok()?;
            if v.get("Identifier").and_then(|i| i.as_i64()) != Some(id) {
                continue;
            }
            let info: serde_json::Value = serde_json::from_str(v.get("Message")?.as_str()?).ok()?;
            let _ = ws.close(None).await;
            let u = |k: &str| info.get(k).and_then(|x| x.as_u64());
            let s = |k: &str| info.get(k).map(|x| x.as_str().map(String::from).unwrap_or_else(|| x.to_string()));
            return Some(GameStats {
                fps: info.get("Framerate").and_then(|x| x.as_f64()).map(|f| f as f32),
                players: u("Players").map(|x| x as u32),
                max_players: u("MaxPlayers").map(|x| x as u32),
                queued: u("Queued").map(|x| x as u32),
                entities: u("EntityCount"),
                managed_memory_mb: u("Memory"),
                hostname: s("Hostname"),
                map: s("Map"),
                protocol: s("Protocol"),
            });
        }
        None
    };
    tokio::time::timeout(Duration::from_secs(3), work).await.ok().flatten()
}

/// The RCON port and password of an instance that has RCON (Rust), while it runs.
pub fn of(s: &crate::server::Server) -> anyhow::Result<(u16, String)> {
    let port = s.rcon_port().ok_or_else(|| anyhow::anyhow!("{} has no RCON (only Rust servers do)", s.name()))?;
    if s.pid().is_none() {
        anyhow::bail!("{} isn't running", s.name());
    }
    let pw = crate::instances::reg_secret().ok_or_else(|| anyhow::anyhow!("no RCON password on this device"))?;
    Ok((port, pw))
}

/// Runs a command and returns the server's reply (its "Message"). Waits up to `secs` (a save can take a while).
pub async fn command(port: u16, password: &str, cmd: &str, secs: u64) -> anyhow::Result<String> {
    let url = format!("ws://127.0.0.1:{port}/{password}");
    let id: i64 = 7100 + (rand::random::<u16>() as i64);
    let work = async {
        let (mut ws, _) = tokio_tungstenite::connect_async(url).await.map_err(|_| anyhow::anyhow!("RCON isn't answering (is the server fully started?)"))?;
        ws.send(Message::Text(serde_json::json!({"Identifier": id, "Message": cmd, "Name": "satellite"}).to_string().into())).await?;
        while let Some(m) = ws.next().await {
            let Message::Text(t) = m? else { continue };
            let Ok(v) = serde_json::from_str::<serde_json::Value>(t.as_str()) else { continue };
            if v.get("Identifier").and_then(|i| i.as_i64()) != Some(id) {
                continue;
            }
            let _ = ws.close(None).await;
            return Ok(v.get("Message").and_then(|m| m.as_str()).unwrap_or_default().to_string());
        }
        anyhow::bail!("RCON closed without answering")
    };
    tokio::time::timeout(Duration::from_secs(secs), work).await.map_err(|_| anyhow::anyhow!("RCON didn't answer within {secs} s"))?
}

/// Quotes an argument for a Rust console command.
pub fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace(['"', '\n', '\r'], " "))
}

/// Everything RCON sends, live (chat comes this way): calls `on` for each message until the connection ends.
pub async fn listen(port: u16, password: &str, mut on: impl FnMut(serde_json::Value)) {
    let url = format!("ws://127.0.0.1:{port}/{password}");
    let Ok((mut ws, _)) = tokio_tungstenite::connect_async(url).await else { return };
    while let Some(Ok(m)) = ws.next().await {
        if let Message::Text(t) = m {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(t.as_str()) {
                on(v);
            }
        }
    }
}
