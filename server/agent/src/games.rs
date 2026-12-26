//! What the agent knows about each kind of game: its ports, how they're handed to the server, its remote console,
//! and which processors it runs on. Adding a game means adding it here (and its install steps in the manager).

use satellite_proto::{InstanceSpec, Port};

/// Rust on ARM64 through the Ferrite package.
pub const RUST_FERRITE: &str = "rust-ferrite";
/// The official Rust dedicated server (x86-64, from Steam).
pub const RUST: &str = "rust";
/// Anything else: a folder and a command; its ports are only checked for clashes and passed as variables.
pub const CUSTOM: &str = "custom";

pub fn is_rust(game: &str) -> bool {
    game == RUST || game == RUST_FERRITE
}

pub fn known(game: &str) -> bool {
    [RUST_FERRITE, RUST, CUSTOM].contains(&game)
}

/// The processor a game needs, if any.
pub fn required_arch(game: &str) -> Option<&'static str> {
    match game {
        RUST_FERRITE => Some("aarch64"),
        RUST => Some("x86_64"),
        _ => None,
    }
}

fn port(name: &str, proto: &str, port: u16) -> Port {
    Port { name: name.into(), proto: proto.into(), port }
}

/// The ports a new instance starts from: Rust's usual ones.
pub fn default_ports(game: &str) -> Vec<Port> {
    if is_rust(game) {
        vec![port("game", "udp", 28015), port("rcon", "tcp", 28016), port("query", "udp", 28017), port("app", "tcp", 28082)]
    } else {
        vec![]
    }
}

pub fn port_of(spec: &InstanceSpec, name: &str) -> Option<u16> {
    spec.ports.iter().find(|p| p.name == name).map(|p| p.port)
}

/// Rust's WebRCON port; the agent keeps it on 127.0.0.1 with its own password.
pub fn rcon_port(spec: &InstanceSpec) -> Option<u16> {
    if is_rust(&spec.game) {
        port_of(spec, "rcon")
    } else {
        None
    }
}

pub fn ready_line(game: &str) -> Option<String> {
    is_rust(game).then(|| "Server startup complete".to_string())
}

/// Arguments added after the instance's command: its ports. Rust takes the first value of a setting that's given
/// twice, so nothing before them may give another one: see `own_args` and `setup::use_instance_ports`.
pub fn extra_args(spec: &InstanceSpec) -> Vec<String> {
    let mut a = vec![];
    if is_rust(&spec.game) {
        for (name, convar) in [("game", "+server.port"), ("query", "+server.queryport"), ("app", "+app.port")] {
            if let Some(p) = port_of(spec, name) {
                a.push(convar.to_string());
                a.push(p.to_string());
            }
        }
    }
    a
}

/// The command's own arguments, without the settings that `extra` gives (and their values).
pub fn own_args(args: &[String], extra: &[String]) -> Vec<String> {
    // "-1" is a value; "-batchmode" and "+server.port" are the next argument
    let is_value = |a: &String| !a.starts_with('+') && !a.strip_prefix('-').is_some_and(|r| r.starts_with(char::is_alphabetic));
    let mut own = vec![];
    let mut rest = args.iter().peekable();
    while let Some(a) = rest.next() {
        if extra.iter().step_by(2).any(|name| name.eq_ignore_ascii_case(a)) {
            let _ = rest.next_if(|v| is_value(v));
        } else {
            own.push(a.clone());
        }
    }
    own
}

/// Every instance's ports are also in its environment: SATELLITE_PORT_GAME=28015 and so on.
pub fn port_env(spec: &InstanceSpec) -> Vec<(String, String)> {
    spec.ports.iter().map(|p| (format!("SATELLITE_PORT_{}", p.name.to_uppercase().replace(|c: char| !c.is_ascii_alphanumeric(), "_")), p.port.to_string())).collect()
}

/// The first set of ports for `game` that `free` accepts: Rust's defaults, then the same pattern 100 higher, and
/// so on (28015/28016/28017/28082, then 28115/28116/28117/28182, …).
pub fn suggest_ports(game: &str, free: impl Fn(&Port) -> bool) -> Option<Vec<Port>> {
    let base = default_ports(game);
    if base.is_empty() {
        return Some(vec![]);
    }
    (0..60u16).map(|k| base.iter().map(|p| Port { port: p.port + k * 100, ..p.clone() }).collect::<Vec<_>>()).find(|set| set.iter().all(&free))
}

/// Checks an instance's own ports: in range, and none used twice (the same number may be used once over UDP and
/// once over TCP, as Rust's game and RCON ports could be).
pub fn check_ports(ports: &[Port]) -> anyhow::Result<()> {
    for (i, p) in ports.iter().enumerate() {
        if p.port < 1024 {
            anyhow::bail!("port {} ({}) is below 1024: those need root", p.port, p.name);
        }
        if p.proto != "udp" && p.proto != "tcp" {
            anyhow::bail!("port {} ({}): the protocol must be udp or tcp", p.port, p.name);
        }
        if let Some(q) = ports[..i].iter().find(|q| q.port == p.port && q.proto == p.proto) {
            anyhow::bail!("port {}/{} is given twice ({} and {})", p.port, p.proto, q.name, p.name);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_ports_become_arguments() {
        let mut s = InstanceSpec { game: RUST_FERRITE.into(), ports: default_ports(RUST_FERRITE), ..Default::default() };
        assert_eq!(extra_args(&s), ["+server.port", "28015", "+server.queryport", "28017", "+app.port", "28082"]);
        assert_eq!(rcon_port(&s), Some(28016));
        s.game = CUSTOM.into();
        assert!(extra_args(&s).is_empty());
        assert_eq!(port_env(&s)[0], ("SATELLITE_PORT_GAME".to_string(), "28015".to_string()));
    }

    #[test]
    fn the_command_cant_give_other_ports() {
        let v = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        let extra = v("+server.port 28115 +server.queryport 28117 +app.port 28182");
        assert_eq!(own_args(&v("-batchmode +server.port 28015 +server.seed 5 +App.Port -1 +server.queryport -nographics"), &extra), v("-batchmode +server.seed 5 -nographics"));
        assert_eq!(own_args(&v("+server.port 28015"), &[]), v("+server.port 28015"));
    }

    #[test]
    fn suggests_the_next_free_set() {
        let taken = [28015u16, 28116];
        let s = suggest_ports(RUST, |p| !taken.contains(&p.port)).unwrap();
        assert_eq!(s.iter().map(|p| p.port).collect::<Vec<_>>(), [28215, 28216, 28217, 28282]);
        assert!(check_ports(&s).is_ok());
        assert!(check_ports(&[port("a", "udp", 30000), port("b", "udp", 30000)]).is_err());
        assert!(check_ports(&[port("a", "udp", 30000), port("b", "tcp", 30000)]).is_ok());
        assert!(check_ports(&[port("a", "udp", 80)]).is_err());
    }
}
