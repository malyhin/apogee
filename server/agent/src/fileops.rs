//! The file manager's longer jobs: copying and moving items between folders, and unpacking archives. They run as
//! jobs, sending progress to the manager, and can be stopped.

use crate::files::{own_like_parent, Files};
use satellite_proto::JobEvent;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Bytes in a tree (links count as nothing; they're copied as links).
pub fn tree_size(p: &Path) -> u64 {
    let Ok(md) = std::fs::symlink_metadata(p) else { return 0 };
    if md.is_dir() {
        std::fs::read_dir(p).map(|rd| rd.flatten().map(|e| tree_size(&e.path())).sum()).unwrap_or(0)
    } else if md.is_file() {
        md.len()
    } else {
        0
    }
}

/// Copies a file, folder or link to `to` (which must not exist), keeping permissions; links stay links.
/// `progress` gets the bytes copied since its last call.
pub fn copy_tree(from: &Path, to: &Path, progress: &mut dyn FnMut(u64), stop: &AtomicBool) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if stop.load(Ordering::Relaxed) {
        anyhow::bail!("stopped");
    }
    let md = std::fs::symlink_metadata(from)?;
    if md.file_type().is_symlink() {
        std::os::unix::fs::symlink(std::fs::read_link(from)?, to)?;
    } else if md.is_dir() {
        std::fs::create_dir(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            copy_tree(&e.path(), &to.join(e.file_name()), progress, stop)?;
        }
        std::fs::set_permissions(to, std::fs::Permissions::from_mode(md.permissions().mode()))?;
    } else {
        let mut src = std::fs::File::open(from)?;
        let mut dst = std::fs::OpenOptions::new().write(true).create_new(true).open(to)?;
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            if stop.load(Ordering::Relaxed) {
                drop(dst);
                let _ = std::fs::remove_file(to);
                anyhow::bail!("stopped");
            }
            let n = src.read(&mut buf)?;
            if n == 0 {
                break;
            }
            dst.write_all(&buf[..n])?;
            progress(n as u64);
        }
        std::fs::set_permissions(to, std::fs::Permissions::from_mode(md.permissions().mode()))?;
    }
    Ok(())
}

/// Gives a whole tree to the owner of the folder it's in (when the agent runs as root).
pub fn own_tree_like_parent(p: &Path) {
    use std::os::unix::fs::MetadataExt;
    if !nix::unistd::geteuid().is_root() {
        return;
    }
    let Some(md) = p.parent().and_then(|d| std::fs::metadata(d).ok()) else { return };
    fn walk(p: &Path, uid: u32, gid: u32) {
        let _ = std::os::unix::fs::lchown(p, Some(uid), Some(gid));
        if std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()) {
            if let Ok(rd) = std::fs::read_dir(p) {
                for e in rd.flatten() {
                    walk(&e.path(), uid, gid);
                }
            }
        }
    }
    walk(p, md.uid(), md.gid());
}

/// "name copy", "name copy 2", … for copying into the folder the item is already in.
fn free_name(dir: &Path, name: &str, copy: bool) -> PathBuf {
    let first = dir.join(name);
    if std::fs::symlink_metadata(&first).is_err() {
        return first;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    let word = if copy { "copy" } else { "moved" };
    for n in 1.. {
        let candidate = if n == 1 { format!("{stem} {word}{ext}") } else { format!("{stem} {word} {n}{ext}") };
        let p = dir.join(candidate);
        if std::fs::symlink_metadata(&p).is_err() {
            return p;
        }
    }
    unreachable!()
}

/// Reports progress at most a few times a second.
struct Reporter<'a> {
    emit: &'a (dyn Fn(JobEvent) + Send + Sync),
    done: u64,
    total: u64,
    last: Instant,
}

impl Reporter<'_> {
    fn add(&mut self, n: u64) {
        self.done += n;
        if self.last.elapsed() > Duration::from_millis(300) {
            self.last = Instant::now();
            (self.emit)(JobEvent { progress: Some(if self.total == 0 { 1.0 } else { self.done as f32 / self.total as f32 }), ..Default::default() });
        }
    }
    fn line(&self, l: String) {
        (self.emit)(JobEvent { line: Some(l), ..Default::default() });
    }
}

/// Copies or moves items into `dest_dir`. Moving within one disk is a rename; across disks it's a copy, then
/// the original is removed.
pub fn transfer(files: &Files, paths: &[String], dest_dir: &str, copy: bool, emit: &(dyn Fn(JobEvent) + Send + Sync), stop: &AtomicBool) -> anyhow::Result<serde_json::Value> {
    let dest = files.resolve(dest_dir, true)?;
    if !dest.is_dir() {
        anyhow::bail!("{dest_dir} isn't a folder");
    }
    let mut items = vec![];
    for p in paths {
        let src = files.resolve_item(p)?;
        if dest.starts_with(&src) {
            anyhow::bail!("a folder can't go inside itself");
        }
        items.push(src);
    }
    let total = if copy { items.iter().map(|p| tree_size(p)).sum() } else { 0 };
    let mut rep = Reporter { emit, done: 0, total, last: Instant::now() };
    let mut out = vec![];
    for src in items {
        let name = src.file_name().ok_or_else(|| anyhow::anyhow!("bad path"))?.to_string_lossy().to_string();
        let same_dir = src.parent() == Some(dest.as_path());
        if !copy && same_dir {
            continue; // moving into the folder it's already in
        }
        let to = if copy { free_name(&dest, &name, true) } else { dest.join(&name) };
        if !copy && std::fs::symlink_metadata(&to).is_ok() {
            anyhow::bail!("{name} already exists in {}", files.shown(&dest));
        }
        if copy {
            rep.line(format!("Copying {name}"));
            if let Err(e) = copy_tree(&src, &to, &mut |n| rep.add(n), stop) {
                let _ = crate::files::remove_tree(&to);
                return Err(e);
            }
            own_tree_like_parent(&to);
        } else {
            match std::fs::rename(&src, &to) {
                Ok(()) => {}
                Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
                    rep.line(format!("Moving {name} to another disk"));
                    rep.total += tree_size(&src);
                    if let Err(e) = copy_tree(&src, &to, &mut |n| rep.add(n), stop) {
                        let _ = crate::files::remove_tree(&to);
                        return Err(e);
                    }
                    own_tree_like_parent(&to);
                    crate::files::remove_tree(&src)?;
                }
                Err(e) => anyhow::bail!("{name}: {e}"),
            }
        }
        out.push(files.shown(&to));
    }
    Ok(serde_json::json!({ "items": out }))
}

/// What kind of archive a file name says it is.
#[derive(Debug, PartialEq)]
pub enum ArchiveKind {
    Zip,
    Tar,
}

pub fn archive_kind(name: &str) -> Option<ArchiveKind> {
    let n = name.to_lowercase();
    if n.ends_with(".zip") {
        Some(ArchiveKind::Zip)
    } else if [".tar", ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.bz2", ".tbz2", ".tbz"].iter().any(|e| n.ends_with(e)) {
        Some(ArchiveKind::Tar)
    } else {
        None
    }
}

/// The archive's name without its extension: "maps.tar.gz" → "maps".
fn stem(name: &str) -> String {
    let n = name.to_lowercase();
    for e in [".tar.gz", ".tar.xz", ".tar.bz2", ".tgz", ".txz", ".tbz2", ".tbz", ".tar", ".zip"] {
        if n.ends_with(e) {
            return name[..name.len() - e.len()].to_string();
        }
    }
    name.to_string()
}

/// An entry name is safe if it stays inside the folder it's unpacked into.
fn safe_entry(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('/') && !name.split('/').any(|c| c == "..")
}

/// Unpacks into `dest_dir`: an archive holding one top folder unpacks as that folder; anything else goes into a
/// new folder named after the archive, so it never spills loose files. Returns the folder it made.
pub fn extract(files: &Files, archive: &str, dest_dir: &str, emit: &(dyn Fn(JobEvent) + Send + Sync), stop: &AtomicBool) -> anyhow::Result<serde_json::Value> {
    let arc = files.resolve(archive, true)?;
    let dest = files.resolve(dest_dir, true)?;
    let name = arc.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let kind = archive_kind(&name).ok_or_else(|| anyhow::anyhow!("{name} isn't a .zip or .tar archive"))?;
    let mut rep = Reporter { emit, done: 0, total: 0, last: Instant::now() };

    // the entries, checked before anything is written
    let (entries, sizes): (Vec<String>, u64) = match kind {
        ArchiveKind::Zip => {
            let mut z = zip::ZipArchive::new(std::fs::File::open(&arc)?)?;
            let mut v = vec![];
            let mut total = 0;
            for i in 0..z.len() {
                let f = z.by_index(i)?;
                total += f.size();
                v.push(f.name()?.to_string());
            }
            (v, total)
        }
        ArchiveKind::Tar => {
            let out = std::process::Command::new("tar").arg("-tf").arg(&arc).output()?;
            if !out.status.success() {
                anyhow::bail!("not a readable archive: {}", String::from_utf8_lossy(&out.stderr).trim());
            }
            (String::from_utf8_lossy(&out.stdout).lines().map(|l| l.trim_start_matches("./").to_string()).filter(|l| !l.is_empty()).collect(), 0)
        }
    };
    if entries.is_empty() {
        anyhow::bail!("the archive is empty");
    }
    if let Some(bad) = entries.iter().find(|e| !safe_entry(e)) {
        anyhow::bail!("the archive has an unsafe path ({bad}); not unpacking it");
    }
    let tops: std::collections::BTreeSet<&str> = entries.iter().map(|e| e.split('/').next().unwrap_or("")).collect();
    let single_top = tops.len() == 1 && entries.iter().any(|e| e.contains('/'));
    let top_name = tops.iter().next().copied().unwrap_or("");
    let target = if single_top && std::fs::symlink_metadata(dest.join(top_name)).is_err() { dest.clone() } else { free_name(&dest, &stem(&name), true) };
    if target != dest {
        std::fs::create_dir(&target)?;
        own_like_parent(&target);
    }
    rep.total = sizes.max(1);
    rep.line(format!("Unpacking {} items into {}", entries.len(), files.shown(&target)));

    match kind {
        ArchiveKind::Zip => {
            use std::os::unix::fs::PermissionsExt;
            let mut z = zip::ZipArchive::new(std::fs::File::open(&arc)?)?;
            for i in 0..z.len() {
                if stop.load(Ordering::Relaxed) {
                    anyhow::bail!("stopped");
                }
                let mut f = z.by_index(i)?;
                let Some(rel) = f.enclosed_name() else { anyhow::bail!("unsafe path in the archive: {}", f.name().unwrap_or_default()) };
                let out = target.join(rel);
                // links in a zip are skipped: they could point anywhere
                if f.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
                    continue;
                }
                if f.is_dir() {
                    std::fs::create_dir_all(&out)?;
                    continue;
                }
                if let Some(p) = out.parent() {
                    std::fs::create_dir_all(p)?;
                }
                let mut w = std::fs::File::create(&out)?;
                let mut buf = vec![0u8; 256 * 1024];
                loop {
                    let n = f.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    w.write_all(&buf[..n])?;
                    rep.add(n as u64);
                }
                if let Some(m) = f.unix_mode() {
                    let _ = std::fs::set_permissions(&out, std::fs::Permissions::from_mode(m & 0o777));
                }
            }
        }
        ArchiveKind::Tar => {
            let mut child = std::process::Command::new("tar")
                .arg("-xvf")
                .arg(&arc)
                .arg("-C")
                .arg(&target)
                .arg("--no-same-owner")
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()?;
            let total = entries.len() as f32;
            let mut n = 0f32;
            let mut last = Instant::now();
            let out = child.stdout.take().unwrap();
            for _ in std::io::BufRead::lines(std::io::BufReader::new(out)) {
                n += 1.0;
                if stop.load(Ordering::Relaxed) {
                    let _ = child.kill();
                    anyhow::bail!("stopped");
                }
                if last.elapsed() > Duration::from_millis(300) {
                    last = Instant::now();
                    emit(JobEvent { progress: Some(n / total), ..Default::default() });
                }
            }
            let st = child.wait_with_output()?;
            if !st.status.success() {
                anyhow::bail!("unpacking failed: {}", String::from_utf8_lossy(&st.stderr).lines().last().unwrap_or(""));
            }
        }
    }
    // everything belongs to whoever owns the folder it was unpacked into
    if target == dest {
        own_tree_like_parent(&dest.join(top_name));
    } else {
        own_tree_like_parent(&target);
    }
    let made = if target == dest { dest.join(top_name) } else { target };
    Ok(serde_json::json!({ "dir": files.shown(&made) }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use satellite_proto::Mode;

    fn files(d: &Path) -> Files {
        Files { mode: Mode::Server, root: d.join("srv"), trash_fallback: d.join("trash") }
    }

    #[test]
    fn copies_and_moves() {
        let d = std::env::temp_dir().join(format!("sat-ops-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("srv/a/sub")).unwrap();
        std::fs::create_dir_all(d.join("srv/b")).unwrap();
        std::fs::write(d.join("srv/a/sub/f.txt"), "hello").unwrap();
        std::os::unix::fs::symlink("f.txt", d.join("srv/a/sub/link")).unwrap();
        let f = files(&d);
        let stop = AtomicBool::new(false);
        let emit = |_e: JobEvent| {};
        // copy a folder elsewhere, then into its own folder (gets "copy" names)
        transfer(&f, &["a".into()], "b", true, &emit, &stop).unwrap();
        assert_eq!(std::fs::read_to_string(d.join("srv/b/a/sub/f.txt")).unwrap(), "hello");
        assert!(std::fs::symlink_metadata(d.join("srv/b/a/sub/link")).unwrap().file_type().is_symlink());
        transfer(&f, &["a/sub/f.txt".into()], "a/sub", true, &emit, &stop).unwrap();
        assert!(d.join("srv/a/sub/f copy.txt").exists());
        transfer(&f, &["a/sub/f.txt".into()], "a/sub", true, &emit, &stop).unwrap();
        assert!(d.join("srv/a/sub/f copy 2.txt").exists());
        // move, no overwriting, not into itself
        transfer(&f, &["a/sub/f.txt".into()], "a", false, &emit, &stop).unwrap();
        assert!(d.join("srv/a/f.txt").exists() && !d.join("srv/a/sub/f.txt").exists());
        std::fs::write(d.join("srv/b/f.txt"), "other").unwrap();
        assert!(transfer(&f, &["a/f.txt".into()], "b", false, &emit, &stop).is_err());
        assert!(transfer(&f, &["a".into()], "a/sub", false, &emit, &stop).is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn unpacks_zips_and_tars_safely() {
        let d = std::env::temp_dir().join(format!("sat-unpack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("srv")).unwrap();
        let f = files(&d);
        let stop = AtomicBool::new(false);
        let emit = |_e: JobEvent| {};
        // loose files go into a folder named after the archive
        {
            let mut z = zip::ZipWriter::new(std::fs::File::create(d.join("srv/mods.zip")).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            z.start_file("a.cs", o).unwrap();
            z.write_all(b"class A {}").unwrap();
            z.start_file("cfg/b.json", o).unwrap();
            z.write_all(b"{}").unwrap();
            z.finish().unwrap();
        }
        let r = extract(&f, "mods.zip", "/", &emit, &stop).unwrap();
        assert_eq!(r["dir"], "/mods");
        assert_eq!(std::fs::read_to_string(d.join("srv/mods/a.cs")).unwrap(), "class A {}");
        // again: a new folder, nothing overwritten
        assert_eq!(extract(&f, "mods.zip", "/", &emit, &stop).unwrap()["dir"], "/mods copy");
        // a path that climbs out is refused
        {
            let mut z = zip::ZipWriter::new(std::fs::File::create(d.join("srv/evil.zip")).unwrap());
            z.start_file("../../evil.txt", zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(b"x").unwrap();
            z.finish().unwrap();
        }
        assert!(extract(&f, "evil.zip", "/", &emit, &stop).is_err());
        assert!(!d.join("evil.txt").exists());
        // a tar.gz with one top folder unpacks as that folder
        std::fs::create_dir_all(d.join("pack/maps")).unwrap();
        std::fs::write(d.join("pack/maps/m.map"), "map").unwrap();
        assert!(std::process::Command::new("tar").arg("-czf").arg(d.join("srv/maps.tar.gz")).arg("-C").arg(d.join("pack")).arg("maps").status().unwrap().success());
        assert_eq!(extract(&f, "maps.tar.gz", "/", &emit, &stop).unwrap()["dir"], "/maps");
        assert_eq!(std::fs::read_to_string(d.join("srv/maps/m.map")).unwrap(), "map");
        assert!(extract(&f, "maps.tar.gz", "/nope", &emit, &stop).is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
