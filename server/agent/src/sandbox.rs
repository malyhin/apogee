//! Sandboxed instances, as the agent sees them. A sandboxed server sees its own folder (as /server), the system's
//! programs to read, and the internet; not the rest of the device, nor the other machines on the network.
//!
//! Root builds the sandbox, and the agent often isn't root. So it asks a small root service for each start
//! (satellite-sandbox.socket, see helper.rs): over its socket it hands over the server's terminal and what to run,
//! hears the server's process number and, later, how it ended. While that connection is open the server runs; signals
//! go over it too. If the agent goes away, the service stops the server.
//!
//! Nothing changes on disk between process and sandbox: the server's files keep their owner (Linux translates it
//! inside the sandbox), so switching is only a setting.

use satellite_proto::{InstanceSpec, Isolation, Limits, Network};
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

pub const SOCKET: &str = "/run/satellite/sandbox.sock";
/// Where a sandboxed server finds its folder.
pub const INSIDE: &str = "/server";
const MAX_MESSAGE: usize = 1 << 20;

/// What the agent asks the root service.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Ask {
    /// Start a server; its terminal comes along.
    Start(Start),
    /// A connection to a port on a running sandbox's own loopback (its RCON): it comes back with the answer.
    Connect { id: String, port: u16, udp: bool },
    /// What this device can do.
    Support,
    /// To a server started on this connection.
    Signal { signal: i32 },
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Start {
    pub id: String,
    pub dir: String,
    pub run_as: String,
    pub command: Vec<String>,
    pub env: Vec<(String, String)>,
    pub limits: Limits,
    pub network: Network,
}

/// What the service answers.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Tell {
    pub error: Option<String>,
    pub pid: Option<u32>,
    pub ended: Option<Ended>,
    pub data: serde_json::Value,
}

/// How a server ended.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Ended {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub note: Option<String>,
}

/* ---------------- messages: a line of JSON each, file descriptors with the first byte ---------------- */

pub fn send<T: Serialize>(s: &UnixStream, m: &T, fd: Option<&OwnedFd>) -> anyhow::Result<()> {
    use nix::sys::socket::{sendmsg, ControlMessage, MsgFlags};
    let mut b = serde_json::to_vec(m)?;
    b.push(b'\n');
    let fds: Vec<i32> = fd.iter().map(|f| f.as_raw_fd()).collect();
    let rights = [ControlMessage::ScmRights(&fds)];
    let mut at = 0;
    while at < b.len() {
        let with = if at == 0 && !fds.is_empty() { &rights[..] } else { &[] };
        at += sendmsg::<()>(s.as_raw_fd(), &[std::io::IoSlice::new(&b[at..])], with, MsgFlags::MSG_NOSIGNAL, None)?;
    }
    Ok(())
}

/// The next message, or None when the other side is gone.
pub fn receive<T: for<'de> Deserialize<'de>>(s: &UnixStream) -> anyhow::Result<Option<(T, Vec<OwnedFd>)>> {
    use nix::sys::socket::{recvmsg, ControlMessageOwned, MsgFlags};
    let (mut line, mut fds) = (vec![], vec![]);
    loop {
        // byte by byte, so nothing of the next message is taken (they're few and short)
        let mut b = [0u8; 1];
        let mut space = nix::cmsg_space!([i32; 4]);
        let mut iov = [std::io::IoSliceMut::new(&mut b)];
        let n = match recvmsg::<()>(s.as_raw_fd(), &mut iov, Some(&mut space), MsgFlags::MSG_CMSG_CLOEXEC) {
            Err(nix::errno::Errno::EINTR) => continue,
            Err(nix::errno::Errno::ECONNRESET) => return Ok(None),
            r => {
                let r = r?;
                for c in r.cmsgs()? {
                    if let ControlMessageOwned::ScmRights(v) = c {
                        fds.extend(v.into_iter().map(|f| unsafe { OwnedFd::from_raw_fd(f) }));
                    }
                }
                r.bytes
            }
        };
        match (n, b[0]) {
            (0, _) if line.is_empty() => return Ok(None),
            (0, _) => anyhow::bail!("the connection ended in the middle of a message"),
            (_, b'\n') => return Ok(Some((serde_json::from_slice(&line)?, fds))),
            (_, c) => line.push(c),
        }
        if line.len() > MAX_MESSAGE {
            anyhow::bail!("the message is too long");
        }
    }
}

/// Asks the service one thing. Blocks (briefly): not for the main thread.
fn call(ask: &Ask, fd: Option<&OwnedFd>) -> anyhow::Result<(UnixStream, Tell, Vec<OwnedFd>)> {
    ready_here()?;
    let s = UnixStream::connect(SOCKET).map_err(|e| anyhow::anyhow!("the service that starts sandboxed servers isn't answering ({e}): on the device, see  systemctl status satellite-sandbox.socket"))?;
    // (a start waits until an earlier run of the server has saved and ended)
    s.set_read_timeout(Some(Duration::from_secs(if matches!(ask, Ask::Start(_)) { 150 } else { 45 })))?;
    send(&s, ask, fd)?;
    let (t, fds) = receive::<Tell>(&s)?.ok_or_else(|| anyhow::anyhow!("the service that starts sandboxed servers gave no answer: on the device, see  journalctl -u 'satellite-sandbox@*'"))?;
    if let Some(e) = t.error {
        anyhow::bail!("{e}");
    }
    s.set_read_timeout(None)?;
    Ok((s, t, fds))
}

/// Whether this device has the service.
pub fn ready_here() -> anyhow::Result<()> {
    if !Path::new(crate::update::UNIT_SANDBOX_SOCKET).exists() {
        anyhow::bail!("this device can't run sandboxed servers yet: run install.sh on it once more (it adds the service that starts them)");
    }
    Ok(())
}

/// What's possible here, for the manager: { ready, why, own_address: { ready, why, device, address, prefix, gateway,
/// allowed } }.
pub fn support() -> serde_json::Value {
    match call(&Ask::Support, None) {
        Ok((_, t, _)) => t.data,
        Err(e) => serde_json::json!({ "ready": false, "why": e.to_string(), "own_address": { "ready": false, "why": e.to_string() } }),
    }
}

/* ---------------- a running one ---------------- */

/// A sandboxed server that runs. When this and its `control` are gone, the service stops it.
pub struct Running {
    pub pid: u32,
    conn: UnixStream,
}

/// Starts a server on the terminal `tty`. Blocks until it runs: not for the main thread.
pub fn start(s: Start, tty: OwnedFd) -> anyhow::Result<Running> {
    let (conn, t, _) = call(&Ask::Start(s), Some(&tty))?;
    Ok(Running { pid: t.pid.unwrap_or(0), conn })
}

impl Running {
    /// Signals go over this half.
    pub fn control(&self) -> anyhow::Result<UnixStream> {
        Ok(self.conn.try_clone()?)
    }

    /// Waits (in a thread of its own: it can take months) until the server ended.
    pub fn ended(self) -> tokio::sync::oneshot::Receiver<Ended> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let wait = move || {
            let r = loop {
                match receive::<Tell>(&self.conn) {
                    Ok(Some((Tell { ended: Some(e), .. }, _))) => break e,
                    Ok(Some(_)) => continue,
                    Ok(None) | Err(_) => break Ended { note: Some("the service that ran it stopped".into()), ..Default::default() },
                }
            };
            let _ = tx.send(r);
        };
        let _ = std::thread::Builder::new().name("sandbox".into()).stack_size(128 * 1024).spawn(wait);
        rx
    }
}

pub fn signal(control: &UnixStream, sig: nix::sys::signal::Signal) {
    let _ = send(control, &Ask::Signal { signal: sig as i32 }, None);
}

/// Connects to a port on the server's own loopback, when it has a network of its own.
pub fn connect(id: &str, port: u16, udp: bool) -> std::io::Result<OwnedFd> {
    match call(&Ask::Connect { id: id.into(), port, udp }, None) {
        Ok((_, _, mut fds)) if !fds.is_empty() => Ok(fds.remove(0)),
        Ok(_) => Err(std::io::Error::other("no connection came back")),
        // the game isn't listening (yet): told apart, as callers don't try again then
        Err(e) if e.to_string().contains("refused") => Err(std::io::Error::new(std::io::ErrorKind::ConnectionRefused, e.to_string())),
        Err(e) => Err(std::io::Error::other(e.to_string())),
    }
}

/// How much memory everything in the sandbox uses now.
pub fn memory_now(id: &str) -> Option<u64> {
    std::fs::read_to_string(format!("/sys/fs/cgroup/satellite.slice/{}.service/memory.current", unit(id))).ok()?.trim().parse().ok()
}

/// The systemd unit a sandboxed server runs as.
pub fn unit(id: &str) -> String {
    format!("satellite-server-{id}")
}

/* ---------------- settings ---------------- */

/// Whether it has an address of its own (and with it, a network of its own).
pub fn own_network(spec: &InstanceSpec) -> bool {
    spec.isolation == Isolation::Sandbox && !spec.network.address.is_empty()
}

/// An address as it's written: "192.168.88.21" or "192.168.20.21/24".
pub fn parse_address(a: &str) -> anyhow::Result<(Ipv4Addr, Option<u8>)> {
    let (ip, prefix) = a.trim().split_once('/').map_or((a.trim(), None), |(i, p)| (i, Some(p)));
    let ip: Ipv4Addr = ip.parse().map_err(|_| anyhow::anyhow!("{a:?} isn't an IPv4 address (like 192.168.88.21)"))?;
    let prefix = prefix.map(|p| p.parse::<u8>().ok().filter(|p| (8..=30).contains(p)).ok_or_else(|| anyhow::anyhow!("{a:?}: the part after / is a number from 8 to 30"))).transpose()?;
    if ip.is_loopback() || ip.is_multicast() || ip.is_unspecified() || ip.is_broadcast() || ip.is_link_local() {
        anyhow::bail!("{ip} can't be a server's address");
    }
    Ok((ip, prefix))
}

/// Checks the settings as far as that's possible without root.
pub fn check(spec: &InstanceSpec) -> anyhow::Result<()> {
    if spec.isolation == Isolation::Process {
        return Ok(());
    }
    ready_here()?;
    let dir = Path::new(&spec.dir).canonicalize().unwrap_or_else(|_| spec.dir.clone().into());
    if let Some(u) = nix::unistd::User::from_name(&spec.run_as)? {
        holds_nothing_else(&dir, &u.dir)?;
    }
    check_network(&spec.network)
}

pub fn check_network(n: &Network) -> anyhow::Result<()> {
    if n.vlan > 4094 {
        anyhow::bail!("a VLAN is a number from 1 to 4094 (0: none)");
    }
    if n.address.is_empty() {
        if n.vlan != 0 {
            anyhow::bail!("on a VLAN, the server needs an address of its own there");
        }
        return Ok(());
    }
    parse_address(&n.address)?;
    if !n.gateway.is_empty() {
        parse_address(&n.gateway).and_then(|(_, p)| if p.is_some() { Err(anyhow::anyhow!("the gateway is a plain address")) } else { Ok(()) })?;
    }
    Ok(())
}

/// Everything in its folder is within the server's reach: it can't be a home, with its keys and settings.
pub fn holds_nothing_else(dir: &Path, home: &Path) -> anyhow::Result<()> {
    let home = home.canonicalize().unwrap_or_else(|_| home.into());
    if dir.components().count() < 3 || (home.starts_with(dir) && home != Path::new("/")) {
        anyhow::bail!("{} has more in it than the server: in a sandbox it needs a folder of its own", dir.display());
    }
    Ok(())
}

/// Looks for what would let a sandboxed server reach out of its folder through the agent's own work in it, or not
/// work inside: links that lead out, files that also have a name elsewhere, and pipes and the like. (Inside the
/// sandbox no links or pipes can be made, so these came from before, or from an archive.)
pub fn check_tree(dir: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let real = dir.canonicalize()?;
    let mut bad: Vec<String> = vec![];
    let mut names: std::collections::HashMap<(u64, u64), (u64, String)> = Default::default();
    let mut todo = vec![real.clone()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).map_err(|e| anyhow::anyhow!("{}: {e}", d.display()))? {
            let p = e?.path();
            let md = std::fs::symlink_metadata(&p)?;
            let shown = || p.strip_prefix(&real).unwrap_or(&p).display().to_string();
            let t = md.file_type();
            if t.is_symlink() {
                let to = std::fs::read_link(&p)?;
                // (one that leads nowhere counts by where it points)
                let end = p.canonicalize().unwrap_or_else(|_| crate::files::lexical_clean(&d.join(&to)));
                if to.is_absolute() || !end.starts_with(&real) {
                    bad.push(format!("{} (a link to {})", shown(), to.display()));
                }
            } else if t.is_dir() {
                todo.push(p);
            } else if t.is_file() {
                if md.nlink() > 1 {
                    let n = names.entry((md.dev(), md.ino())).or_insert((md.nlink(), shown()));
                    n.0 -= 1;
                }
            } else {
                bad.push(format!("{} (a pipe or socket)", shown()));
            }
        }
    }
    bad.extend(names.into_values().filter(|(left, _)| *left > 0).map(|(_, n)| format!("{n} (a file that's also somewhere else on the device)")));
    if bad.is_empty() {
        return Ok(());
    }
    bad.sort();
    let more = bad.len().saturating_sub(4);
    bad.truncate(4);
    anyhow::bail!("its folder has things that lead out of it, which a sandbox can't have: {}{}. Put the files themselves there, or remove these", bad.join(", "), if more > 0 { format!(" and {more} more") } else { String::new() })
}

/// The command as the sandbox sees it: the folder's path outside becomes the one inside.
pub fn command_inside(command: &[String], dir: &str) -> Vec<String> {
    let dir = dir.trim_end_matches('/');
    command
        .iter()
        .map(|a| match a.strip_prefix(dir) {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{INSIDE}{rest}"),
            _ => a.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().canonicalize().unwrap().join(format!("sat-sb-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("srv/sub")).unwrap();
        d
    }

    #[test]
    fn messages_and_descriptors_cross() {
        let (a, b) = UnixStream::pair().unwrap();
        let file: OwnedFd = std::fs::File::open("/dev/null").unwrap().into();
        send(&a, &Ask::Start(Start { id: "x".into(), command: vec!["a\nb".into()], ..Default::default() }), Some(&file)).unwrap();
        send(&a, &Ask::Signal { signal: 15 }, None).unwrap();
        let (m, fds) = receive::<Ask>(&b).unwrap().unwrap();
        assert!(matches!(m, Ask::Start(s) if s.id == "x" && s.command == ["a\nb"]) && fds.len() == 1);
        let (m, fds) = receive::<Ask>(&b).unwrap().unwrap();
        assert!(matches!(m, Ask::Signal { signal: 15 }) && fds.is_empty());
        drop(a);
        assert!(receive::<Ask>(&b).unwrap().is_none());
    }

    #[test]
    fn nothing_leads_out_of_the_folder() {
        use std::os::unix::fs::symlink;
        let d = folder("tree");
        let s = d.join("srv");
        std::fs::write(d.join("key"), "k").unwrap();
        std::fs::write(s.join("a"), "a").unwrap();
        symlink("../a", s.join("sub/inside")).unwrap();
        std::fs::hard_link(s.join("a"), s.join("sub/a2")).unwrap();
        check_tree(&s).unwrap();
        let try_one = |make: &dyn Fn(&Path), what: &str| {
            let p = s.join("sub/bad");
            make(&p);
            let e = check_tree(&s).unwrap_err().to_string();
            assert!(e.contains("sub/bad") && e.contains(what), "{e}");
            std::fs::remove_file(&p).unwrap();
        };
        try_one(&|p| symlink(d.join("key"), p).unwrap(), "link to");
        try_one(&|p| symlink("../../key", p).unwrap(), "link to");
        try_one(&|p| symlink("../../not-there", p).unwrap(), "link to");
        try_one(&|p| std::fs::hard_link(d.join("key"), p).unwrap(), "somewhere else");
        try_one(&|p| nix::unistd::mkfifo(p, nix::sys::stat::Mode::S_IRWXU).unwrap(), "pipe");
        check_tree(&s).unwrap();
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn networks_are_checked() {
        let n = |a: &str, g: &str, vlan| check_network(&Network { address: a.into(), gateway: g.into(), vlan });
        assert!(n("", "", 0).is_ok() && n("192.168.88.21", "", 0).is_ok() && n("192.168.20.21/24", "192.168.20.1", 20).is_ok());
        for (a, g, v) in [("", "", 20), ("192.168.88", "", 0), ("127.0.0.1", "", 0), ("10.0.0.5/33", "", 0), ("10.0.0.5", "10.0.0.1/24", 0), ("10.0.0.5", "x", 0), ("10.0.0.5", "", 5000), ("fe80::1", "", 0)] {
            assert!(n(a, g, v).is_err(), "{a} {g} {v}");
        }
    }

    #[test]
    fn folders_and_commands() {
        let home = Path::new("/home/me");
        for bad in ["/", "/home", "/home/me"] {
            assert!(holds_nothing_else(Path::new(bad), home).is_err(), "{bad}");
        }
        assert!(holds_nothing_else(Path::new("/home/me/rust"), home).is_ok() && holds_nothing_else(Path::new("/srv/rust"), home).is_ok());
        let c: Vec<String> = ["/srv/rust/run.sh", "/srv/rust", "/srv/rust2/x", "-x"].map(String::from).to_vec();
        assert_eq!(command_inside(&c, "/srv/rust/"), ["/server/run.sh", "/server", "/srv/rust2/x", "-x"]);
    }
}
