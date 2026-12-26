//! File access. Server mode: everything is confined to the server's folder (paths are resolved, symlinks
//! included, and must stay inside it). Full mode: any absolute path.

use satellite_proto::{DirEntry, Mode};
use std::path::{Component, Path, PathBuf};

pub const MAX_TEXT: u64 = 3 * 1024 * 1024;
/// The name of the trash folders the file manager deletes into.
pub const TRASH: &str = ".satellite-trash";

pub struct Files {
    pub mode: Mode,
    /// Server mode: the only folder reachable. Full mode: where relative paths start.
    pub root: PathBuf,
    /// Full mode: the trash for things outside any home or server folder (in the agent's state folder).
    pub trash_fallback: PathBuf,
}

/// Modification time in milliseconds, for spotting changes between reading and saving a file.
pub fn mtime_ms(md: &std::fs::Metadata) -> u64 {
    md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub(crate) fn lexical_clean(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

impl Files {
    /// Turns a path from the manager into a real path, refusing anything outside what this mode allows.
    /// `must_exist`: false for a file about to be created (its folder must exist).
    pub fn resolve(&self, path: &str, must_exist: bool) -> anyhow::Result<PathBuf> {
        let p = Path::new(path);
        let joined = if p.is_absolute() {
            match self.mode {
                Mode::Full => p.to_path_buf(),
                // In server mode "/" means the server folder.
                Mode::Server => self.root.join(p.strip_prefix("/").unwrap_or(p)),
            }
        } else {
            self.root.join(p)
        };
        let joined = lexical_clean(&joined);
        let real = if must_exist || joined.exists() {
            joined.canonicalize().map_err(|e| anyhow::anyhow!("{}: {e}", display(path)))?
        } else {
            let parent = joined.parent().ok_or_else(|| anyhow::anyhow!("bad path"))?;
            let name = joined.file_name().ok_or_else(|| anyhow::anyhow!("bad path"))?;
            parent.canonicalize().map_err(|e| anyhow::anyhow!("{}: {e}", display(path)))?.join(name)
        };
        if self.mode == Mode::Server {
            let root = self.root.canonicalize()?;
            if !real.starts_with(&root) {
                anyhow::bail!("outside the server folder (this device is in server-only mode)");
            }
        }
        Ok(real)
    }

    /// `resolve`, for a file or folder about to be changed or made. In full mode the agent is root, and a plugin can put
    /// a link in its server's folder: one that leads out of its owner's place isn't followed for writing.
    pub fn resolve_to_write(&self, path: &str, must_exist: bool) -> anyhow::Result<PathBuf> {
        let real = self.resolve(path, must_exist)?;
        self.refuse_led_away(path, &real, real.parent().unwrap_or(&real))?;
        Ok(real)
    }

    /// `resolve_to_write`, for a folder something goes into.
    pub fn resolve_dir_to_write(&self, path: &str) -> anyhow::Result<PathBuf> {
        let real = self.resolve(path, true)?;
        if !real.is_dir() {
            anyhow::bail!("{} isn't a folder", display(path));
        }
        self.refuse_led_away(path, &real, &real)?;
        Ok(real)
    }

    /// `dir`: the folder that would be written in.
    fn refuse_led_away(&self, path: &str, real: &Path, dir: &Path) -> anyhow::Result<()> {
        if self.mode != Mode::Full || !crate::pty::is_root() {
            return Ok(());
        }
        let p = Path::new(path);
        let joined = lexical_clean(&if p.is_absolute() { p.to_path_buf() } else { self.root.join(p) });
        let place = crate::own::owner_of(dir).map(|x| x.0);
        let mut at = PathBuf::from("/");
        for c in joined.components().skip(1) {
            let next = at.join(c.as_os_str());
            if std::fs::symlink_metadata(&next).is_ok_and(|m| m.file_type().is_symlink()) {
                let whose = crate::own::owner_of(&at).map(|x| x.0);
                if whose.is_some() && whose != place {
                    anyhow::bail!("{} is a link to somewhere else on the device ({}): open that place itself to change it", next.display(), real.display());
                }
            }
            at = next.canonicalize().unwrap_or(next);
        }
        Ok(())
    }

    /// The path as the manager should show it: relative to the server folder in server mode.
    pub fn shown(&self, real: &Path) -> String {
        match self.mode {
            Mode::Full => real.to_string_lossy().into(),
            Mode::Server => {
                let root = self.root.canonicalize().unwrap_or(self.root.clone());
                format!("/{}", real.strip_prefix(&root).unwrap_or(real).to_string_lossy())
            }
        }
    }

    pub fn list(&self, path: &str) -> anyhow::Result<serde_json::Value> {
        let dir = self.resolve(path, true)?;
        let mut v: Vec<DirEntry> = vec![];
        for e in std::fs::read_dir(&dir)? {
            let Ok(e) = e else { continue };
            let md = match e.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            use std::os::unix::fs::PermissionsExt;
            let is_link = e.file_type().map(|t| t.is_symlink()).unwrap_or(false);
            // a link: describe what it points to (a broken link shows as the link itself)
            let md = if is_link { std::fs::metadata(e.path()).unwrap_or(md) } else { md };
            v.push(DirEntry {
                name: e.file_name().to_string_lossy().into(),
                is_dir: md.is_dir(),
                size: md.len(),
                modified_unix: md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0),
                mode: md.permissions().mode() & 0o7777,
                is_link,
            });
        }
        v.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        // where things deleted from this folder go, so the manager can open that trash
        Ok(serde_json::json!({ "path": self.shown(&dir), "entries": v, "trash": self.shown(&self.trash_dir_for(&dir.join("x"))) }))
    }

    pub fn read_text(&self, path: &str) -> anyhow::Result<serde_json::Value> {
        let f = self.resolve(path, true)?;
        let md = std::fs::metadata(&f)?;
        if md.len() > MAX_TEXT {
            anyhow::bail!("too large to edit here ({} bytes)", md.len());
        }
        if md.is_dir() {
            anyhow::bail!("that's a folder");
        }
        let bytes = std::fs::read(&f)?;
        if bytes.iter().take(8000).any(|&b| b == 0) {
            anyhow::bail!("not a text file");
        }
        let text = String::from_utf8(bytes).map_err(|_| anyhow::anyhow!("not a text file (or not UTF-8)"))?;
        Ok(serde_json::json!({ "path": self.shown(&f), "text": text, "mtime_ms": mtime_ms(&md), "size": md.len() }))
    }

    pub fn write_text(&self, path: &str, text: &str, expect_mtime_ms: Option<u64>) -> anyhow::Result<serde_json::Value> {
        if text.len() as u64 > MAX_TEXT {
            anyhow::bail!("too large");
        }
        let f = self.resolve_to_write(path, false)?;
        if let Some(want) = expect_mtime_ms {
            match std::fs::metadata(&f) {
                Ok(md) if mtime_ms(&md) != want => anyhow::bail!("changed on the device since you opened it"),
                Err(_) => anyhow::bail!("it was deleted on the device since you opened it"),
                _ => {}
            }
        }
        let dir = f.parent().ok_or_else(|| anyhow::anyhow!("bad path"))?;
        // written beside it under a name nobody can guess, then put in its place; in a user's folder, as that user
        let tmp = f.with_file_name(crate::own::part_name(&f.file_name().unwrap_or_default().to_string_lossy()));
        crate::own::as_owner(dir, || -> std::io::Result<()> {
            use std::os::unix::fs::{fchown, MetadataExt, PermissionsExt};
            let r = (|| {
                let mut new = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
                std::io::Write::write_all(&mut new, text.as_bytes())?;
                // keep the original's permissions and (where that's possible) its owner
                if let Ok(md) = std::fs::metadata(&f) {
                    let _ = fchown(&new, Some(md.uid()), Some(md.gid()));
                    new.set_permissions(std::fs::Permissions::from_mode(md.permissions().mode() & 0o777))?;
                }
                std::fs::rename(&tmp, &f)
            })();
            if r.is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
            r
        })
        .map_err(|e| anyhow::anyhow!("{}: {e}", display(path)))?;
        let m = std::fs::metadata(&f).map(|m| mtime_ms(&m)).unwrap_or(0);
        Ok(serde_json::json!({ "path": self.shown(&f), "bytes": text.len(), "mtime_ms": m }))
    }

    /// Creates the folder (and any missing parents), owned like the folder they're in.
    pub fn make_dir(&self, path: &str) -> anyhow::Result<serde_json::Value> {
        let p = self.resolve_new_tree(path)?;
        let there = p.ancestors().find(|a| a.exists()).unwrap_or(Path::new("/"));
        self.refuse_led_away(path, &p, there)?;
        crate::own::as_owner(there, || std::fs::create_dir_all(&p)).map_err(|e| anyhow::anyhow!("{}: {e}", display(path)))?;
        Ok(serde_json::json!({ "path": self.shown(&p) }))
    }

    /// Like `resolve`, for a path whose folders may not exist yet: the nearest existing ancestor is resolved and
    /// checked, so a new tree can't be made outside what this mode allows.
    pub(crate) fn resolve_new_tree(&self, path: &str) -> anyhow::Result<PathBuf> {
        let p = Path::new(path);
        let joined = if p.is_absolute() {
            match self.mode {
                Mode::Full => p.to_path_buf(),
                Mode::Server => self.root.join(p.strip_prefix("/").unwrap_or(p)),
            }
        } else {
            self.root.join(p)
        };
        let joined = lexical_clean(&joined);
        let mut base = joined.as_path();
        let mut rest = vec![];
        while !base.exists() {
            rest.push(base.file_name().ok_or_else(|| anyhow::anyhow!("bad path"))?.to_owned());
            base = base.parent().ok_or_else(|| anyhow::anyhow!("bad path"))?;
        }
        let mut real = base.canonicalize()?;
        if self.mode == Mode::Server && !real.starts_with(self.root.canonicalize()?) {
            anyhow::bail!("outside the server folder (this device is in server-only mode)");
        }
        for r in rest.iter().rev() {
            real.push(r);
        }
        Ok(real)
    }

    /// Where a new folder would go (its real path): nothing can be there yet.
    pub fn free_dir(&self, path: &str) -> anyhow::Result<PathBuf> {
        let p = self.resolve_new_tree(path)?;
        if std::fs::symlink_metadata(&p).is_ok() {
            anyhow::bail!("{} already exists: choose another folder", self.shown(&p));
        }
        Ok(p)
    }

    /// A new folder (with any missing parents) for an instance: it must not exist yet. Returns its real path.
    pub fn new_dir(&self, path: &str) -> anyhow::Result<PathBuf> {
        let p = self.free_dir(path)?;
        self.make_dir(&self.shown(&p))?;
        Ok(p)
    }

    pub fn create_file(&self, path: &str) -> anyhow::Result<serde_json::Value> {
        let p = self.resolve_to_write(path, false)?;
        let dir = p.parent().ok_or_else(|| anyhow::anyhow!("bad path"))?;
        crate::own::as_owner(dir, || std::fs::OpenOptions::new().write(true).create_new(true).open(&p)).map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => anyhow::anyhow!("{} already exists", display(path)),
            _ => anyhow::anyhow!("{}: {e}", display(path)),
        })?;
        Ok(serde_json::json!({ "path": self.shown(&p) }))
    }

    /// The item itself, not what a link points to: renaming or deleting a link acts on the link.
    pub fn resolve_item(&self, path: &str) -> anyhow::Result<PathBuf> {
        let p = Path::new(path);
        let joined = lexical_clean(&match (p.is_absolute(), self.mode) {
            (true, Mode::Full) => p.to_path_buf(),
            (true, Mode::Server) => self.root.join(p.strip_prefix("/").unwrap_or(p)),
            (false, _) => self.root.join(p),
        });
        // only the way there is resolved: the last name can be a link, and stays one
        let p = match (joined.parent(), joined.file_name()) {
            (Some(dir), Some(name)) => dir.canonicalize().map_err(|e| anyhow::anyhow!("{}: {e}", display(path)))?.join(name),
            _ => joined,
        };
        if self.mode == Mode::Server && !p.starts_with(self.root.canonicalize()?) {
            anyhow::bail!("outside the server folder (this device is in server-only mode)");
        }
        if std::fs::symlink_metadata(&p).is_err() {
            anyhow::bail!("{}: no such file or folder", display(path));
        }
        Ok(p)
    }

    pub fn rename(&self, from: &str, to: &str) -> anyhow::Result<serde_json::Value> {
        let a = self.resolve_item(from)?;
        let b = self.resolve_to_write(to, false)?;
        if std::fs::symlink_metadata(&b).is_ok() {
            anyhow::bail!("{} already exists", display(to));
        }
        if b.starts_with(&a) && a != b {
            anyhow::bail!("a folder can't go inside itself");
        }
        self.refuse_root(&a)?;
        crate::own::rename(&a, &b)?;
        Ok(serde_json::json!({ "path": self.shown(&b) }))
    }

    /// The server folder itself and the system root can't be moved or deleted from the manager.
    fn refuse_root(&self, p: &Path) -> anyhow::Result<()> {
        let root = self.root.canonicalize().unwrap_or(self.root.clone());
        if p == Path::new("/") || (self.mode == Mode::Server && p == root) {
            anyhow::bail!("that folder can't be moved or deleted from here");
        }
        Ok(())
    }

    /// Where something deleted from `p` goes: a trash folder near it (same disk, so moving is instant), in the
    /// server folder, a home folder, or else the agent's own.
    pub fn trash_dir_for(&self, p: &Path) -> PathBuf {
        let root = self.root.canonicalize().unwrap_or(self.root.clone());
        if self.mode == Mode::Server || (root != Path::new("/") && p.starts_with(&root)) {
            return root.join(TRASH);
        }
        let mut comps = p.components();
        let first = comps.nth(1).map(|c| c.as_os_str().to_string_lossy().to_string());
        match first.as_deref() {
            Some("home") => {
                if let Some(user) = comps.next() {
                    let home = Path::new("/home").join(user.as_os_str());
                    if p != home {
                        return home.join(TRASH);
                    }
                }
            }
            Some("root") if p != Path::new("/root") => return PathBuf::from("/root").join(TRASH),
            _ => {}
        }
        self.trash_fallback.clone()
    }

    /// Moves items to the trash. Returns [{from, to}] as the manager shows paths, so it can undo.
    pub fn trash(&self, paths: &[String]) -> anyhow::Result<serde_json::Value> {
        let stamp = crate::state::now();
        let mut done = vec![];
        for path in paths {
            let p = self.resolve_item(path)?;
            self.refuse_root(&p)?;
            if p.components().any(|c| c.as_os_str() == TRASH) {
                anyhow::bail!("{} is already in the trash: delete it for good instead", display(path));
            }
            let trash = self.trash_dir_for(&p);
            if p == trash || trash.starts_with(&p) {
                anyhow::bail!("{} holds the trash itself", display(path));
            }
            let bin = trash.join(stamp.to_string());
            let there = bin.ancestors().find(|a| a.exists()).unwrap_or(Path::new("/")).canonicalize()?;
            crate::own::as_owner(&there, || std::fs::create_dir_all(&bin)).map_err(|e| anyhow::anyhow!("couldn't make the trash folder {}: {e}", trash.display()))?;
            let bin = bin.canonicalize()?;
            let name = p.file_name().ok_or_else(|| anyhow::anyhow!("bad path"))?;
            let mut to = bin.join(name);
            let mut n = 2;
            while std::fs::symlink_metadata(&to).is_ok() {
                to = bin.join(format!("{} ({n})", name.to_string_lossy()));
                n += 1;
            }
            match crate::own::rename(&p, &to) {
                Ok(()) => {}
                // another disk: copy, then remove the original
                Err(e) if is_other_disk(&e) => {
                    crate::fileops::copy_tree(&p, &to, &mut |_| {}, &std::sync::atomic::AtomicBool::new(false))?;
                    remove_tree(&p)?;
                }
                Err(e) => anyhow::bail!("{}: {e}", display(path)),
            }
            done.push(serde_json::json!({ "from": self.shown(&p), "to": self.shown(&to) }));
        }
        Ok(serde_json::json!({ "items": done }))
    }

    pub fn delete_forever(&self, paths: &[String]) -> anyhow::Result<serde_json::Value> {
        let mut n = 0;
        for path in paths {
            let p = self.resolve_item(path)?;
            let in_trash = p.parent().is_some_and(|d| d.components().any(|c| c.as_os_str() == TRASH));
            if !in_trash {
                anyhow::bail!("only items in the trash can be deleted for good: move {} to the trash first", display(path));
            }
            remove_tree(&p)?;
            n += 1;
        }
        Ok(serde_json::json!({ "deleted": n }))
    }
}

/// Whether a rename failed because the two places are on different disks.
pub fn is_other_disk(e: &anyhow::Error) -> bool {
    e.downcast_ref::<std::io::Error>().is_some_and(|e| e.raw_os_error() == Some(libc::EXDEV))
}

/// Removes an item and all that's in it, with the rights of whoever's folder it's in.
pub fn remove_tree(p: &Path) -> anyhow::Result<()> {
    crate::own::as_owner(p.parent().unwrap_or(Path::new("/")), || {
        let md = std::fs::symlink_metadata(p)?;
        if md.is_dir() {
            std::fs::remove_dir_all(p)?;
        } else {
            std::fs::remove_file(p)?;
        }
        Ok(())
    })
}

fn display(p: &str) -> String {
    p.chars().take(200).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_mode_stays_inside() {
        let d = std::env::temp_dir().join(format!("sat-files-{}", std::process::id()));
        std::fs::create_dir_all(d.join("srv/cfg")).unwrap();
        std::fs::write(d.join("secret"), "x").unwrap();
        std::os::unix::fs::symlink(d.join("secret"), d.join("srv/link")).unwrap();
        let f = Files { mode: Mode::Server, root: d.join("srv"), trash_fallback: d.join("state/trash") };
        assert!(f.resolve("/cfg", true).is_ok());
        assert!(f.resolve("cfg/../..", true).is_err());
        assert!(f.resolve("../secret", true).is_err());
        assert!(f.resolve("/link", true).is_err(), "symlink out of the folder");
        assert!(f.resolve("/etc/passwd", true).is_err());
        assert_eq!(f.shown(&f.resolve("/cfg", true).unwrap()), "/cfg");
        f.write_text("/cfg/new.txt", "hello", None).unwrap();
        assert_eq!(f.read_text("cfg/new.txt").unwrap()["text"], "hello");
        let full = Files { mode: Mode::Full, root: d.join("srv"), trash_fallback: d.join("state/trash") };
        assert!(full.resolve(d.join("secret").to_str().unwrap(), true).is_ok());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn editing_spots_changes_and_trash_undoes() {
        let d = std::env::temp_dir().join(format!("sat-files2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("srv")).unwrap();
        let f = Files { mode: Mode::Server, root: d.join("srv"), trash_fallback: d.join("state/trash") };
        // a stale save is refused
        f.write_text("a.txt", "one", None).unwrap();
        let m = f.read_text("a.txt").unwrap()["mtime_ms"].as_u64().unwrap();
        let saved = f.write_text("a.txt", "two", Some(m)).unwrap()["mtime_ms"].as_u64().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(d.join("srv/a.txt"), "changed by the server").unwrap();
        assert!(f.write_text("a.txt", "three", Some(saved)).is_err());
        // binary files aren't opened as text
        std::fs::write(d.join("srv/b.bin"), [0u8, 1, 2]).unwrap();
        assert!(f.read_text("b.bin").is_err());
        // new file, nested folders, rename
        f.make_dir("x/y/z").unwrap();
        assert!(d.join("srv/x/y/z").is_dir());
        assert!(f.make_dir("../../escape/here").is_err());
        f.create_file("x/new.cfg").unwrap();
        assert!(f.create_file("x/new.cfg").is_err());
        f.rename("x/new.cfg", "x/y/renamed.cfg").unwrap();
        assert!(f.rename("x", "x/y/inside").is_err());
        assert!(f.rename("/", "elsewhere").is_err());
        // trash, undo by renaming back, delete for good only from the trash
        let r = f.trash(&["x/y/renamed.cfg".into()]).unwrap();
        let item = &r["items"][0];
        assert!(item["to"].as_str().unwrap().starts_with("/.satellite-trash/"));
        assert!(!d.join("srv/x/y/renamed.cfg").exists());
        assert!(f.delete_forever(&["x".into()]).is_err());
        f.rename(item["to"].as_str().unwrap(), item["from"].as_str().unwrap()).unwrap();
        assert!(d.join("srv/x/y/renamed.cfg").exists());
        // a link is moved and deleted itself, not what it leads to
        std::fs::create_dir_all(d.join("outside")).unwrap();
        std::os::unix::fs::symlink(d.join("outside"), d.join("srv/link")).unwrap();
        f.rename("link", "link2").unwrap();
        assert!(d.join("outside").is_dir() && std::fs::symlink_metadata(d.join("srv/link2")).unwrap().file_type().is_symlink());
        let r = f.trash(&["link2".into()]).unwrap();
        f.delete_forever(&[r["items"][0]["to"].as_str().unwrap().to_string()]).unwrap();
        assert!(d.join("outside").is_dir());
        // a link waiting under a name the agent is about to write isn't written through
        std::fs::write(d.join("victim"), "untouched").unwrap();
        std::os::unix::fs::symlink(d.join("victim"), d.join("srv/.a.txt.satellite-tmp")).unwrap();
        f.write_text("a.txt", "new", None).unwrap();
        assert_eq!(std::fs::read_to_string(d.join("victim")).unwrap(), "untouched");
        let r = f.trash(&["x".into()]).unwrap();
        f.delete_forever(&[r["items"][0]["to"].as_str().unwrap().to_string()]).unwrap();
        assert!(!d.join("srv/x").exists());
        assert!(f.trash(&["/".into()]).is_err());
        // full mode: things in a home go to that home's trash
        let full = Files { mode: Mode::Full, root: "/".into(), trash_fallback: d.join("state/trash") };
        assert_eq!(full.trash_dir_for(Path::new("/home/mike/rust/server.env")), Path::new("/home/mike/.satellite-trash"));
        assert_eq!(full.trash_dir_for(Path::new("/opt/thing")), d.join("state/trash"));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
