//! Can players reach a server from the internet? Two checks:
//! - Steam's server list at the device's public address. A server announces itself to Steam (outgoing traffic,
//!   which works without port forwarding), so being listed means players can *find* it, not that they can join.
//! - A server query (A2S_INFO, what the server browser sends) to the device's own public address. The router
//!   only passes that back in when the port is forwarded, so an answer proves it's reachable. No answer means
//!   it isn't forwarded, or the router doesn't loop connections from inside back in (some don't): then it can't
//!   be told from here, and the hint says how to check from outside.

use crate::server::Server;
use std::sync::Arc;

fn lan_addresses() -> Vec<String> {
    // the addresses the device has on its networks (the router forwards to one of these)
    let out = std::process::Command::new("hostname").arg("-I").output().ok();
    out.map(|o| String::from_utf8_lossy(&o.stdout).split_whitespace().filter(|a| !a.contains(':')).map(String::from).collect()).unwrap_or_default()
}

/// Whether this UDP port is open where the server `pid` is (it can have a network of its own).
fn udp_listening(pid: u32, port: u16) -> bool {
    let hex = format!(":{port:04X} ");
    [format!("/proc/{pid}/net/udp"), format!("/proc/{pid}/net/udp6")].iter().any(|f| std::fs::read_to_string(f).unwrap_or_default().lines().skip(1).any(|l| l.split_whitespace().nth(1).is_some_and(|local| format!("{local} ").contains(&hex))))
}

/// Asks a Source-engine server for its info (A2S_INFO, with the challenge newer servers want). True if it answers.
fn a2s_answers(addr: std::net::SocketAddr) -> bool {
    std::net::UdpSocket::bind("0.0.0.0:0").and_then(|s| s.connect(addr).map(|_| s)).is_ok_and(a2s_on)
}

/// `a2s_answers`, on a socket that's connected to the server.
fn a2s_on(sock: std::net::UdpSocket) -> bool {
    let _ = sock.set_read_timeout(Some(std::time::Duration::from_millis(1200)));
    let base = b"\xFF\xFF\xFF\xFFTSource Engine Query\0".to_vec();
    let mut q = base.clone();
    let mut buf = [0u8; 1400];
    for _ in 0..4 {
        if sock.send(&q).is_err() {
            return false;
        }
        match sock.recv(&mut buf) {
            Ok(n) if n >= 5 && buf[..4] == [0xFF; 4] => match buf[4] {
                0x49 => return true,
                0x41 if n >= 9 => {
                    q = base.clone();
                    q.extend_from_slice(&buf[5..9]);
                }
                _ => return true, // it answered something: it's there
            },
            _ => {}
        }
    }
    false
}

pub async fn check(s: &Arc<Server>) -> anyhow::Result<serde_json::Value> {
    let spec = s.spec();
    let port_of = |n: &str| spec.ports.iter().find(|p| p.name == n).map(|p| p.port);
    let game = port_of("game").ok_or_else(|| anyhow::anyhow!("{} has no game port", s.name()))?;
    let query = port_of("query");
    let status = s.status();
    let running = s.pid().is_some();
    let up_secs = if running { crate::state::now().saturating_sub(status.since_unix) } else { 0 };
    let listening = s.pid().is_some_and(|p| udp_listening(p, game));
    let own = crate::sandbox::own_network(&spec).then(|| s.id.clone());
    let (public_ip, servers) = tokio::task::spawn_blocking(|| -> anyhow::Result<(String, Vec<serde_json::Value>)> {
        let ip = crate::net::get_text("https://api.ipify.org", 64).or_else(|_| crate::net::get_text("https://ipv4.icanhazip.com", 64))?.trim().to_string();
        if ip.parse::<std::net::Ipv4Addr>().is_err() {
            anyhow::bail!("couldn't find the device's public address");
        }
        let r = crate::net::get_json(&format!("https://api.steampowered.com/ISteamApps/GetServersAtAddress/v1/?addr={ip}&format=json"))?;
        Ok((ip, r["response"]["servers"].as_array().cloned().unwrap_or_default()))
    })
    .await??;
    let ours: Vec<&serde_json::Value> = servers.iter().filter(|x| x["gameport"].as_u64() == Some(game as u64) || query.is_some_and(|q| x["addr"].as_str().is_some_and(|a| a.ends_with(&format!(":{q}"))))).collect();
    let listed = !ours.is_empty();
    // (the router forwards to the server's own address, if it has one)
    let lan = if own.is_some() { vec![spec.network.address.split('/').next().unwrap_or_default().to_string()] } else { lan_addresses() };
    // the server query: on the device itself (is it answering at all?) and through the public address
    let qport = query.unwrap_or(game);
    let ip: std::net::Ipv4Addr = public_ip.parse()?;
    let (answers_lan, answers_public) = tokio::task::spawn_blocking(move || {
        let local = (0..2).any(|_| match &own {
            Some(id) => crate::sandbox::connect(id, qport, true).is_ok_and(|fd| a2s_on(fd.into())),
            None => a2s_answers((std::net::Ipv4Addr::LOCALHOST, qport).into()),
        });
        let public = local && (0..2).any(|_| a2s_answers((ip, qport).into()));
        (local, public)
    })
    .await?;
    let to = lan.first().cloned().unwrap_or_else(|| "the device".into());
    let forward = format!(
        "forward UDP {game}{} on your router to {to}{}",
        query.filter(|q| *q != game).map(|q| format!(" and {q}")).unwrap_or_default(),
        port_of("app").map(|a| format!(" (and TCP {a} for the Rust+ app)")).unwrap_or_default()
    );
    // yes: proven from the outside address; unknown: can't be told from inside; no: not running or not answering
    let (reachable, hint) = if !running {
        ("no", "It isn't running: start it, wait until it's ready, and check again.".to_string())
    } else if !listening || !answers_lan {
        ("no", if up_secs < 600 { "It isn't answering yet: Rust takes a few minutes to start (longer when it makes a new map). Check again when it's ready.".to_string() } else { format!("It isn't answering server queries on port {qport}. Check its query port in the instance's settings.") })
    } else if answers_public {
        ("yes", format!("It answers at {public_ip}:{qport}, the address players use: the ports are forwarded.{}", if listed { " Steam lists it, so players can find it in the server browser." } else if up_secs < 600 { " Steam can take a few minutes to list it in the server browser." } else { "" }))
    } else {
        (
            "unknown",
            format!(
                "It didn't answer at {public_ip}:{qport}. Usually that means the ports aren't forwarded: {forward}. If they are, your router may just not loop connections from inside back in: ask someone outside to join, or try from a phone off Wi-Fi.{} Behind carrier-grade NAT (some mobile and fibre providers) forwarding isn't possible: ask your provider for a public IP.",
                if listed { " Steam lists it, but only because the server announced itself; that works without forwarding." } else { "" }
            ),
        )
    };
    Ok(serde_json::json!({
        "public_ip": public_ip,
        "lan": lan,
        "game_port": game,
        "query_port": query,
        "running": running,
        "up_secs": up_secs,
        "listening": listening,
        "listed": listed,
        "answers_lan": answers_lan,
        "answers_public": answers_public,
        "reachable": reachable,
        "steam": ours,
        "others_at_address": servers.len() - ours.len(),
        "hint": hint,
    }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn server_query_with_challenge() {
        // a stand-in server that asks for a challenge first, like current Source servers
        let sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = sock.local_addr().unwrap();
        std::thread::spawn(move || {
            let mut buf = [0u8; 1400];
            for _ in 0..2 {
                let (n, from) = sock.recv_from(&mut buf).unwrap();
                let reply: Vec<u8> = if n == 25 { vec![0xFF, 0xFF, 0xFF, 0xFF, 0x41, 1, 2, 3, 4] } else if buf[25..n] == [1, 2, 3, 4] { b"\xFF\xFF\xFF\xFFIinfo".to_vec() } else { vec![] };
                sock.send_to(&reply, from).unwrap();
            }
        });
        assert!(super::a2s_answers(addr));
        // nobody there
        let quiet = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let qa = quiet.local_addr().unwrap();
        drop(quiet);
        assert!(!super::a2s_answers(qa));
    }
}
