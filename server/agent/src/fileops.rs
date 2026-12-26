//! The file manager's longer jobs: copying and moving items between folders, and unpacking archives. They run as
//! jobs, sending progress to the manager, and can be stopped.

use crate::files::Files;
use crate::own::{as_owner, maybe_as, owner_of, Ids};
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
/// `progress` gets the bytes copied since its last call. Read with the rights of whoever's folder it comes from, and
/// written with those of whoever's it goes to.
pub fn copy_tree(from: &Path, to: &Path, progress: &mut dyn FnMut(u64), stop: &AtomicBool) -> anyhow::Result<()> {
    let place = |p: &Path| p.parent().and_then(owner_of);
    copy_as(from, to, (place(from), place(to)), progress, stop)
}

/// Copies what's in a folder into one that's there already.
pub fn copy_into(from: &Path, to: &Path, who: (Option<Ids>, Option<Ids>), progress: &mut dyn FnMut(u64), stop: &AtomicBool) -> anyhow::Result<()> {
    let items: Vec<_> = maybe_as(who.0, || std::fs::read_dir(from)?.collect::<std::io::Result<Vec<_>>>())?;
    for e in items {
        copy_as(&e.path(), &to.join(e.file_name()), who, progress, stop)?;
    }
    Ok(())
}

/// `copy_tree`, reading and writing as these users.
pub fn copy_as(from: &Path, to: &Path, (reader, writer): (Option<Ids>, Option<Ids>), progress: &mut dyn FnMut(u64), stop: &AtomicBool) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = |m: &std::fs::Metadata| std::fs::Permissions::from_mode(m.permissions().mode() & 0o777);
    if stop.load(Ordering::Relaxed) {
        anyhow::bail!("stopped");
    }
    let md = maybe_as(reader, || std::fs::symlink_metadata(from))?;
    if md.file_type().is_symlink() {
        let target = maybe_as(reader, || std::fs::read_link(from))?;
        maybe_as(writer, || std::os::unix::fs::symlink(target, to))?;
    } else if md.is_dir() {
        maybe_as(writer, || std::fs::create_dir(to))?;
        let items: Vec<_> = maybe_as(reader, || std::fs::read_dir(from)?.collect::<std::io::Result<Vec<_>>>())?;
        for e in items {
            copy_as(&e.path(), &to.join(e.file_name()), (reader, writer), progress, stop)?;
        }
        maybe_as(writer, || std::fs::set_permissions(to, mode(&md)))?;
    } else if md.is_file() {
        let mut src = maybe_as(reader, || std::fs::File::open(from))?;
        let mut dst = maybe_as(writer, || std::fs::OpenOptions::new().write(true).create_new(true).open(to))?;
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            if stop.load(Ordering::Relaxed) {
                drop(dst);
                let _ = maybe_as(writer, || std::fs::remove_file(to));
                anyhow::bail!("stopped");
            }
            let n = src.read(&mut buf)?;
            if n == 0 {
                break;
            }
            dst.write_all(&buf[..n])?;
            progress(n as u64);
        }
        dst.set_permissions(mode(&md))?;
    }
    // (pipes and sockets are only good while their program runs: left out)
    Ok(())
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
    let dest = files.resolve_dir_to_write(dest_dir)?;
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
        } else {
            match crate::own::rename(&src, &to) {
                Ok(()) => {}
                Err(e) if crate::files::is_other_disk(&e) => {
                    rep.line(format!("Moving {name} to another disk"));
                    rep.total += tree_size(&src);
                    if let Err(e) = copy_tree(&src, &to, &mut |n| rep.add(n), stop) {
                        let _ = crate::files::remove_tree(&to);
                        return Err(e);
                    }
                    crate::files::remove_tree(&src)?;
                }
                Err(e) => anyhow::bail!("{name}: {e}"),
            }
        }
        out.push(files.shown(&to));
    }
    Ok(serde_json::json!({ "items": out }))
}

/// How many items a search gives at most.
const FOUND_MAX: usize = 500;

/// Whether a name (lowercase) is what was searched for (lowercase): it's in there, or with "*" it's the whole name.
fn name_fits(name: &str, query: &str) -> bool {
    if !query.contains('*') {
        return name.contains(query);
    }
    let parts: Vec<&str> = query.split('*').collect();
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    let Some(mut rest) = name.strip_prefix(first).and_then(|r| r.strip_suffix(last)) else { return false };
    parts[1..parts.len() - 1].iter().all(|p| match rest.find(p) {
        Some(i) => {
            rest = &rest[i + p.len()..];
            true
        }
        None => false,
    })
}

/// Everything under a folder whose name fits, the nearest first. Links are found but not followed, and the trash and
/// the kernel's own folders are left out (unless it starts in one).
pub fn search(files: &Files, path: &str, query: &str, stop: &AtomicBool) -> anyhow::Result<serde_json::Value> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        anyhow::bail!("search for what?");
    }
    let top = files.resolve(path, true)?;
    let not_files = ["/proc", "/sys", "/dev", "/run"].map(Path::new);
    let mut found = vec![];
    let mut truncated = false;
    let mut todo = std::collections::VecDeque::from([top.clone()]);
    'all: while let Some(dir) = todo.pop_front() {
        // (one that can't be read is passed over; the first one says why)
        let items = match std::fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) if dir == top => anyhow::bail!("{path}: {e}"),
            Err(_) => continue,
        };
        let mut items: Vec<_> = items.flatten().collect();
        items.sort_by_key(|e| e.file_name());
        for e in items {
            if stop.load(Ordering::Relaxed) {
                anyhow::bail!("stopped");
            }
            let at = e.path();
            if name_fits(&e.file_name().to_string_lossy().to_lowercase(), &query) {
                if found.len() == FOUND_MAX {
                    truncated = true;
                    break 'all;
                }
                if let Some(mut d) = crate::files::describe(&e) {
                    d.name = at.strip_prefix(&top).unwrap_or(&at).to_string_lossy().into();
                    found.push(d);
                }
            }
            if e.file_type().is_ok_and(|t| t.is_dir()) && e.file_name() != crate::files::TRASH && !not_files.contains(&at.as_path()) {
                todo.push_back(at);
            }
        }
    }
    Ok(serde_json::json!({ "path": files.shown(&top), "entries": found, "truncated": truncated }))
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

/// tar's option for how the archive is compressed (it can't tell by itself when it reads from its input).
fn tar_kind(name: &str) -> &'static [&'static str] {
    let n = name.to_lowercase();
    match () {
        _ if n.ends_with("gz") => &["-z"],
        _ if n.ends_with("xz") => &["-J"],
        _ if n.ends_with("bz2") || n.ends_with(".tbz") => &["-j"],
        _ => &[],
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
    let dest = files.resolve_dir_to_write(dest_dir)?;
    // unpacked with the rights of whoever's folder it goes to; the archive is opened here, as they may not reach it
    let whose = owner_of(&dest);
    let open = || as_owner(arc.parent().unwrap_or(Path::new("/")), || std::fs::File::open(&arc));
    let name = arc.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let kind = archive_kind(&name).ok_or_else(|| anyhow::anyhow!("{name} isn't a .zip or .tar archive"))?;
    let mut rep = Reporter { emit, done: 0, total: 0, last: Instant::now() };

    // the entries, checked before anything is written
    let (entries, sizes): (Vec<String>, u64) = match kind {
        ArchiveKind::Zip => {
            let mut z = zip::ZipArchive::new(open()?)?;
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
            let out = std::process::Command::new("tar").arg("-t").args(tar_kind(&name)).args(["-f", "-"]).stdin(open()?).output()?;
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
        maybe_as(whose, || std::fs::create_dir(&target))?;
    }
    rep.total = sizes.max(1);
    rep.line(format!("Unpacking {} items into {}", entries.len(), files.shown(&target)));

    match kind {
        ArchiveKind::Zip => {
            use std::os::unix::fs::PermissionsExt;
            let mut z = zip::ZipArchive::new(open()?)?;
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
                    maybe_as(whose, || std::fs::create_dir_all(&out))?;
                    continue;
                }
                let mut w = maybe_as(whose, || {
                    if let Some(p) = out.parent() {
                        std::fs::create_dir_all(p)?;
                    }
                    std::fs::File::create(&out)
                })?;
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
                    let _ = w.set_permissions(std::fs::Permissions::from_mode(m & 0o777));
                }
            }
        }
        ArchiveKind::Tar => {
            let mut cmd = std::process::Command::new("tar");
            if let Some((uid, gid)) = whose.filter(|_| crate::pty::is_root()) {
                std::os::unix::process::CommandExt::gid(std::os::unix::process::CommandExt::uid(&mut cmd, uid), gid);
            }
            let mut child = cmd
                .args(["-x", "-v"])
                .args(tar_kind(&name))
                .args(["-f", "-", "--no-same-owner"])
                .current_dir(&target)
                .stdin(open()?)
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
    fn searches_below_a_folder() {
        let d = std::env::temp_dir().join(format!("sat-search-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for p in ["srv/carbon/plugins", "srv/carbon/configs", "srv/.satellite-trash/1", "outside"] {
            std::fs::create_dir_all(d.join(p)).unwrap();
        }
        for p in ["srv/kits.txt", "srv/carbon/plugins/Kits.cs", "srv/carbon/configs/Kits.json", "srv/carbon/configs/Other.json", "srv/.satellite-trash/1/Kits.old", "outside/Kits.secret"] {
            std::fs::write(d.join(p), "x").unwrap();
        }
        std::os::unix::fs::symlink(d.join("outside"), d.join("srv/carbon/out")).unwrap();
        let f = files(&d);
        let go = AtomicBool::new(false);
        let names = |path: &str, q: &str| -> Vec<String> { search(&f, path, q, &go).unwrap()["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_string()).collect() };
        // any case, nearest first; not in the trash, nor through the link that leads out
        assert_eq!(names("/", " KITS "), ["kits.txt", "carbon/configs/Kits.json", "carbon/plugins/Kits.cs"]);
        assert_eq!(names("/", "*.json"), ["carbon/configs/Kits.json", "carbon/configs/Other.json"]);
        assert_eq!(names("carbon", "k*s.cs"), ["plugins/Kits.cs"]);
        assert_eq!(names("/", "out"), ["carbon/out"]);
        assert_eq!(names("/.satellite-trash", "kits"), ["1/Kits.old"]);
        assert!(names("/", "nothing").is_empty());
        assert!(search(&f, "/", "  ", &go).is_err() && search(&f, "/../outside", "kits", &go).is_err() && search(&f, "/carbon/out", "kits", &go).is_err());
        assert!(search(&f, "/", "kits", &AtomicBool::new(true)).is_err(), "it can be stopped");
        for n in 0..FOUND_MAX + 5 {
            std::fs::write(d.join(format!("srv/many-{n}")), "").unwrap();
        }
        let r = search(&f, "/", "many-", &go).unwrap();
        assert!(r["truncated"] == true && r["entries"].as_array().unwrap().len() == FOUND_MAX);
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
