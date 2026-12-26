//! Updates of the app itself: from the same GitHub releases as the agent's, signed with the same release key
//! (server/keys/update.pub, built in).
//!
//! The new Apogee.exe is written next to the running one once its signature is good, and asked for its version: it
//! has to run on this PC and be newer. For the restart the running .exe is renamed (Windows allows that, but not
//! replacing it) and the new one takes its name, so shortcuts and pins keep working. The old process then waits,
//! without a window, until the new one says its window is up; if it doesn't, the old .exe goes back and opens again.
//!
//! Going back to an earlier release works the same way, when asked for by its version, and not further back than
//! OLDEST.
//!
//! The signature covers the file's name and SHA-256, as for the agent (see server/agent/src/update.rs):
//! "satellite-update-v1\n<name>\n<sha256 hex>\n", so an agent's build can't pass for the app.

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const PUBKEY_FILE: &str = include_str!("../../../server/keys/update.pub");
/// The app's name in a release (and in its signature), whatever the .exe is called on this PC.
pub const ASSET: &str = "Apogee.exe";
/// The oldest version to go back to: the first that updates itself. From an older one there'd be no way up again.
pub const OLDEST: &str = "1.0.2";

// Any version from OLDEST on can start any other, newer or older: these arguments and lines have to stay as they are.
/// Prints the version and exits: how a downloaded build is tried.
pub const VERSION_ARG: &str = "--version";
const VERSION_PREFIX: &str = "apogee ";
/// Started in place of another version, which follows.
pub const UPDATED_ARG: &str = "--updated-from";
/// Started again because the update didn't work; why follows.
pub const FAILED_ARG: &str = "--update-failed";
const READY: &str = "apogee-window-up";
const READY_TIMEOUT: Duration = Duration::from_secs(60);

pub fn version_line() -> String {
    format!("{VERSION_PREFIX}{}", env!("CARGO_PKG_VERSION"))
}

/// The release key's public half, unless this was built without one.
pub fn public_key() -> anyhow::Result<Vec<u8>> {
    PUBKEY_FILE
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .and_then(|l| B64.decode(l).ok())
        .filter(|k| k.len() == 32)
        .ok_or_else(|| anyhow::anyhow!("this Apogee was built without a release key (server/keys/update.pub), so it can't check updates"))
}

fn signed_message(name: &str, data: &[u8]) -> Vec<u8> {
    let sha: String = ring::digest::digest(&ring::digest::SHA256, data).as_ref().iter().map(|b| format!("{b:02x}")).collect();
    format!("satellite-update-v1\n{name}\n{sha}\n").into_bytes()
}

/// Checks a .sig file's text ("satellite-sig-v1 <base64>") for `data` as the app's release build.
fn verify(key: &[u8], data: &[u8], sig_text: &str) -> anyhow::Result<()> {
    let b64 = sig_text.split_whitespace().skip_while(|w| *w != "satellite-sig-v1").nth(1).ok_or_else(|| anyhow::anyhow!("the release's {ASSET}.sig isn't a signature file"))?;
    let sig = B64.decode(b64).map_err(|_| anyhow::anyhow!("the signature is damaged"))?;
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key)
        .verify(&signed_message(ASSET, data), &sig)
        .map_err(|_| anyhow::anyhow!("the signature doesn't match: this build wasn't signed with the release key"))
}

/// "v1.0.10" → (1, 0, 10), for comparing.
fn parse_version(v: &str) -> (u64, u64, u64) {
    let mut it = v.trim().trim_start_matches('v').split(['.', '-', '+']).map(|p| p.parse::<u64>().unwrap_or(0));
    (it.next().unwrap_or(0), it.next().unwrap_or(0), it.next().unwrap_or(0))
}

/// Which version a download has to be.
#[derive(Clone, Copy)]
pub enum Want<'a> {
    /// Any that's newer than the running one.
    Newer,
    /// This earlier one.
    Back(&'a str),
}

impl Want<'_> {
    /// Whether going there is allowed at all, known before the download.
    pub fn check_target(&self, current: &str) -> anyhow::Result<()> {
        let Want::Back(to) = self else { return Ok(()) };
        if parse_version(to) < parse_version(OLDEST) {
            anyhow::bail!("Apogee doesn't go back further than {OLDEST}, the first version that can update itself");
        }
        if parse_version(to) >= parse_version(current) {
            anyhow::bail!("{to} isn't older than this version ({current})");
        }
        Ok(())
    }

    /// Whether `v`, what a downloaded build says it is, is what was wanted. (The signature doesn't cover the
    /// version: a release could hold another one than its tag says.)
    fn check(&self, v: &str, current: &str) -> anyhow::Result<()> {
        match self {
            Want::Newer if parse_version(v) <= parse_version(current) => anyhow::bail!("the download is version {v}, which isn't newer than this one ({current})"),
            Want::Back(to) if v != *to => anyhow::bail!("the download is version {v}, not {to}"),
            _ => self.check_target(current),
        }
    }
}

/// The running .exe, and what an update puts next to it for a while.
#[derive(Clone)]
pub struct Files {
    pub exe: PathBuf,
    new: PathBuf,
    old: PathBuf,
}

impl Files {
    pub fn here() -> anyhow::Result<Files> {
        Ok(Self::of(std::env::current_exe()?))
    }

    fn of(exe: PathBuf) -> Files {
        let stem = exe.file_stem().unwrap_or_default().to_string_lossy().to_string();
        Files { new: exe.with_file_name(format!("{stem}.update-new.exe")), old: exe.with_file_name(format!("{stem}.update-old.exe")), exe }
    }

    /// Whether this app can replace itself, said before a download rather than after it.
    pub fn check_replaceable(&self) -> anyhow::Result<()> {
        if cfg!(not(windows)) {
            anyhow::bail!("only the Windows app updates itself");
        }
        public_key()?;
        std::fs::File::create(&self.new).map_err(|e| {
            anyhow::anyhow!("Apogee can't write to its own folder, {} ({e}): move Apogee.exe to a folder of yours, or replace it by hand", self.exe.parent().unwrap_or(Path::new("")).display())
        })?;
        let _ = std::fs::remove_file(&self.new);
        Ok(())
    }

    /// Checks a downloaded build and leaves it next to the running one. Returns its version.
    pub fn stage(&self, key: &[u8], data: &[u8], sig_text: &str, want: Want, current: &str) -> anyhow::Result<String> {
        verify(key, data, sig_text)?;
        let r = (|| {
            std::fs::write(&self.new, data)?;
            let v = version_of(&self.new)?;
            want.check(&v, current)?;
            Ok(v)
        })();
        if r.is_err() {
            let _ = std::fs::remove_file(&self.new);
        }
        r
    }

    /// Puts the staged build in the running one's place, checking it once more (it may have been there a while).
    pub fn swap(&self, key: &[u8], sig_text: &str) -> anyhow::Result<()> {
        let data = std::fs::read(&self.new).map_err(|_| anyhow::anyhow!("the downloaded update isn't there any more: check for updates again"))?;
        verify(key, &data, sig_text)?;
        let _ = std::fs::remove_file(&self.old);
        std::fs::rename(&self.exe, &self.old).map_err(|e| anyhow::anyhow!("couldn't replace {} ({e}): close other Apogee windows and try again", self.exe.display()))?;
        if let Err(e) = std::fs::rename(&self.new, &self.exe) {
            std::fs::rename(&self.old, &self.exe).map_err(|e2| anyhow::anyhow!("couldn't put the update in place ({e}), nor the old one back ({e2}): it's {}", self.old.display()))?;
            anyhow::bail!("couldn't put the update in place: {e}");
        }
        Ok(())
    }

    /// The old .exe back in its place. Returns the one to open: if the new one can't be moved away, the old one
    /// where it is.
    pub fn swap_back(&self) -> &Path {
        // Windows can hold the file of a program that just ended for a moment
        for _ in 0..20 {
            if std::fs::rename(&self.old, &self.exe).is_ok() {
                return &self.exe;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        &self.old
    }

    /// Starts the version that's in place now and waits until its window is up. If it isn't, it's ended.
    pub fn start_new(&self, from: &str) -> anyhow::Result<()> {
        // Twice: the web view of this process may take a moment to end, and one with other options can't open until
        // then (both keep their data in the same folder).
        for wait in [1, 4] {
            std::thread::sleep(Duration::from_secs(wait));
            let mut child = quiet(&self.exe).args([UPDATED_ARG, from]).spawn()?;
            let line = first_line(&mut child, READY_TIMEOUT);
            if line.as_deref() == Some(READY) {
                return Ok(());
            }
            let _ = child.kill();
            let _ = child.wait();
            if line.is_none() {
                anyhow::bail!("its window didn't open");
            }
        }
        anyhow::bail!("it closed right after it started")
    }

    /// Removes what an update left, in the background: the old .exe can't go before its process has ended.
    pub fn clean_up(self) {
        std::thread::spawn(move || {
            for _ in 0..30 {
                let gone = [&self.new, &self.old].into_iter().filter(|p| p.exists()).all(|p| std::fs::remove_file(p).is_ok());
                if gone {
                    return;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        });
    }
}

/// Tells the old version, waiting on the other end of the pipe, that the window is up.
pub fn say_ready() {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{READY}");
    let _ = out.flush();
}

fn quiet(exe: &Path) -> Command {
    let mut c = Command::new(exe);
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    c
}

/// The first line a program prints (empty if it ended without one), or None if that takes too long.
fn first_line(child: &mut Child, timeout: Duration) -> Option<String> {
    let out = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut l = String::new();
        let _ = BufReader::new(out).read_line(&mut l);
        let _ = tx.send(l.trim().to_string());
    });
    rx.recv_timeout(timeout).ok()
}

/// The version a build reports (so it runs on this PC).
fn version_of(exe: &Path) -> anyhow::Result<String> {
    let mut child = quiet(exe).arg(VERSION_ARG).spawn().map_err(|e| anyhow::anyhow!("the new version doesn't run on this PC: {e}"))?;
    let line = first_line(&mut child, Duration::from_secs(30));
    let _ = child.kill();
    let _ = child.wait();
    line.as_deref().and_then(|l| l.strip_prefix(VERSION_PREFIX)).map(String::from).ok_or_else(|| anyhow::anyhow!("the new version doesn't run on this PC"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    fn key() -> Ed25519KeyPair {
        Ed25519KeyPair::from_pkcs8(Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap().as_ref()).unwrap()
    }
    fn sign(k: &Ed25519KeyPair, name: &str, data: &[u8]) -> String {
        format!("satellite-sig-v1 {}\n", B64.encode(k.sign(&signed_message(name, data)).as_ref()))
    }
    /// A folder of its own with an "Apogee.exe" in it.
    fn folder(name: &str) -> Files {
        let dir = std::env::temp_dir().join(format!("apogee-update-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = Files::of(dir.join("Apogee.exe"));
        std::fs::write(&f.exe, "old").unwrap();
        f
    }
    fn done(f: &Files) {
        std::fs::remove_dir_all(f.exe.parent().unwrap()).unwrap();
    }

    #[test]
    fn signatures() {
        let (k, other) = (key(), key());
        let public = k.public_key().as_ref();
        assert!(verify(public, b"app", &sign(&k, ASSET, b"app")).is_ok());
        assert!(verify(public, b"app!", &sign(&k, ASSET, b"app")).is_err(), "changed bytes");
        assert!(verify(public, b"app", &sign(&k, "satellite-agent-x86_64", b"app")).is_err(), "an agent's build");
        assert!(verify(public, b"app", &sign(&other, ASSET, b"app")).is_err(), "another key");
        assert!(verify(public, b"app", "").is_err() && verify(public, b"app", "satellite-sig-v1 ???").is_err());
        // what satellite-cli signs, byte for byte
        assert_eq!(signed_message("Apogee.exe", b"abc"), b"satellite-update-v1\nApogee.exe\nba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n");
        assert!(public_key().is_ok(), "the release key is built in");
    }

    #[test]
    fn versions() {
        assert!(parse_version("v1.0.10") > parse_version("1.0.9"));
        assert!(parse_version("1.0.1") <= parse_version("1.0.1"));
        assert_eq!(parse_version("1.2.3-beta.1"), (1, 2, 3));
    }

    #[test]
    fn wanted_versions() {
        let ok = |w: Want, v: &str| w.check(v, "1.2.0").is_ok();
        // an old release is signed too: it must not come as an update
        assert!(ok(Want::Newer, "1.2.1") && !ok(Want::Newer, "1.2.0") && !ok(Want::Newer, "1.1.9"));
        assert!(ok(Want::Back("1.1.0"), "1.1.0") && ok(Want::Back("1.0.2"), "1.0.2"));
        assert!(!ok(Want::Back("1.1.0"), "1.0.9"), "another version than its tag says");
        assert!(!ok(Want::Back("1.2.0"), "1.2.0") && !ok(Want::Back("1.3.0"), "1.3.0"), "not back");
        for v in ["1.0.1", "1.0.0", "0.9.9", "", "x"] {
            assert!(Want::Back(v).check_target("1.2.0").is_err() && !ok(Want::Back(v), v), "past the oldest: {v}");
        }
        assert!(!ok(Want::Back("1.1.0"), "1.0.1"), "past the oldest, under another tag");
    }

    #[test]
    fn refused_downloads_leave_nothing() {
        let f = folder("refused");
        let k = key();
        let public = k.public_key().as_ref();
        assert!(f.stage(public, b"new", &sign(&key(), ASSET, b"new"), Want::Newer, "1.0.0").is_err(), "not signed with the key");
        assert!(!f.new.exists(), "an unsigned build is never written");
        assert!(f.stage(public, b"new", &sign(&k, ASSET, b"new"), Want::Newer, "1.0.0").is_err(), "signed, but not a program");
        assert!(!f.new.exists());
        assert_eq!(std::fs::read(&f.exe).unwrap(), b"old");
        done(&f);
    }

    #[test]
    fn swapping() {
        let f = folder("swap");
        let k = key();
        let public = k.public_key().as_ref();
        let sig = sign(&k, ASSET, b"new");
        assert!(f.swap(public, &sig).is_err(), "nothing downloaded");
        std::fs::write(&f.new, "changed since").unwrap();
        assert!(f.swap(public, &sig).is_err(), "changed after the first check");
        assert_eq!(std::fs::read(&f.exe).unwrap(), b"old");
        std::fs::write(&f.new, "new").unwrap();
        f.swap(public, &sig).unwrap();
        assert_eq!((std::fs::read(&f.exe).unwrap(), std::fs::read(&f.old).unwrap()), (b"new".to_vec(), b"old".to_vec()));
        assert!(!f.new.exists());
        assert_eq!(f.swap_back(), f.exe);
        assert_eq!(std::fs::read(&f.exe).unwrap(), b"old");
        assert!(!f.old.exists());
        done(&f);
    }
}
