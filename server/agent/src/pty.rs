//! Pseudo-terminals: the game server and system shells run attached to one, so they behave as in a real terminal
//! (status lines, prompts, colours), and the agent can read everything they print and type into them.

use nix::pty::{openpty, Winsize};
use std::os::fd::{AsRawFd, OwnedFd};
use tokio::io::unix::AsyncFd;

pub struct Pty {
    master: AsyncFd<OwnedFd>,
}

pub struct RunAs {
    pub uid: u32,
    pub gid: u32,
    pub user: String,
    pub home: String,
    pub shell: String,
}

/// Looks up a user to switch to (only possible when the agent runs as root).
pub fn lookup_user(name: &str) -> anyhow::Result<RunAs> {
    let u = nix::unistd::User::from_name(name)?.ok_or_else(|| anyhow::anyhow!("no such user: {name}"))?;
    Ok(RunAs {
        uid: u.uid.as_raw(),
        gid: u.gid.as_raw(),
        user: u.name.clone(),
        home: u.dir.to_string_lossy().into(),
        shell: u.shell.to_string_lossy().into(),
    })
}

pub fn is_root() -> bool {
    nix::unistd::geteuid().is_root()
}

fn winsize(cols: u16, rows: u16) -> Winsize {
    Winsize { ws_row: rows.max(1), ws_col: cols.max(1), ws_xpixel: 0, ws_ypixel: 0 }
}

/// Starts `cmd` on a new pseudo-terminal, as its session leader (so the whole process group can be signalled).
///
/// With `cgroup` (an instance's cgroup.procs, open), the program moves itself into that group before it runs
/// anything, so its limits cover it and everything it starts.
pub fn spawn(mut cmd: tokio::process::Command, cols: u16, rows: u16, run_as: Option<&RunAs>, cgroup: Option<std::fs::File>) -> anyhow::Result<(Pty, tokio::process::Child)> {
    let pair = openpty(Some(&winsize(cols, rows)), None)?;
    let slave = pair.slave;
    // The terminal belongs to the user the program runs as, as after a login: programs that open it again by
    // name (/dev/stdout, /dev/tty; Unity's "-logfile /dev/stdout") are refused on a terminal that root owns.
    if let Some(r) = run_as {
        nix::unistd::fchown(slave.as_raw_fd(), Some(nix::unistd::Uid::from_raw(r.uid)), Some(nix::unistd::Gid::from_raw(r.gid)))?;
        nix::sys::stat::fchmod(slave.as_raw_fd(), nix::sys::stat::Mode::from_bits_truncate(0o620))?;
    }
    let s_in = slave.try_clone()?;
    let s_out = slave.try_clone()?;
    cmd.stdin(std::process::Stdio::from(s_in)).stdout(std::process::Stdio::from(s_out)).stderr(std::process::Stdio::from(slave));
    cmd.kill_on_drop(false);
    let switch = run_as.map(|r| (r.uid, r.gid, std::ffi::CString::new(r.user.clone()).unwrap_or_default()));
    if let Some(r) = run_as {
        cmd.env("HOME", &r.home).env("USER", &r.user).env("LOGNAME", &r.user).env("SHELL", &r.shell);
    }
    cmd.env("TERM", "xterm-256color");
    let cg = cgroup.as_ref().map(|f| f.as_raw_fd()).unwrap_or(-1);
    unsafe {
        cmd.pre_exec(move || {
            // into the instance's cgroup, while still allowed to (before switching user): "0" is this process
            if cg >= 0 && libc::write(cg, b"0".as_ptr() as *const _, 1) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            // New session; the terminal becomes this process's controlling terminal.
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if let Some((uid, gid, name)) = &switch {
                if libc::initgroups(name.as_ptr(), *gid as _) < 0 || libc::setgid(*gid) < 0 || libc::setuid(*uid) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let child = cmd.spawn()?;
    Ok((Pty::of(pair.master)?, child))
}

/// A new pseudo-terminal, for a program that something else starts: our side, and the program's.
pub fn open(cols: u16, rows: u16) -> anyhow::Result<(Pty, OwnedFd)> {
    let pair = openpty(Some(&winsize(cols, rows)), None)?;
    // (what this process starts meanwhile must not keep it open)
    for fd in [&pair.master, &pair.slave] {
        nix::fcntl::fcntl(fd.as_raw_fd(), nix::fcntl::FcntlArg::F_SETFD(nix::fcntl::FdFlag::FD_CLOEXEC))?;
    }
    Ok((Pty::of(pair.master)?, pair.slave))
}

impl Pty {
    fn of(fd: OwnedFd) -> anyhow::Result<Pty> {
        let flags = nix::fcntl::fcntl(fd.as_raw_fd(), nix::fcntl::FcntlArg::F_GETFL)?;
        nix::fcntl::fcntl(fd.as_raw_fd(), nix::fcntl::FcntlArg::F_SETFL(nix::fcntl::OFlag::from_bits_truncate(flags) | nix::fcntl::OFlag::O_NONBLOCK))?;
        #[allow(deprecated)]
        let master = AsyncFd::new(fd)?;
        Ok(Pty { master })
    }

    /// Reads what the program printed. Ok(0) means it closed its terminal (exited).
    pub async fn read(&self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            let mut g = self.master.readable().await?;
            match g.try_io(|fd| {
                let n = unsafe { libc::read(fd.as_raw_fd(), buf.as_mut_ptr() as *mut _, buf.len()) };
                if n < 0 {
                    let e = std::io::Error::last_os_error();
                    // EIO: the other end is gone (the program exited).
                    if e.raw_os_error() == Some(libc::EIO) {
                        return Ok(0);
                    }
                    Err(e)
                } else {
                    Ok(n as usize)
                }
            }) {
                Ok(r) => return r,
                Err(_would_block) => continue,
            }
        }
    }

    /// Types into the program.
    pub async fn write_all(&self, mut data: &[u8]) -> std::io::Result<()> {
        while !data.is_empty() {
            let mut g = self.master.writable().await?;
            match g.try_io(|fd| {
                let n = unsafe { libc::write(fd.as_raw_fd(), data.as_ptr() as *const _, data.len()) };
                if n < 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(n as usize)
                }
            }) {
                Ok(Ok(n)) => data = &data[n..],
                Ok(Err(e)) => return Err(e),
                Err(_would_block) => continue,
            }
        }
        Ok(())
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let ws = winsize(cols, rows);
        unsafe {
            libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ as _, &ws as *const Winsize);
        }
    }
}

/// Sends a signal to a whole process group (the program and everything it started).
pub fn signal_group(pid: u32, sig: nix::sys::signal::Signal) {
    let _ = nix::sys::signal::killpg(nix::unistd::Pid::from_raw(pid as i32), sig);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Programs that open /dev/stdout by name (Unity's `-logfile /dev/stdout`) reopen the terminal itself, so it
    /// has to belong to the user the program runs as.
    #[tokio::test]
    async fn the_terminal_belongs_to_the_user() {
        if !is_root() {
            return; // only root can switch users
        }
        let Ok(user) = lookup_user("nobody") else { return };
        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.arg("-c").arg("echo reopened > /dev/stdout && echo fine || echo refused");
        let (pty, mut child) = spawn(cmd, 80, 24, Some(&user), None).unwrap();
        let mut out = Vec::new();
        let mut buf = [0u8; 256];
        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(5), pty.read(&mut buf)).await {
                Ok(Ok(n)) if n > 0 => out.extend_from_slice(&buf[..n]),
                _ => break,
            }
        }
        let _ = child.wait().await;
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("reopened") && text.contains("fine"), "got {text:?}");
    }
}
