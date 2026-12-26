//! Root's care with folders that aren't root's.
//!
//! In full-system mode the agent is root, but the game servers' folders belong to ordinary users, and a plugin can put
//! anything in them at any time: a link named like a file the agent is about to write, say. Root would follow it. So:
//!
//! - work inside a user's folder is done with that user's rights (`as_owner`, `as_user`), never root's: a link then
//!   leads nowhere that user couldn't go anyway;
//! - where only root can do it (a folder for another user, a move between two users' folders), the path is opened one
//!   step at a time and no link is followed (`open_dir`, `make_dirs`, `rename`, `put`, `chown_tree`).
//!
//! The same goes for the agent's own state folder: in server-only mode it belongs to the server's user, and the
//! commands and services that run as root (`pair`, `apply-update`, …) must not trust what's in it.
//!
//! When the agent isn't root, all of this simply runs with the rights it has.

use std::ffi::{CString, OsStr};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

/// A user and a group.
pub type Ids = (u32, u32);

/* ---------------- as whom ---------------- */

/// Runs `f` with this user's access to files (this thread only): root's own is put away meanwhile, and what's made
/// belongs to that user.
pub fn as_user<T>(ids: Ids, f: impl FnOnce() -> T) -> T {
    use nix::unistd::{setfsgid, setfsuid, Gid, Uid};
    struct Back(Uid, Gid);
    impl Drop for Back {
        fn drop(&mut self) {
            setfsuid(self.0);
            setfsgid(self.1);
        }
    }
    if !crate::pty::is_root() {
        return f();
    }
    let gid = setfsgid(Gid::from_raw(ids.1));
    let _back = Back(setfsuid(Uid::from_raw(ids.0)), gid);
    f()
}

/// Whose place `dir` (a real path) is: the first owner on the way there who isn't root. None: root's all the way, so
/// nobody else can change what's on that path.
pub fn owner_of(dir: &Path) -> Option<Ids> {
    let mut at = std::path::PathBuf::new();
    for c in dir.components() {
        at.push(c.as_os_str());
        // (what isn't there yet will belong to whoever owns the folder it's made in)
        let md = std::fs::symlink_metadata(&at).ok()?;
        if md.uid() != 0 {
            let gid = nix::unistd::User::from_uid(nix::unistd::Uid::from_raw(md.uid())).ok().flatten().map(|u| u.gid.as_raw()).unwrap_or(md.gid());
            return Some((md.uid(), gid));
        }
    }
    None
}

/// Runs `f` with the rights of whoever's place `dir` is: root's only where nobody else can interfere.
pub fn as_owner<T>(dir: &Path, f: impl FnOnce() -> T) -> T {
    match owner_of(dir).filter(|_| crate::pty::is_root()) {
        Some(ids) => as_user(ids, f),
        None => f(),
    }
}

/// `as_user` where there is one.
pub fn maybe_as<T>(ids: Option<Ids>, f: impl FnOnce() -> T) -> T {
    match ids {
        Some(i) => as_user(i, f),
        None => f(),
    }
}

/// Has a command run as this user (when the agent is root).
pub fn command_as(cmd: &mut tokio::process::Command, ids: Option<Ids>) {
    if let Some((uid, gid)) = ids.filter(|_| crate::pty::is_root()) {
        cmd.uid(uid).gid(gid);
    }
}

/// The `sudo satellite-agent …` commands that only touch the agent's state: from here on as its owner, for good. In
/// server-only mode that's the server's user, who could have put a link where root is about to write.
pub fn become_owner(dir: &Path) -> anyhow::Result<()> {
    use nix::unistd::{setgid, setgroups, setuid, Gid, Uid};
    let Some((uid, gid)) = owner_of(dir).filter(|_| crate::pty::is_root()) else { return Ok(()) };
    setgroups(&[])?;
    setgid(Gid::from_raw(gid))?;
    setuid(Uid::from_raw(uid))?;
    Ok(())
}

/* ---------------- without following links ---------------- */

fn c(name: &OsStr) -> std::io::Result<CString> {
    CString::new(name.as_bytes()).map_err(|_| std::io::Error::from_raw_os_error(libc::EINVAL))
}

fn check(r: libc::c_int) -> std::io::Result<libc::c_int> {
    if r < 0 { Err(std::io::Error::last_os_error()) } else { Ok(r) }
}

fn openat(dir: RawFd, name: &OsStr, flags: libc::c_int, mode: libc::c_uint) -> std::io::Result<OwnedFd> {
    let n = c(name)?;
    let fd = check(unsafe { libc::openat(dir, n.as_ptr(), flags | libc::O_NOFOLLOW | libc::O_CLOEXEC, mode) })?;
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

const DIR: libc::c_int = libc::O_RDONLY | libc::O_DIRECTORY;

fn root_dir() -> std::io::Result<OwnedFd> {
    openat(libc::AT_FDCWD, OsStr::new("/"), DIR, 0)
}

fn steps(p: &Path) -> anyhow::Result<Vec<&OsStr>> {
    if !p.is_absolute() {
        anyhow::bail!("{} isn't a full path", p.display());
    }
    p.components()
        .filter(|x| *x != Component::RootDir)
        .map(|x| match x {
            Component::Normal(n) => Ok(n),
            _ => Err(anyhow::anyhow!("bad path {}", p.display())),
        })
        .collect()
}

fn not_a_folder(p: &Path, e: std::io::Error) -> anyhow::Error {
    match e.raw_os_error() {
        // O_NOFOLLOW on a link, or something that isn't a folder
        Some(libc::ELOOP | libc::ENOTDIR) => anyhow::anyhow!("{}: a link or a file is where a folder should be", p.display()),
        _ => anyhow::anyhow!("{}: {e}", p.display()),
    }
}

/// Opens a folder by its real path, one step at a time: a link that has appeared on the way is refused.
pub fn open_dir(p: &Path) -> anyhow::Result<OwnedFd> {
    let mut at = root_dir()?;
    for n in steps(p)? {
        at = openat(at.as_raw_fd(), n, DIR, 0).map_err(|e| not_a_folder(p, e))?;
    }
    Ok(at)
}

/// Opens `p`, making what's missing on the way; what's made goes to `ids`. Folders that are there keep their owner.
pub fn make_dirs(p: &Path, ids: Option<Ids>) -> anyhow::Result<OwnedFd> {
    let mut at = root_dir()?;
    for n in steps(p)? {
        at = match openat(at.as_raw_fd(), n, DIR, 0) {
            Err(e) if e.raw_os_error() == Some(libc::ENOENT) => {
                let name = c(n)?;
                check(unsafe { libc::mkdirat(at.as_raw_fd(), name.as_ptr(), 0o755) }).map_err(|e| anyhow::anyhow!("couldn't make {}: {e}", p.display()))?;
                let made = openat(at.as_raw_fd(), n, DIR, 0).map_err(|e| not_a_folder(p, e))?;
                give(&made, ids)?;
                made
            }
            r => r.map_err(|e| not_a_folder(p, e))?,
        };
    }
    Ok(at)
}

/// Gives something that's open to a user (when the agent is root).
pub fn give(fd: &impl AsRawFd, ids: Option<Ids>) -> std::io::Result<()> {
    if let Some((uid, gid)) = ids.filter(|_| crate::pty::is_root()) {
        check(unsafe { libc::fchown(fd.as_raw_fd(), uid, gid) })?;
    }
    Ok(())
}

/// A folder for a user to fill: made if it's missing, and given to them if it's empty and still root's.
pub fn folder_for(p: &Path, ids: Ids) -> anyhow::Result<()> {
    let fd = make_dirs(p, Some(ids))?;
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    check(unsafe { libc::fstat(fd.as_raw_fd(), &mut st) })?;
    if st.st_uid == 0 && names_in(&fd)?.is_empty() {
        give(&fd, Some(ids))?;
    }
    Ok(())
}

/// The names in an open folder.
fn names_in(dir: &OwnedFd) -> std::io::Result<Vec<std::ffi::OsString>> {
    Ok(std::fs::read_dir(format!("/proc/self/fd/{}", dir.as_raw_fd()))?.flatten().map(|e| e.file_name()).collect())
}

/// Creates a new file in an open folder, for writing. Never opens one that's there, or a link.
pub fn create(dir: &OwnedFd, name: &str, mode: u32, ids: Option<Ids>) -> std::io::Result<std::fs::File> {
    let fd = openat(dir.as_raw_fd(), OsStr::new(name), libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL, mode as libc::c_uint)?;
    give(&fd, ids)?;
    Ok(fd.into())
}

/// A name for a file on its way to being `name`: nobody can guess it, and put something there first.
pub fn part_name(name: &str) -> String {
    format!(".{}.{:016x}.part", name.chars().take(100).collect::<String>(), rand::random::<u64>())
}

/// Writes a file into an open folder in one step, in place of what has its name (a link there is replaced, not
/// followed).
pub fn put(dir: &OwnedFd, name: &str, data: &[u8], mode: u32, ids: Option<Ids>) -> std::io::Result<()> {
    let part = part_name(name);
    let r = (|| {
        let mut f = create(dir, &part, mode, ids)?;
        f.write_all(data)?;
        f.sync_all()?;
        rename_in(dir, &part, name)
    })();
    if r.is_err() {
        let _ = remove(dir, &part);
    }
    r
}

/// Renames within an open folder, over what has the new name.
pub fn rename_in(dir: &OwnedFd, from: &str, to: &str) -> std::io::Result<()> {
    let (a, b) = (c(OsStr::new(from))?, c(OsStr::new(to))?);
    check(unsafe { libc::renameat(dir.as_raw_fd(), a.as_ptr(), dir.as_raw_fd(), b.as_ptr()) }).map(|_| ())
}

/// Opens an ordinary file in an open folder, for reading: no link, pipe or device.
pub fn open_file(dir: &OwnedFd, name: &str) -> std::io::Result<std::fs::File> {
    // O_NONBLOCK: opening a pipe would wait for its other end
    let f: std::fs::File = openat(dir.as_raw_fd(), OsStr::new(name), libc::O_RDONLY | libc::O_NONBLOCK, 0)?.into();
    if !f.metadata()?.is_file() {
        return Err(std::io::Error::other(format!("{name} isn't an ordinary file")));
    }
    Ok(f)
}

/// Reads an ordinary file from an open folder, of at most `max` bytes.
pub fn read(dir: &OwnedFd, name: &str, max: u64) -> std::io::Result<Vec<u8>> {
    let mut v = vec![];
    open_file(dir, name)?.take(max + 1).read_to_end(&mut v)?;
    if v.len() as u64 > max {
        return Err(std::io::Error::other(format!("{name} is larger than it can be")));
    }
    Ok(v)
}

/// Removes a file (or a link itself) from an open folder.
pub fn remove(dir: &OwnedFd, name: &str) -> std::io::Result<()> {
    let n = c(OsStr::new(name))?;
    check(unsafe { libc::unlinkat(dir.as_raw_fd(), n.as_ptr(), 0) }).map(|_| ())
}

/// Moves an item to a new name, refusing to replace anything. Both are real paths (but for the item itself, which can
/// be a link: the link moves). Inside one user's place it's done with that user's rights.
pub fn rename(from: &Path, to: &Path) -> anyhow::Result<()> {
    let bad = || anyhow::anyhow!("bad path");
    let (fp, tp) = (from.parent().ok_or_else(bad)?, to.parent().ok_or_else(bad)?);
    let (fname, tname) = (c(from.file_name().ok_or_else(bad)?)?, c(to.file_name().ok_or_else(bad)?)?);
    let (fo, to_owner) = (owner_of(fp), owner_of(tp));
    let work = || -> anyhow::Result<()> {
        let (a, b) = (open_dir(fp)?, open_dir(tp)?);
        let r = check(unsafe { libc::syscall(libc::SYS_renameat2, a.as_raw_fd(), fname.as_ptr(), b.as_raw_fd(), tname.as_ptr(), libc::RENAME_NOREPLACE) as libc::c_int });
        match r {
            // a file system without it: checked by the caller already
            Err(e) if matches!(e.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS)) => check(unsafe { libc::renameat(a.as_raw_fd(), fname.as_ptr(), b.as_raw_fd(), tname.as_ptr()) })?,
            r => r?,
        };
        Ok(())
    };
    if fo.map(|x| x.0) == to_owner.map(|x| x.0) { maybe_as(fo, work) } else { work() }
}

/// Gives a whole tree to a user, following nothing: each item is opened, looked at and changed through that opening.
/// With `only_plain`, what's neither a file nor a folder (links, pipes) is removed instead.
pub fn chown_tree(p: &Path, ids: Ids, only_plain: bool) -> anyhow::Result<()> {
    let parent = open_dir(p.parent().ok_or_else(|| anyhow::anyhow!("bad path"))?)?;
    chown_item(&parent, p.file_name().ok_or_else(|| anyhow::anyhow!("bad path"))?, ids, only_plain);
    Ok(())
}

fn chown_item(dir: &OwnedFd, name: &OsStr, ids: Ids, only_plain: bool) {
    let Ok(it) = openat(dir.as_raw_fd(), name, libc::O_PATH, 0) else { return };
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if check(unsafe { libc::fstat(it.as_raw_fd(), &mut st) }).is_err() {
        return;
    }
    let kind = st.st_mode & libc::S_IFMT;
    if only_plain && kind != libc::S_IFDIR && kind != libc::S_IFREG {
        if let Ok(n) = c(name) {
            unsafe { libc::unlinkat(dir.as_raw_fd(), n.as_ptr(), 0) };
        }
        return;
    }
    // a file of root's with other names could be one of the system's own, linked in here
    let shared = kind == libc::S_IFREG && st.st_nlink > 1 && st.st_uid == 0 && ids.0 != 0;
    if !shared && (st.st_uid, st.st_gid) != ids {
        unsafe { libc::fchownat(it.as_raw_fd(), c"".as_ptr(), ids.0, ids.1, libc::AT_EMPTY_PATH) };
    }
    if kind == libc::S_IFDIR {
        if let Ok(d) = openat(dir.as_raw_fd(), name, DIR, 0) {
            for n in names_in(&d).unwrap_or_default() {
                chown_item(&d, &n, ids, only_plain);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn folder(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().canonicalize().unwrap().join(format!("sat-own-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn links_are_not_followed() {
        let d = folder("links");
        std::fs::create_dir_all(d.join("real")).unwrap();
        std::fs::write(d.join("victim"), "untouched").unwrap();
        symlink(d.join("real"), d.join("link")).unwrap();
        assert!(open_dir(&d.join("real")).is_ok());
        assert!(open_dir(&d.join("link")).is_err() && make_dirs(&d.join("link/new"), None).is_err() && make_dirs(&d.join("link"), None).is_err());
        assert!(!d.join("real/new").exists());
        let fd = make_dirs(&d.join("a/b"), None).unwrap();
        // a link where a file goes is replaced; what it led to stays as it was
        symlink(d.join("victim"), d.join("a/b/f")).unwrap();
        assert!(create(&fd, "f", 0o600, None).is_err() && read(&fd, "f", 100).is_err());
        put(&fd, "f", b"mine", 0o600, None).unwrap();
        assert_eq!(read(&fd, "f", 100).unwrap(), b"mine");
        assert_eq!(std::fs::read_to_string(d.join("victim")).unwrap(), "untouched");
        assert!(read(&fd, "f", 3).is_err(), "larger than allowed");
        // a pipe neither blocks nor counts as a file
        nix::unistd::mkfifo(&d.join("a/b/pipe"), nix::sys::stat::Mode::S_IRWXU).unwrap();
        assert!(read(&fd, "pipe", 100).is_err());
        assert_eq!(std::fs::read_dir(d.join("a/b")).unwrap().count(), 2, "nothing left over");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn renames_replace_nothing() {
        let d = folder("rename");
        std::fs::create_dir_all(d.join("x")).unwrap();
        for f in ["a", "b"] {
            std::fs::write(d.join(f), f).unwrap();
        }
        assert!(rename(&d.join("a"), &d.join("b")).is_err());
        rename(&d.join("a"), &d.join("x/a")).unwrap();
        assert_eq!(std::fs::read_to_string(d.join("x/a")).unwrap(), "a");
        symlink(d.join("x"), d.join("link")).unwrap();
        assert!(rename(&d.join("b"), &d.join("link/b")).is_err(), "through a link");
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// What a hostile plugin would try on an agent that's root (only root can run this).
    #[test]
    fn root_stays_out_of_other_places() {
        if !crate::pty::is_root() {
            return;
        }
        let d = folder("root");
        let them: Ids = (65534, 65534);
        std::os::unix::fs::chown(&d, Some(0), Some(0)).unwrap();
        std::fs::create_dir_all(d.join("theirs/sub")).unwrap();
        std::fs::create_dir_all(d.join("roots")).unwrap();
        std::fs::write(d.join("roots/secret"), "root's").unwrap();
        symlink(d.join("roots"), d.join("theirs/sub/way-out")).unwrap();
        chown_tree(&d.join("theirs"), them, false).unwrap();
        let owner = |p: &str| std::fs::symlink_metadata(d.join(p)).unwrap().uid();
        assert_eq!((owner("theirs"), owner("theirs/sub"), owner("theirs/sub/way-out")), (65534, 65534, 65534));
        assert_eq!((owner("roots"), owner("roots/secret")), (0, 0), "not through the link");
        assert_eq!((owner_of(&d.join("roots")), owner_of(&d.join("theirs/sub")).map(|x| x.0)), (None, Some(65534)));
        // work in their place has their rights
        assert!(as_owner(&d.join("theirs"), || std::fs::write(d.join("theirs/sub/way-out/new"), "x")).is_err());
        as_owner(&d.join("theirs"), || std::fs::write(d.join("theirs/new"), "x")).unwrap();
        assert_eq!(owner("theirs/new"), 65534);
        // a hard link to one of root's files isn't given away
        std::fs::hard_link(d.join("roots/secret"), d.join("theirs/hard")).unwrap();
        chown_tree(&d.join("theirs"), them, false).unwrap();
        assert_eq!(owner("roots/secret"), 0);
        // an empty folder of root's can be handed over; one with something in it isn't
        std::fs::create_dir(d.join("empty")).unwrap();
        folder_for(&d.join("empty"), them).unwrap();
        folder_for(&d.join("roots"), them).unwrap();
        folder_for(&d.join("made/deep"), them).unwrap();
        assert_eq!((owner("empty"), owner("roots"), owner("made"), owner("made/deep")), (65534, 0, 65534, 65534));
        // taken back by root: links go
        chown_tree(&d.join("theirs"), (0, 0), true).unwrap();
        assert!(!d.join("theirs/sub/way-out").exists() && owner("theirs/new") == 0);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
