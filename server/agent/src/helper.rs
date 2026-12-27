//! The root service that starts sandboxed servers (satellite-sandbox@.service: one process per connection on
//! satellite-sandbox.socket). What it's asked can't be trusted: in server-only mode the agent runs as the servers'
//! user, and a hacked server that isn't sandboxed is that user too. So everything that decides what the sandbox can
//! reach is made here:
//!
//! - only the agent's user may ask, only for a folder that belongs to it, and never with root as the server's user;
//! - nothing from the request ends up in a systemd setting or a shell: the command and its variables go through a file
//!   that `sandbox-init` reads inside the sandbox;
//! - each running sandbox has a user number of its own (from UID_BASE), which nothing on the device belongs to. The
//!   server's folder is shown to it with its owner translated (an ID-mapped mount), so on disk nothing changes;
//! - with the device's address, a firewall rule for those user numbers keeps them to the internet. With an address of
//!   its own the server gets a network of its own, on the device's network card or on a VLAN, with the same rules;
//! - an address of its own is given when root asked, or for the addresses root allowed (`allow-addresses`).

use crate::own::Ids;
use crate::sandbox::{parse_address, receive, send, unit, Ask, Ended, Start, Tell, INSIDE};
use satellite_proto::Network;
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const RUN: &str = "/run/satellite/sandbox";
/// In a range systemd documents as unused; far from people's and containers' numbers.
const UID_BASE: u32 = 1_900_000_000;
const SLOTS: u32 = 1000;
pub const TABLE: &str = "satellite_sandbox";
/// How long a server has to save and stop when the agent went away.
const STOP_SECS: u64 = 90;

/// Runs a tool and gives what it prints; what it complains about becomes the error.
fn tool(cmd: &str, args: &[&str], input: Option<&str>) -> anyhow::Result<String> {
    use std::io::Write;
    let mut c = Command::new(cmd).args(args).stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| anyhow::anyhow!("{cmd}: {e}"))?;
    if let (Some(t), Some(mut i)) = (input, c.stdin.take()) {
        i.write_all(t.as_bytes())?;
    }
    let o = c.wait_with_output()?;
    if !o.status.success() {
        anyhow::bail!("{cmd} {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

/// `satellite-agent sandbox-helper`: answers the one connection systemd handed over as standard input.
pub fn serve(state_dir: &Path) -> anyhow::Result<()> {
    let fd = unsafe { libc::fcntl(0, libc::F_DUPFD_CLOEXEC, 3) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let conn = UnixStream::from(unsafe { OwnedFd::from_raw_fd(fd) });
    let r = answer(&conn, state_dir);
    if let Err(e) = &r {
        eprintln!("{e}");
        let _ = send(&conn, &Tell { error: Some(e.to_string()), ..Default::default() }, None);
    }
    Ok(())
}

fn answer(conn: &UnixStream, state_dir: &Path) -> anyhow::Result<()> {
    if !crate::pty::is_root() {
        anyhow::bail!("this runs as root, started by satellite-sandbox.socket");
    }
    // the socket is only the agent's user's anyway
    let peer = nix::sys::socket::getsockopt(conn, nix::sys::socket::sockopt::PeerCredentials)?.uid();
    let agent = crate::own::owner_of(&state_dir.canonicalize()?).map_or(0, |x| x.0);
    if peer != 0 && peer != agent {
        anyhow::bail!("only the agent can ask for this");
    }
    conn.set_read_timeout(Some(Duration::from_secs(10)))?;
    let Some((ask, fds)) = receive::<Ask>(conn)? else { return Ok(()) };
    conn.set_read_timeout(None)?;
    match ask {
        Ask::Support => send(conn, &Tell { data: support(peer, state_dir), ..Default::default() }, None),
        Ask::Connect { id, port, udp } => {
            let fd = connect_inside(&id, port, udp)?;
            send(conn, &Tell::default(), Some(&fd))
        }
        Ask::Start(s) => {
            let tty = fds.into_iter().next().ok_or_else(|| anyhow::anyhow!("no terminal came with it"))?;
            run(conn, peer, &s, tty, state_dir)
        }
        Ask::Signal { .. } => anyhow::bail!("nothing was started on this connection"),
    }
}

/* ---------------- one sandbox ---------------- */

/// What a sandbox leaves outside it, taken away when this is dropped.
struct Room {
    id: String,
    dir: PathBuf,
    slot: u32,
    network: bool,
}

const FILES: [&str; 7] = ["passwd", "group", "hosts", "resolv.conf", "nsswitch.conf", "start.json", "slot"];

impl Room {
    fn uid(&self) -> u32 {
        UID_BASE + self.slot
    }

    /// Ends what's left of the server, and removes its mount, network and files. (Never recursively: the server's
    /// own folder is mounted in here.)
    fn clear(&self) {
        let u = format!("{}.service", unit(&self.id));
        let _ = tool("systemctl", &["stop", &u], None);
        let _ = tool("systemctl", &["reset-failed", &u], None);
        let at = self.dir.join("files");
        if let Ok(p) = std::ffi::CString::new(at.as_os_str().as_encoded_bytes()) {
            while unsafe { libc::umount2(p.as_ptr(), libc::MNT_DETACH | libc::UMOUNT_NOFOLLOW) } == 0 {}
        }
        if self.network {
            let _ = tool("ip", &["netns", "del", &netns(self.slot)], None);
        }
        for f in FILES {
            let _ = std::fs::remove_file(self.dir.join(f));
        }
        let _ = std::fs::remove_dir(at);
        let _ = std::fs::remove_dir(&self.dir);
    }

    fn write(&self, name: &str, text: &str, mode: u32) -> anyhow::Result<()> {
        let d = crate::own::open_dir(&self.dir)?;
        Ok(crate::own::put(&d, name, text.as_bytes(), mode, None)?)
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        self.clear();
    }
}

fn netns(slot: u32) -> String {
    format!("satellite-{slot}")
}

/// (Root's only: whoever can open a file can lock it.)
fn lock_file(p: &str) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(p)
}

/// One run at a time for each server, for as long as this is held. An earlier one can still be there: the agent was
/// restarted, or the start was given up. It's told to stop, and waited for, as it clears up after itself.
fn only_run(id: &str) -> anyhow::Result<std::fs::File> {
    std::fs::create_dir_all("/run/satellite/locks")?;
    let f = lock_file(&format!("/run/satellite/locks/{id}"))?;
    let began = Instant::now();
    while unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } < 0 {
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() != Some(libc::EWOULDBLOCK) {
            return Err(e.into());
        }
        if began.elapsed() > Duration::from_secs(STOP_SECS + 20) {
            anyhow::bail!("its earlier run hasn't ended yet: try again in a moment");
        }
        // (each time: that run may only now have got to starting its server)
        let _ = tool("systemctl", &["stop", "--no-block", &format!("{}.service", unit(id))], None);
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(f)
}

/// One at a time: numbers, network cards and the firewall are shared.
fn lock() -> anyhow::Result<std::fs::File> {
    std::fs::create_dir_all(RUN)?;
    let f = lock_file("/run/satellite/lock")?;
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(f)
}

/// Makes the place for this sandbox (clearing what an earlier one left) and gives it a number.
fn room(id: &str, network: bool) -> anyhow::Result<Room> {
    let dir = Path::new(RUN).join(id);
    if dir.exists() {
        let slot = std::fs::read_to_string(dir.join("slot")).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0);
        Room { id: id.into(), dir: dir.clone(), slot, network: slot > 0 }.clear();
        if dir.exists() {
            anyhow::bail!("what an earlier start left in {} can't be removed", dir.display());
        }
    }
    let taken: Vec<u32> = std::fs::read_dir(RUN)?.flatten().filter_map(|e| std::fs::read_to_string(e.path().join("slot")).ok()?.trim().parse().ok()).collect();
    let slot = (1..SLOTS).find(|n| !taken.contains(n)).ok_or_else(|| anyhow::anyhow!("too many sandboxes are running"))?;
    std::fs::create_dir(&dir)?;
    let r = Room { id: id.into(), dir, slot, network };
    std::fs::set_permissions(&r.dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    std::fs::create_dir(r.dir.join("files"))?;
    r.write("slot", &slot.to_string(), 0o600)?;
    Ok(r)
}

/// What `sandbox-init` reads.
#[derive(Serialize, Deserialize)]
struct Inside {
    uid: u32,
    command: Vec<String>,
    env: Vec<(String, String)>,
}

fn run(conn: &UnixStream, peer: u32, s: &Start, tty: OwnedFd, state_dir: &Path) -> anyhow::Result<()> {
    crate::instances::check_identity(&s.id)?;
    crate::sandbox::check_network(&s.network)?;
    if s.command.is_empty() {
        anyhow::bail!("there's no command to start");
    }
    // whose files these are: root (full-system mode) says so, anyone else only gets their own
    let who = if peer == 0 { nix::unistd::User::from_name(&s.run_as)? } else { nix::unistd::User::from_uid(nix::unistd::Uid::from_raw(peer))? };
    let who = who.ok_or_else(|| anyhow::anyhow!("no such user: {}", s.run_as))?;
    let ids: Ids = (who.uid.as_raw(), who.gid.as_raw());
    if ids.0 == 0 {
        anyhow::bail!("a server must not run as root");
    }
    let dir = Path::new(&s.dir);
    let folder = crate::own::as_user(ids, || -> anyhow::Result<OwnedFd> {
        let fd = crate::own::open_dir(dir)?;
        crate::sandbox::holds_nothing_else(dir, &who.dir)?;
        crate::sandbox::check_tree(dir)?;
        Ok(fd)
    })?;
    if std::fs::File::from(folder.try_clone()?).metadata()?.uid() != ids.0 {
        anyhow::bail!("{} doesn't belong to {}", dir.display(), who.name);
    }
    if state_dir.canonicalize()?.starts_with(dir) {
        anyhow::bail!("{} has the agent's own files in it", dir.display());
    }
    // a terminal, and the asker's: it's about to be given away
    let t = std::fs::File::from(tty.try_clone()?).metadata()?;
    let major = libc::major(t.rdev());
    if t.mode() & libc::S_IFMT != libc::S_IFCHR || !(136..=143).contains(&major) || t.uid() != peer {
        anyhow::bail!("that isn't a terminal of the agent's");
    }

    let only = only_run(&s.id)?;
    let own = !s.network.address.is_empty();
    let (r, dns) = {
        let _one = lock()?;
        let r = room(&s.id, own)?;
        let dns = if own { own_network(&r, &s.network, peer, state_dir)? } else { firewall()? };
        (r, dns)
    };
    show_folder(&folder, ids, r.uid(), &r.dir.join("files"))?;
    let host = crate::config::hostname();
    let uid = r.uid();
    r.write("passwd", &format!("root:x:0:0::/:/usr/sbin/nologin\nserver:x:{uid}:{uid}::{INSIDE}:/bin/bash\nnobody:x:65534:65534::/:/usr/sbin/nologin\n"), 0o644)?;
    r.write("group", &format!("root:x:0:\nserver:x:{uid}:\nnogroup:x:65534:\n"), 0o644)?;
    r.write("hosts", &format!("127.0.0.1 localhost\n127.0.1.1 {host}\n"), 0o644)?;
    r.write("nsswitch.conf", "passwd: files\ngroup: files\nhosts: files dns\n", 0o644)?;
    r.write("resolv.conf", &dns.iter().map(|d| format!("nameserver {d}\n")).collect::<String>(), 0o644)?;
    r.write("start.json", &serde_json::to_string(&Inside { uid, command: s.command.clone(), env: s.env.clone() })?, 0o600)?;
    // programs that open their terminal again by name need it to be theirs
    nix::unistd::fchown(tty.as_raw_fd(), Some(uid.into()), Some(uid.into()))?;

    let exe = std::env::current_exe()?;
    let mut cmd = Command::new("systemd-run");
    cmd.args(["--quiet", "--pipe", "--wait", "--service-type=exec", "--slice=satellite.slice"]).arg(format!("--unit={}", unit(&s.id)));
    for p in properties(&r, &s.limits, &exe) {
        cmd.arg("-p").arg(p);
    }
    // (systemd-run wants the program at the same path outside)
    cmd.arg(&exe).arg("sandbox-init").stdin(tty.try_clone()?).stdout(tty.try_clone()?).stderr(tty);
    let mut child = cmd.spawn().map_err(|e| anyhow::anyhow!("systemd-run: {e}"))?;
    drop(cmd); // (it holds the terminal open)

    // its process, once it runs
    let name = format!("{}.service", unit(&s.id));
    let began = Instant::now();
    let pid = loop {
        let pid: u32 = tool("systemctl", &["show", "-p", "MainPID", "--value", &name], None).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0);
        if pid > 0 || child.try_wait()?.is_some() {
            break pid;
        }
        if began.elapsed() > Duration::from_secs(20) {
            let _ = child.kill();
            anyhow::bail!("systemd didn't start the sandbox within 20 s");
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    send(conn, &Tell { pid: Some(pid), ..Default::default() }, None)?;
    println!("{} runs in a sandbox (pid {pid}, user {uid})", s.id);

    let ended = watch(conn, &mut child, &name, own)?;
    println!("{} ended: {ended:?}", s.id);
    // everything's cleared before the agent hears of it: it may start it again at once
    drop(r);
    drop(only);
    let _ = send(conn, &Tell { ended: Some(ended), ..Default::default() }, None);
    Ok(())
}

/// Until the server ends: passes signals on, and keeps the firewall in place.
fn watch(conn: &UnixStream, child: &mut std::process::Child, name: &str, own: bool) -> anyhow::Result<Ended> {
    let mut note = None;
    let mut open = true;
    let mut looked = Instant::now();
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        let mut p = libc::pollfd { fd: if open { conn.as_raw_fd() } else { -1 }, events: libc::POLLIN, revents: 0 };
        unsafe { libc::poll(&mut p, 1, 250) };
        if p.revents != 0 {
            match receive::<Ask>(conn) {
                Ok(Some((Ask::Signal { signal }, _))) if [libc::SIGTERM, libc::SIGKILL, libc::SIGINT].contains(&signal) => {
                    let _ = tool("systemctl", &["kill", &format!("--signal={signal}"), name], None);
                }
                Ok(Some(_)) => {}
                // the agent went away: nobody could stop this server any more
                Ok(None) | Err(_) => {
                    open = false;
                    println!("the agent went away: stopping the server");
                    let _ = tool("systemctl", &["stop", "--no-block", name], None);
                }
            }
        }
        // something else on the device can flush the firewall; without it this isn't a sandbox
        if !own && looked.elapsed() > Duration::from_secs(5) {
            looked = Instant::now();
            if tool("nft", &["list", "table", "inet", TABLE], None).is_err() {
                eprintln!("the sandbox's firewall rules were gone: putting them back");
                if let Err(e) = lock().and_then(|_one| firewall()) {
                    note = Some(format!("stopped, because its firewall rules are gone and can't be put back: {e}"));
                    let _ = tool("systemctl", &["stop", "--no-block", name], None);
                }
            }
        }
    };
    if status.success() {
        return Ok(Ended { code: Some(0), note, ..Default::default() });
    }
    // 1: exited, 2: killed by a signal, 3: that, with a dump
    let shown = tool("systemctl", &["show", "-p", "ExecMainCode", "-p", "ExecMainStatus", name], None).unwrap_or_default();
    let get = |k: &str| shown.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')?.parse::<i32>().ok()).unwrap_or(0);
    let st = get("ExecMainStatus");
    Ok(match get("ExecMainCode") {
        2 | 3 => Ended { signal: Some(st), note, ..Default::default() },
        // systemd's own codes, for what goes wrong before the program runs
        1 if (200..=243).contains(&st) => {
            let why = tool("journalctl", &["-u", name, "-n", "1", "-o", "cat", "--no-pager"], None).unwrap_or_default();
            Ended { code: Some(st), note: note.or(Some(format!("the sandbox couldn't be set up: {}", why.trim()))), ..Default::default() }
        }
        1 => Ended { code: Some(st), note, ..Default::default() },
        _ => Ended { code: status.code(), note, ..Default::default() },
    })
}

/// The sandbox, as systemd's settings. Only what's made here goes in: ids and numbers that were checked.
fn properties(r: &Room, limits: &satellite_proto::Limits, exe: &Path) -> Vec<String> {
    let d = r.dir.display();
    let mut v: Vec<String> = [
        // an empty file system, with the system's programs to read
        "TemporaryFileSystem=/:ro",
        "BindReadOnlyPaths=/usr -/bin -/sbin -/lib -/lib32 -/lib64",
        "BindReadOnlyPaths=-/etc/ld.so.cache -/etc/ld.so.conf -/etc/ld.so.conf.d -/etc/alternatives -/etc/localtime -/etc/timezone",
        "BindReadOnlyPaths=-/etc/ssl -/etc/ca-certificates -/etc/pki -/etc/crypto-policies -/etc/mono -/etc/dotnet -/etc/fonts -/etc/terminfo",
        "PrivateTmp=yes",
        "PrivateDevices=yes",
        "PrivateIPC=yes",
        "ProtectProc=invisible",
        "ProtectKernelTunables=yes",
        "ProtectKernelModules=yes",
        "ProtectKernelLogs=yes",
        "ProtectControlGroups=yes",
        "ProtectClock=yes",
        "ProtectHostname=yes",
        // sandbox-init puts root away before the server runs, and nothing gives it back
        "NoNewPrivileges=yes",
        "CapabilityBoundingSet=CAP_SETUID CAP_SETGID",
        "RestrictNamespaces=yes",
        "RestrictSUIDSGID=yes",
        "RestrictRealtime=yes",
        "LockPersonality=yes",
        "RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX AF_NETLINK",
        "SystemCallArchitectures=native",
        // mincore isn't in that group: Harmony (Carbon, Oxide) looks with it where memory is free, and can't patch a
        // thing without. It only tells a program about its own memory
        "SystemCallFilter=@system-service mincore",
        // no links or pipes: the agent works in this folder too, and could be led out of it by one (io_uring makes
        // links as well, past this filter)
        "SystemCallFilter=~symlink symlinkat mknod mknodat io_uring_setup io_uring_enter io_uring_register",
        "SystemCallErrorNumber=EPERM",
        "TasksMax=4096",
        "LimitNOFILE=65536",
        "LimitCORE=0",
        "UMask=0022",
    ]
    .map(String::from)
    .to_vec();
    v.push(format!("TimeoutStopSec={STOP_SECS}"));
    v.push(format!("BindPaths={d}/files:{INSIDE}"));
    for f in ["passwd", "group", "hosts", "resolv.conf", "nsswitch.conf"] {
        v.push(format!("BindReadOnlyPaths={d}/{f}:/etc/{f}"));
    }
    v.push(format!("BindReadOnlyPaths={d}/start.json:/run/satellite/start.json"));
    v.push(format!("BindReadOnlyPaths={}", exe.display()));
    // Java keeps part of itself in /etc
    let java = std::fs::read_dir("/etc").into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned());
    v.extend(java.filter(|n| n.starts_with("java") && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))).map(|n| format!("BindReadOnlyPaths=/etc/{n}")));
    if r.network {
        v.push(format!("NetworkNamespacePath=/run/netns/{}", netns(r.slot)));
    }
    if limits.memory_mb > 0 {
        v.push(format!("MemoryMax={}M", limits.memory_mb));
    }
    if limits.cpu_percent > 0 {
        v.push(format!("CPUQuota={}%", limits.cpu_percent));
    }
    v
}

/// `satellite-agent sandbox-init`, the first program in the sandbox: takes the terminal, puts root away for good and
/// becomes the server.
pub fn init() -> anyhow::Result<()> {
    use nix::unistd::{setgid, setgroups, setuid, Gid, Uid};
    use std::os::unix::process::CommandExt;
    let s: Inside = serde_json::from_slice(&std::fs::read("/run/satellite/start.json")?)?;
    // (Ctrl+C in the console reaches the server; a server without a terminal runs as well)
    unsafe { libc::ioctl(0, libc::TIOCSCTTY as _, 0) };
    setgroups(&[])?;
    setgid(Gid::from_raw(s.uid))?;
    setuid(Uid::from_raw(s.uid))?;
    if s.uid < UID_BASE || nix::unistd::getuid().as_raw() != s.uid || setuid(Uid::from_raw(0)).is_ok() {
        anyhow::bail!("couldn't put root's rights away");
    }
    std::env::set_current_dir(INSIDE)?;
    let e = Command::new(&s.command[0])
        .args(&s.command[1..])
        .env_clear()
        .envs([("PATH", "/usr/local/bin:/usr/bin:/bin:/usr/local/games:/usr/games"), ("HOME", INSIDE), ("USER", "server"), ("LOGNAME", "server"), ("SHELL", "/bin/bash"), ("LANG", "C.UTF-8"), ("TERM", "xterm-256color")])
        .envs(s.env)
        .exec();
    anyhow::bail!("couldn't start {:?}: {e}", s.command[0])
}

/* ---------------- the server's folder, with its owner translated ---------------- */

/// Mounts `folder` at `at`, where what belongs to `ids` belongs to `uid` instead (both ways). The folder was opened
/// before, so nobody can swap it for another meanwhile.
fn show_folder(folder: &OwnedFd, ids: Ids, uid: u32, at: &Path) -> anyhow::Result<()> {
    #[repr(C)]
    #[derive(Default)]
    struct Attr {
        set: u64,
        clear: u64,
        propagation: u64,
        userns: u64,
    }
    const IDMAP: u64 = 0x0010_0000;
    const NOSUID: u64 = 0x2;
    const NODEV: u64 = 0x4;
    let check = |r: libc::c_long, what: &str| match r {
        r if r < 0 => {
            let e = std::io::Error::last_os_error();
            Err(match e.raw_os_error() {
                Some(libc::ENOSYS) => anyhow::anyhow!("sandboxes need Linux 5.12 or newer"),
                Some(libc::EINVAL) if what == "map" => anyhow::anyhow!("the disk this folder is on can't be used for a sandbox (its file system has to be ext4, btrfs, XFS or F2FS)"),
                _ => anyhow::anyhow!("showing the server's folder in the sandbox ({what}): {e}"),
            })
        }
        r => Ok(r),
    };
    let map = user_map(ids, uid)?;
    let empty = c"".as_ptr();
    let tree = check(unsafe { libc::syscall(libc::SYS_open_tree, folder.as_raw_fd(), empty, libc::AT_EMPTY_PATH as u32 | 1 | libc::O_CLOEXEC as u32) }, "open")?;
    let tree = unsafe { OwnedFd::from_raw_fd(tree as i32) };
    let a = Attr { set: IDMAP | NOSUID | NODEV, propagation: libc::MS_PRIVATE, userns: map.as_raw_fd() as u64, ..Default::default() };
    check(unsafe { libc::syscall(libc::SYS_mount_setattr, tree.as_raw_fd(), empty, libc::AT_EMPTY_PATH, &a as *const Attr, std::mem::size_of::<Attr>()) }, "map")?;
    let to = std::ffi::CString::new(at.as_os_str().as_encoded_bytes())?;
    check(unsafe { libc::syscall(libc::SYS_move_mount, tree.as_raw_fd(), empty, libc::AT_FDCWD, to.as_ptr(), 4u32) }, "mount")?;
    Ok(())
}

/// A user namespace that says "ids on disk are uid here": that's how the kernel takes the translation.
fn user_map(ids: Ids, uid: u32) -> anyhow::Result<std::fs::File> {
    use std::os::unix::process::CommandExt;
    let mut cmd = Command::new("cat");
    cmd.stdin(Stdio::piped()).stdout(Stdio::null());
    unsafe {
        cmd.pre_exec(|| if libc::unshare(libc::CLONE_NEWUSER) < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
    }
    let mut holder = cmd.spawn().map_err(|e| anyhow::anyhow!("couldn't make a user namespace (are they turned off on this device?): {e}"))?;
    let p = format!("/proc/{}", holder.id());
    let r = (|| -> std::io::Result<std::fs::File> {
        std::fs::write(format!("{p}/uid_map"), format!("{} {uid} 1", ids.0))?;
        std::fs::write(format!("{p}/gid_map"), format!("{} {uid} 1", ids.1))?;
        std::fs::File::open(format!("{p}/ns/user"))
    })();
    let _ = holder.kill();
    let _ = holder.wait();
    Ok(r?)
}

/* ---------------- the network ---------------- */

/// Where a sandboxed server can't go: everything that isn't the public internet.
const PRIVATE: [&str; 9] = ["0.0.0.0/8", "10.0.0.0/8", "100.64.0.0/10", "127.0.0.0/8", "169.254.0.0/16", "172.16.0.0/12", "192.168.0.0/16", "198.18.0.0/15", "224.0.0.0/3"];

/// The rules, for nft. `users`: only for those user numbers (on the device's own network); otherwise for everything
/// in the server's own network, where its loopback is only its own.
fn rules(users: bool, dns: &[Ipv4Addr], near: &[String]) -> String {
    let blocked = PRIVATE.iter().map(|s| s.to_string()).chain(near.iter().cloned()).collect::<Vec<_>>().join(", ");
    let ask = if dns.is_empty() { String::new() } else { format!("    ip daddr {{ {} }} meta l4proto {{ tcp, udp }} th dport 53 accept\n", dns.iter().map(|d| d.to_string()).collect::<Vec<_>>().join(", ")) };
    let (who, lo) = if users { (format!("    meta skuid != {}-{} accept\n", UID_BASE, UID_BASE + SLOTS), "reject") } else { (String::new(), "accept") };
    format!(
        "table inet {TABLE}\ndelete table inet {TABLE}\ntable inet {TABLE} {{\n  chain out {{\n    type filter hook output priority 0; policy accept;\n{who}    \
         ct state established,related accept\n{ask}    meta nfproto ipv6 reject\n    oifname \"lo\" {lo}\n    ip daddr {{ {blocked} }} reject\n  }}\n}}\n"
    )
}

/// The device's name servers. `local`: also ones on the device itself (systemd-resolved's).
fn resolvers(local: bool) -> Vec<Ipv4Addr> {
    let from = |f: &str| -> Vec<Ipv4Addr> { std::fs::read_to_string(f).unwrap_or_default().lines().filter_map(|l| l.trim().strip_prefix("nameserver")?.trim().parse().ok()).filter(|d: &Ipv4Addr| local || !d.is_loopback()).collect() };
    let v = [from("/etc/resolv.conf"), from("/run/systemd/resolve/resolv.conf")].into_iter().find(|v| !v.is_empty()).unwrap_or_default();
    if v.is_empty() { PUBLIC_DNS.to_vec() } else { v.into_iter().take(3).collect() }
}
const PUBLIC_DNS: [Ipv4Addr; 2] = [Ipv4Addr::new(1, 1, 1, 1), Ipv4Addr::new(9, 9, 9, 9)];

fn json(args: &[&str]) -> anyhow::Result<Vec<serde_json::Value>> {
    let t = tool("ip", args, None)?;
    Ok(if t.trim().is_empty() { vec![] } else { serde_json::from_str(&t)? })
}

/// The networks the device is on (its neighbours can have public addresses).
fn near() -> Vec<String> {
    let nets = |a: &serde_json::Value| Some(network_of(a["local"].as_str()?.parse().ok()?, a["prefixlen"].as_u64()? as u8)).map(|(n, p)| format!("{n}/{p}"));
    let is_private = |n: &String| n.split('/').next().and_then(|i| i.parse::<Ipv4Addr>().ok()).is_some_and(|i| i.is_private() || i.is_loopback() || i.is_link_local() || (i.octets()[0] == 100 && (64..128).contains(&i.octets()[1])));
    let mut v: Vec<String> = json(&["-j", "-4", "addr", "show"]).unwrap_or_default().iter().flat_map(|l| l["addr_info"].as_array().cloned().unwrap_or_default()).filter_map(|a| nets(&a)).filter(|n| !is_private(n)).collect();
    v.sort();
    v.dedup();
    v
}

fn network_of(ip: Ipv4Addr, prefix: u8) -> (Ipv4Addr, u8) {
    let mask = u32::MAX.checked_shl(32 - prefix.min(32) as u32).unwrap_or(0);
    ((u32::from(ip) & mask).into(), prefix)
}

/// Keeps the sandboxes' user numbers to the internet. Returns the name servers they may ask.
fn firewall() -> anyhow::Result<Vec<Ipv4Addr>> {
    let dns = resolvers(true);
    tool("nft", &["-f", "-"], Some(&rules(true, &dns, &near()))).map_err(|e| anyhow::anyhow!("the sandbox's firewall rules can't be set, so it isn't started: {e}"))?;
    Ok(dns)
}

/// The device's network card and its network.
#[derive(Debug, Clone)]
struct Card {
    name: String,
    address: Ipv4Addr,
    prefix: u8,
    gateway: Option<Ipv4Addr>,
}

fn card() -> anyhow::Result<Card> {
    let route = json(&["-j", "-4", "route", "show", "default"])?;
    let r = route.first().ok_or_else(|| anyhow::anyhow!("the device has no network connection now"))?;
    let name = r["dev"].as_str().unwrap_or_default().to_string();
    if ["wireless", "phy80211"].iter().any(|f| Path::new("/sys/class/net").join(&name).join(f).exists()) {
        anyhow::bail!("the device is on Wi-Fi ({name}), which only takes one address per device: connect it by cable for servers with their own");
    }
    let addr = json(&["-j", "-4", "addr", "show", "dev", &name])?;
    let a = addr.iter().flat_map(|l| l["addr_info"].as_array().cloned().unwrap_or_default()).find(|a| a["scope"] == "global").ok_or_else(|| anyhow::anyhow!("{name} has no IPv4 address"))?;
    let address = a["local"].as_str().unwrap_or_default().parse()?;
    Ok(Card { name, address, prefix: a["prefixlen"].as_u64().unwrap_or(24) as u8, gateway: r["gateway"].as_str().and_then(|g| g.parse().ok()) })
}

/// The server's address, network and gateway, from what was asked and what the device's network is.
fn plan(n: &Network, card: &Card) -> anyhow::Result<(Ipv4Addr, u8, Ipv4Addr)> {
    let (ip, prefix) = parse_address(&n.address)?;
    let gateway = if n.gateway.is_empty() { None } else { Some(parse_address(&n.gateway)?.0) };
    let (prefix, gateway) = if n.vlan == 0 {
        if network_of(ip, card.prefix) != network_of(card.address, card.prefix) {
            let (net, p) = network_of(card.address, card.prefix);
            anyhow::bail!("{ip} isn't on the device's network ({net}/{p})");
        }
        (card.prefix, gateway.or(card.gateway).ok_or_else(|| anyhow::anyhow!("which gateway? The device's network has none"))?)
    } else {
        let p = prefix.unwrap_or(24);
        (p, gateway.unwrap_or_else(|| (u32::from(network_of(ip, p).0) + 1).into()))
    };
    let first = u32::from(network_of(ip, prefix).0);
    let last = first | !u32::MAX.checked_shl(32 - prefix as u32).unwrap_or(0);
    if u32::from(ip) == first || u32::from(ip) == last {
        anyhow::bail!("{ip} stands for the whole network: choose another");
    }
    if ip == gateway || (n.vlan == 0 && ip == card.address) {
        anyhow::bail!("{ip} is the {}'s own address: choose another", if ip == gateway { "router" } else { "device" });
    }
    if network_of(gateway, prefix) != network_of(ip, prefix) {
        anyhow::bail!("the gateway {gateway} isn't on the same network as {ip}/{prefix}");
    }
    Ok((ip, prefix, gateway))
}

/// Whether something on the network has this address already: the device looks it up, as for any neighbour.
fn answers(ip: Ipv4Addr) -> bool {
    let known = || std::fs::read_to_string("/proc/net/arp").unwrap_or_default().lines().skip(1).any(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        f.first().and_then(|a| a.parse().ok()) == Some(ip) && f.get(2).and_then(|x| u32::from_str_radix(x.trim_start_matches("0x"), 16).ok()).is_some_and(|x| x & 2 != 0)
    });
    // an old entry says nothing about now
    let _ = tool("ip", &["neigh", "flush", "to", &ip.to_string()], None);
    if let Ok(s) = std::net::UdpSocket::bind("0.0.0.0:0") {
        for _ in 0..3 {
            let _ = s.send_to(b"", (ip, 9));
            std::thread::sleep(Duration::from_millis(250));
            if known() {
                return true;
            }
        }
    }
    false
}

/// Gives the sandbox a network of its own, with its address on the device's card (or on a VLAN there). Returns the
/// name servers it may ask.
fn own_network(r: &Room, n: &Network, peer: u32, state_dir: &Path) -> anyhow::Result<Vec<Ipv4Addr>> {
    let card = card()?;
    let (ip, prefix, gateway) = plan(n, &card)?;
    if peer != 0 && !allowed(state_dir).iter().any(|a| a.has(ip, n.vlan)) {
        anyhow::bail!("{ip} has to be allowed on the device itself first, as another machine's address could be taken this way. There, run:  sudo satellite-agent allow-addresses {ip}{}", if n.vlan > 0 { format!(" {}", n.vlan) } else { String::new() });
    }
    if n.vlan == 0 && answers(ip) {
        anyhow::bail!("something else on the network has the address {ip}: choose a free one, outside the range your router gives out");
    }
    let sys = |dev: &str, family: &str, key: &str, v: &str| std::fs::write(format!("/proc/sys/net/{family}/conf/{dev}/{key}"), v);
    let parent = if n.vlan == 0 {
        card.name.clone()
    } else {
        let v = format!("satv{}", n.vlan);
        if !Path::new("/sys/class/net").join(&v).exists() {
            tool("ip", &["link", "add", "link", &card.name, "name", &v, "type", "vlan", "id", &n.vlan.to_string()], None)?;
        }
        // the device itself stays out of that network: no address there, and no answer for its others
        let _ = sys(&v, "ipv6", "disable_ipv6", "1");
        sys(&v, "ipv4", "arp_ignore", "1")?;
        tool("ip", &["link", "set", &v, "up"], None)?;
        v
    };
    let ns = netns(r.slot);
    let link = format!("satm{}", r.slot);
    let _ = tool("ip", &["netns", "del", &ns], None);
    tool("ip", &["netns", "add", &ns], None)?;
    tool("ip", &["link", "add", "link", &parent, "name", &link, "address", &mac(&r.id), "type", "macvlan", "mode", "bridge"], None)?;
    if let Err(e) = tool("ip", &["link", "set", &link, "netns", &ns], None) {
        let _ = tool("ip", &["link", "del", &link], None);
        return Err(e);
    }
    let inside = |args: &[&str], input| tool("ip", &[&["netns", "exec", ns.as_str()], args].concat(), input);
    inside(&["ip", "link", "set", &link, "name", "eth0"], None)?;
    inside(&["sh", "-c", "for d in all default; do echo 1 > /proc/sys/net/ipv6/conf/$d/disable_ipv6; done; true"], None)?;
    let dns = if n.vlan == 0 { resolvers(false) } else { vec![gateway, PUBLIC_DNS[0]] };
    let (net, p) = network_of(ip, prefix);
    let mut neighbours = near();
    if !net.is_private() {
        neighbours.push(format!("{net}/{p}"));
        neighbours.sort();
        neighbours.dedup();
    }
    let rules = rules(false, &dns, &neighbours);
    // the rules are there before the network is
    inside(&["nft", "-f", "-"], Some(&rules)).map_err(|e| anyhow::anyhow!("the sandbox's firewall rules can't be set, so it isn't started: {e}"))?;
    inside(&["ip", "addr", "add", &format!("{ip}/{prefix}"), "dev", "eth0"], None)?;
    inside(&["ip", "link", "set", "lo", "up"], None)?;
    inside(&["ip", "link", "set", "eth0", "up"], None)?;
    inside(&["ip", "route", "add", "default", "via", &gateway.to_string()], None)?;
    Ok(dns)
}

/// A card address that stays the same for an instance on this device, so the router knows it again.
fn mac(id: &str) -> String {
    use sha2::{Digest, Sha256};
    let device = std::fs::read_to_string("/etc/machine-id").unwrap_or_default();
    let h = Sha256::digest(format!("satellite {} {id}", device.trim()));
    // (locally administered)
    format!("02:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", h[0], h[1], h[2], h[3], h[4])
}

/// A connection to the loopback of a running sandbox that has its own network.
fn connect_inside(id: &str, port: u16, udp: bool) -> anyhow::Result<OwnedFd> {
    crate::instances::check_identity(id)?;
    let slot: u32 = std::fs::read_to_string(Path::new(RUN).join(id).join("slot")).ok().and_then(|t| t.trim().parse().ok()).ok_or_else(|| anyhow::anyhow!("{id} isn't running"))?;
    let ns = std::fs::File::open(format!("/run/netns/{}", netns(slot))).map_err(|_| anyhow::anyhow!("{id} has no network of its own"))?;
    nix::sched::setns(&ns, nix::sched::CloneFlags::CLONE_NEWNET)?;
    let to = std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    Ok(if udp {
        let s = std::net::UdpSocket::bind("127.0.0.1:0")?;
        s.connect(to)?;
        s.into()
    } else {
        std::net::TcpStream::connect_timeout(&to, Duration::from_secs(3))?.into()
    })
}

/* ---------------- which addresses the agent may give out ---------------- */

/// A range of addresses root allowed (in server-only mode the agent can't take any other).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Range {
    from: Ipv4Addr,
    to: Ipv4Addr,
    #[serde(default)]
    vlan: u16,
}

impl Range {
    fn has(&self, ip: Ipv4Addr, vlan: u16) -> bool {
        self.vlan == vlan && (self.from..=self.to).contains(&ip)
    }
    fn parse(a: &str, vlan: u16) -> anyhow::Result<Range> {
        let (from, to) = a.split_once('-').unwrap_or((a, a));
        let r = Range { from: parse_address(from)?.0, to: parse_address(to)?.0, vlan };
        if r.from > r.to || u32::from(r.to) - u32::from(r.from) > 255 || vlan > 4094 {
            anyhow::bail!("give an address or a range of at most 256, like 192.168.88.21-192.168.88.29, and after it the VLAN if there is one");
        }
        Ok(r)
    }
}

fn allow_file(state_dir: &Path) -> PathBuf {
    crate::update::system_dir(state_dir).join("addresses.json")
}

fn allowed(state_dir: &Path) -> Vec<Range> {
    std::fs::read(allow_file(state_dir)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// `sudo satellite-agent allow-addresses [RANGE [VLAN] | none]`: adds to the addresses, or lists or forgets them.
pub fn allow_addresses(args: &[String], state_dir: &Path) -> anyhow::Result<()> {
    if !crate::pty::is_root() {
        anyhow::bail!("run it with sudo");
    }
    let mut v = allowed(state_dir);
    match args.first().map(String::as_str) {
        None => {}
        Some("none") => v.clear(),
        Some(a) => {
            let r = Range::parse(a, args.get(1).map(|x| x.parse()).transpose()?.unwrap_or(0))?;
            if !v.contains(&r) {
                v.push(r);
            }
        }
    }
    if !args.is_empty() {
        std::fs::create_dir_all(crate::update::system_dir(state_dir))?;
        satellite_proto::identity::write_private(&allow_file(state_dir), &serde_json::to_vec_pretty(&v)?)?;
    }
    if v.is_empty() {
        println!("No addresses are allowed for sandboxed servers. (In full-system mode they need no allowing.)");
    }
    for r in v {
        println!("Sandboxed servers may have {}{}{}", r.from, if r.to == r.from { String::new() } else { format!(" to {}", r.to) }, if r.vlan > 0 { format!(" on VLAN {}", r.vlan) } else { String::new() });
    }
    Ok(())
}

fn support(peer: u32, state_dir: &Path) -> serde_json::Value {
    let missing: Vec<&str> = [("nft", "nftables"), ("ip", "iproute2")].into_iter().filter(|(c, _)| !crate::setup::have(c)).map(|(_, p)| p).collect();
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default().trim().to_string();
    let (major, minor, _) = crate::update::parse_version(&kernel);
    let why = if !missing.is_empty() {
        Some(format!("Sandboxes need {}. On the device, run:  sudo apt install {}", missing.join(" and "), missing.join(" ")))
    } else if (major, minor) < (5, 12) {
        Some(format!("Sandboxes need Linux 5.12 or newer (this device has {kernel})."))
    } else if !Path::new("/sys/fs/cgroup/cgroup.controllers").exists() {
        Some("Sandboxes need cgroup v2, the default on current Raspberry Pi OS, Debian and Ubuntu.".into())
    } else {
        None
    };
    let own = match card() {
        _ if why.is_some() => serde_json::json!({ "ready": false, "why": why }),
        Err(e) => serde_json::json!({ "ready": false, "why": e.to_string() }),
        Ok(c) => serde_json::json!({ "ready": true, "device": c.name, "address": c.address, "prefix": c.prefix, "gateway": c.gateway, "allowed": if peer == 0 { serde_json::Value::Null } else { serde_json::json!(allowed(state_dir)) } }),
    };
    serde_json::json!({ "ready": why.is_none(), "why": why, "own_address": own })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> Card {
        Card { name: "eth0".into(), address: "192.168.88.20".parse().unwrap(), prefix: 24, gateway: Some("192.168.88.1".parse().unwrap()) }
    }

    #[test]
    fn plans_addresses() {
        let p = |a: &str, g: &str, vlan| plan(&Network { address: a.into(), gateway: g.into(), vlan }, &home()).map(|(i, p, g)| format!("{i}/{p} via {g}"));
        assert_eq!(p("192.168.88.21", "", 0).unwrap(), "192.168.88.21/24 via 192.168.88.1");
        assert_eq!(p("192.168.20.21", "", 20).unwrap(), "192.168.20.21/24 via 192.168.20.1");
        assert_eq!(p("10.5.0.9/28", "10.5.0.14", 20).unwrap(), "10.5.0.9/28 via 10.5.0.14");
        for (a, g, v) in [("192.168.20.21", "", 0), ("192.168.88.20", "", 0), ("192.168.88.1", "", 0), ("192.168.88.255", "", 0), ("192.168.88.0", "", 0), ("192.168.20.1", "", 20), ("192.168.20.21", "192.168.30.1", 20)] {
            assert!(p(a, g, v).is_err(), "{a} {g} {v}");
        }
    }

    #[test]
    fn ranges() {
        let r = Range::parse("192.168.88.21-192.168.88.29", 0).unwrap();
        assert!(r.has("192.168.88.25".parse().unwrap(), 0) && !r.has("192.168.88.30".parse().unwrap(), 0) && !r.has("192.168.88.25".parse().unwrap(), 20));
        assert!(Range::parse("192.168.88.29-192.168.88.21", 0).is_err() && Range::parse("10.0.0.0-10.9.0.0", 0).is_err() && Range::parse("x", 0).is_err());
        assert!(Range::parse("192.168.20.21", 20).unwrap().has("192.168.20.21".parse().unwrap(), 20));
    }

    #[test]
    fn rules_and_settings() {
        let dns = ["192.168.88.1".parse().unwrap()];
        let shared = rules(true, &dns, &["203.0.113.0/24".into()]);
        let at = |t: &str| shared.find(t).unwrap_or_else(|| panic!("{t} in {shared}"));
        // the order matters: answers, then name servers, then what's closed
        assert!(at("skuid !=") < at("established") && at("established") < at("dport 53") && at("dport 53") < at("\"lo\" reject") && at("\"lo\" reject") < at("192.168.0.0/16") && shared.contains("203.0.113.0/24"));
        let own = rules(false, &[], &[]);
        assert!(!own.contains("skuid") && !own.contains("dport") && own.contains("\"lo\" accept"));
        assert_eq!(network_of("10.1.2.3".parse().unwrap(), 8).0, Ipv4Addr::new(10, 0, 0, 0));
        assert!(mac("a").starts_with("02:") && mac("a") == mac("a") && mac("a") != mac("b") && mac("a").len() == 17);
        // (never dropped: that would clear a real one)
        let r = std::mem::ManuallyDrop::new(Room { id: "x".into(), dir: "/run/satellite/sandbox/x".into(), slot: 3, network: true });
        let p = properties(&r, &satellite_proto::Limits { memory_mb: 2048, cpu_percent: 150 }, Path::new("/usr/local/bin/satellite-agent"));
        for want in ["BindPaths=/run/satellite/sandbox/x/files:/server", "NetworkNamespacePath=/run/netns/satellite-3", "MemoryMax=2048M", "CPUQuota=150%", "NoNewPrivileges=yes", "SystemCallFilter=@system-service mincore"] {
            assert!(p.iter().any(|x| x == want), "{want}");
        }
    }
}
