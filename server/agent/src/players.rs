//! Players on a Rust server, over RCON: who's online, bans, kicking, banning, admins and moderators, messages to
//! everyone, and the chat (followed live while the server runs: the last 200 messages are kept in memory).

use crate::server::Server;
use satellite_proto::{ChatMessage, Event};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

const CHAT_KEEP: usize = 200;

fn steam_id(id: &str) -> anyhow::Result<&str> {
    let id = id.trim();
    if id.len() != 17 || !id.bytes().all(|b| b.is_ascii_digit()) {
        anyhow::bail!("{id:?} isn't a Steam ID (17 digits)");
    }
    Ok(id)
}

async fn rcon(s: &Arc<Server>, cmd: &str) -> anyhow::Result<String> {
    let (port, pw) = crate::rcon::of(s)?;
    crate::rcon::command(port, &pw, cmd, 20).await
}

/// Who's online.
pub async fn players(s: &Arc<Server>) -> anyhow::Result<serde_json::Value> {
    let reply = rcon(s, "playerlist").await?;
    let list: Vec<serde_json::Value> = serde_json::from_str(&reply).map_err(|_| anyhow::anyhow!("the server's player list couldn't be read"))?;
    let out: Vec<serde_json::Value> = list
        .iter()
        .map(|p| {
            serde_json::json!({
                "steam_id": p["SteamID"].as_str().map(String::from).unwrap_or_else(|| p["SteamID"].to_string()),
                "name": p["DisplayName"],
                "ping": p["Ping"],
                "address": p["Address"],
                "connected_secs": p["ConnectedSeconds"],
                "health": p["Health"],
                "violations": p["VoiationLevel"],
            })
        })
        .collect();
    Ok(serde_json::json!({ "players": out }))
}

/// The ban list (as `banlistex` prints it: number, Steam ID, "name", "reason", expiry).
pub async fn bans(s: &Arc<Server>) -> anyhow::Result<serde_json::Value> {
    let reply = rcon(s, "banlistex").await?;
    Ok(serde_json::json!({ "bans": parse_bans(&reply), "raw": reply }))
}

fn parse_bans(text: &str) -> Vec<serde_json::Value> {
    text.lines()
        .filter_map(|l| {
            let id = l.split_whitespace().find(|w| w.len() == 17 && w.bytes().all(|b| b.is_ascii_digit()))?;
            let quoted: Vec<&str> = l.split('"').skip(1).step_by(2).collect();
            let expires = l.rsplit('"').next().map(str::trim).and_then(|x| x.parse::<i64>().ok());
            Some(serde_json::json!({ "steam_id": id, "name": quoted.first().unwrap_or(&""), "reason": quoted.get(1).unwrap_or(&""), "expires": expires }))
        })
        .collect()
}

/// kick, ban, unban, owner, moderator, remove_owner, remove_moderator. Changes to bans and roles are saved.
pub async fn action(s: &Arc<Server>, action: &str, id: &str, name: &str, reason: &str) -> anyhow::Result<String> {
    let id = steam_id(id)?;
    let (q, r) = (crate::rcon::quote(name), crate::rcon::quote(reason));
    let (cmd, persist) = match action {
        "kick" => (format!("kick {id} {r}"), false),
        "ban" => (format!("banid {id} {q} {r}"), true),
        "unban" => (format!("unban {id}"), true),
        "owner" => (format!("ownerid {id} {q} {r}"), true),
        "moderator" => (format!("moderatorid {id} {q} {r}"), true),
        "remove_owner" => (format!("removeowner {id}"), true),
        "remove_moderator" => (format!("removemoderator {id}"), true),
        a => anyhow::bail!("unknown action {a:?}"),
    };
    let reply = rcon(s, &cmd).await?;
    if persist {
        let _ = rcon(s, "server.writecfg").await;
    }
    Ok(reply)
}

pub async fn say(s: &Arc<Server>, message: &str) -> anyhow::Result<()> {
    let m = message.trim();
    if m.is_empty() {
        anyhow::bail!("an empty message");
    }
    rcon(s, &format!("say {}", crate::rcon::quote(m))).await?;
    // Rust doesn't send the server's own messages back as chat: keep it here, so everyone's chat shows it
    chat().said.lock().unwrap().push_back((s.id.clone(), m.to_string(), std::time::Instant::now()));
    keep(ChatMessage { instance: s.id.clone(), time_unix: crate::state::now(), channel: 0, steam_id: "0".into(), name: "SERVER".into(), message: m.to_string() });
    Ok(())
}

/// Any command; its reply.
pub async fn command(s: &Arc<Server>, cmd: &str) -> anyhow::Result<String> {
    let c = cmd.trim();
    if c.is_empty() || c.contains('\n') {
        anyhow::bail!("one command, on one line");
    }
    rcon(s, c).await
}

/* ---------------- chat ---------------- */

struct Chat {
    kept: Mutex<HashMap<String, VecDeque<ChatMessage>>>,
    listening: Mutex<HashSet<String>>,
    /// messages this agent said lately (instance, text, when): if the game does echo one, it isn't shown twice
    said: Mutex<VecDeque<(String, String, std::time::Instant)>>,
}

fn chat() -> &'static Chat {
    static C: OnceLock<Chat> = OnceLock::new();
    C.get_or_init(|| Chat { kept: Mutex::new(HashMap::new()), listening: Mutex::new(HashSet::new()), said: Mutex::new(VecDeque::new()) })
}

pub fn history(id: &str) -> Vec<ChatMessage> {
    chat().kept.lock().unwrap().get(id).map(|d| d.iter().cloned().collect()).unwrap_or_default()
}

/// Follows the chat of every running Rust server (checked every 10 s).
pub fn start() {
    tokio::spawn(async {
        let mut tick = tokio::time::interval(Duration::from_secs(10));
        loop {
            tick.tick().await;
            for s in crate::instances::reg().all() {
                if s.status().state != satellite_proto::ServerState::Running {
                    continue;
                }
                let Ok((port, pw)) = crate::rcon::of(&s) else { continue };
                if !chat().listening.lock().unwrap().insert(s.id.clone()) {
                    continue;
                }
                let id = s.id.clone();
                tokio::spawn(async move {
                    crate::rcon::listen(port, &pw, |v| on_message(&id, v)).await;
                    chat().listening.lock().unwrap().remove(&id);
                });
            }
        }
    });
}

fn on_message(id: &str, v: serde_json::Value) {
    if v["Type"].as_str() != Some("Chat") {
        return;
    }
    let Some(m) = v["Message"].as_str().and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok()) else { return };
    let msg = ChatMessage {
        instance: id.to_string(),
        time_unix: m["Time"].as_u64().unwrap_or_else(crate::state::now),
        channel: m["Channel"].as_i64().unwrap_or(0),
        steam_id: m["UserId"].as_str().map(String::from).unwrap_or_else(|| m["UserId"].to_string()),
        name: m["Username"].as_str().unwrap_or_default().to_string(),
        message: m["Message"].as_str().unwrap_or_default().to_string(),
    };
    if msg.steam_id == "0" || msg.steam_id.is_empty() {
        let mut said = chat().said.lock().unwrap();
        said.retain(|(_, _, at)| at.elapsed() < Duration::from_secs(15));
        if let Some(i) = said.iter().position(|(i, t, _)| i == id && msg.message.contains(t.as_str())) {
            said.remove(i);
            return;
        }
    }
    keep(msg);
}

fn keep(msg: ChatMessage) {
    {
        let mut k = chat().kept.lock().unwrap();
        let d = k.entry(msg.instance.clone()).or_default();
        d.push_back(msg.clone());
        while d.len() > CHAT_KEEP {
            d.pop_front();
        }
    }
    crate::events::send(Event::Chat(msg));
}

#[cfg(test)]
mod tests {
    #[test]
    fn bans_and_chat() {
        let b = super::parse_bans("1 76561198000000001 \"Cheater\" \"aimbot\" -1\n2 76561198000000002 \"Other\" \"\" 1767225600\n");
        assert_eq!(b.len(), 2);
        assert_eq!(b[0]["name"], "Cheater");
        assert_eq!(b[0]["reason"], "aimbot");
        assert_eq!(b[1]["expires"], 1767225600i64);
        assert!(super::steam_id("76561198000000001").is_ok() && super::steam_id("1234").is_err());
        super::on_message("t", serde_json::json!({ "Type": "Chat", "Message": "{\"Channel\":0,\"Message\":\"hi all\",\"UserId\":\"76561198000000001\",\"Username\":\"Mike\",\"Time\":1767000000}" }));
        let h = super::history("t");
        assert_eq!((h[0].name.as_str(), h[0].message.as_str()), ("Mike", "hi all"));
    }
}
