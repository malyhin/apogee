//! What the agent remembers, in its state folder (only readable by the agent's user):
//!   identity.crt / identity.key   the device's identity (see satellite_proto::identity)
//!   managers.json                 paired managers (certificate fingerprints)
//!   users.json                    accounts (Argon2id password hashes)
//!   pairing.json                  the current one-time pairing code, if any
//!   rcon.secret                   the game server's local RCON password (never leaves the device)
//!   server.json                   autostart / restart-on-crash, as last set from a manager
//!   audit.log                     who did what, when

use argon2::password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use satellite_proto::identity::write_private;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manager {
    pub fingerprint: String,
    pub name: String,
    pub paired_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub name: String,
    pub hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pairing {
    pub code: String,
    pub expires_unix: u64,
    pub failures: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerOptions {
    pub autostart: bool,
    pub restart_on_crash: bool,
}

pub const MAX_PAIR_FAILURES: u32 = 5;

pub struct State {
    pub dir: PathBuf,
    lock: Mutex<()>,
}

fn read_json<T: for<'de> Deserialize<'de>>(p: &Path) -> Option<T> {
    std::fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

impl State {
    pub fn open(dir: &Path) -> anyhow::Result<State> {
        std::fs::create_dir_all(dir).map_err(|e| anyhow::anyhow!("can't create {}: {e}", dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        Ok(State { dir: dir.to_path_buf(), lock: Mutex::new(()) })
    }

    fn path(&self, f: &str) -> PathBuf {
        self.dir.join(f)
    }

    fn save<T: Serialize>(&self, f: &str, v: &T) -> anyhow::Result<()> {
        let p = self.path(f);
        // (the `sudo satellite-agent …` commands run as the folder's owner by now: see own::become_owner)
        write_private(&p, &serde_json::to_vec_pretty(v)?)
    }

    // ---- managers ----
    pub fn managers(&self) -> Vec<Manager> {
        read_json(&self.path("managers.json")).unwrap_or_default()
    }
    pub fn is_trusted(&self, fp: &str) -> bool {
        self.managers().iter().any(|m| m.fingerprint == fp)
    }
    pub fn add_manager(&self, fp: &str, name: &str) -> anyhow::Result<()> {
        let _g = self.lock.lock().unwrap();
        let mut v = self.managers();
        v.retain(|m| m.fingerprint != fp);
        v.push(Manager { fingerprint: fp.into(), name: name.chars().take(64).collect(), paired_unix: now() });
        self.save("managers.json", &v)
    }
    pub fn forget_managers(&self) -> anyhow::Result<()> {
        self.save("managers.json", &Vec::<Manager>::new())
    }
    /// Unpairs one manager, by its name or the ID `status` shows. Returns its name.
    pub fn forget_manager(&self, which: &str) -> anyhow::Result<String> {
        let mut v = self.managers();
        let is = |m: &Manager| m.name == which || satellite_proto::short_fp(&m.fingerprint).eq_ignore_ascii_case(which);
        match v.iter().filter(|m| is(m)).count() {
            0 => anyhow::bail!("no manager {which:?} is paired (see: satellite-agent status)"),
            1 => {}
            n => anyhow::bail!("{n} managers are called {which:?}: use the ID that 'satellite-agent status' shows"),
        }
        let name = v.iter().find(|m| is(m)).map(|m| m.name.clone()).unwrap_or_default();
        v.retain(|m| !is(m));
        self.save("managers.json", &v)?;
        Ok(name)
    }

    // ---- users ----
    pub fn users(&self) -> Vec<User> {
        read_json(&self.path("users.json")).unwrap_or_default()
    }
    /// What changes when an account's password does (its hash), or None when the account is gone.
    pub fn login_mark(&self, name: &str) -> Option<String> {
        self.users().into_iter().find(|u| u.name == name).map(|u| u.hash)
    }
    pub fn set_password(&self, name: &str, password: &str) -> anyhow::Result<()> {
        let hash = Argon2::default().hash_password(password.as_bytes(), &SaltString::generate(&mut OsRng)).map_err(|e| anyhow::anyhow!("{e}"))?.to_string();
        release_memory();
        let _g = self.lock.lock().unwrap();
        let mut v = self.users();
        v.retain(|u| u.name != name);
        v.push(User { name: name.into(), hash });
        self.save("users.json", &v)
    }
    pub fn check_password(&self, name: &str, password: &str) -> bool {
        let users = self.users();
        // Always do the expensive work, so timing doesn't reveal whether the user exists.
        static DUMMY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let dummy = DUMMY.get_or_init(|| {
            Argon2::default().hash_password(b"not a real password", &SaltString::generate(&mut OsRng)).map(|h| h.to_string()).unwrap_or_default()
        });
        let (hash, exists) = match users.iter().find(|u| u.name == name) {
            Some(u) => (u.hash.clone(), true),
            None => (dummy.clone(), false),
        };
        let ok = PasswordHash::new(&hash).map(|h| Argon2::default().verify_password(password.as_bytes(), &h).is_ok()).unwrap_or(false);
        release_memory();
        ok && exists
    }
    pub fn reset_users(&self) -> anyhow::Result<()> {
        self.save("users.json", &Vec::<User>::new())
    }

    // ---- pairing codes ----
    pub fn pairing(&self) -> Option<Pairing> {
        read_json::<Pairing>(&self.path("pairing.json")).filter(|p| p.expires_unix > now() && p.failures < MAX_PAIR_FAILURES)
    }
    pub fn new_pairing(&self, minutes: u64) -> anyhow::Result<Pairing> {
        let p = Pairing { code: satellite_proto::pairing::new_code(), expires_unix: now() + minutes * 60, failures: 0 };
        self.save("pairing.json", &p)?;
        Ok(p)
    }
    /// Uses up one try at the code, and gives the code and how many tries are left. Counted before the device answers
    /// anything: its answer already tells the other side whether the code it tried is right.
    pub fn pairing_try(&self) -> anyhow::Result<Option<(String, u32)>> {
        let _g = self.lock.lock().unwrap();
        let Some(mut p) = self.pairing() else { return Ok(None) };
        p.failures += 1;
        self.save("pairing.json", &p)?;
        Ok(Some((p.code, MAX_PAIR_FAILURES.saturating_sub(p.failures))))
    }
    /// Takes the code, for the one manager it's good for. False: it was used, replaced or ran out meanwhile.
    pub fn pairing_take(&self, code: &str) -> bool {
        let _g = self.lock.lock().unwrap();
        // (its last try may be the right one: then it's out of tries, but still there)
        let there = read_json::<Pairing>(&self.path("pairing.json")).is_some_and(|p| p.expires_unix > now() && p.code == code);
        there && std::fs::remove_file(self.path("pairing.json")).is_ok()
    }

    // ---- server ----
    pub fn rcon_secret(&self) -> anyhow::Result<String> {
        let p = self.path("rcon.secret");
        if let Ok(s) = std::fs::read_to_string(&p) {
            if s.trim().len() >= 24 {
                return Ok(s.trim().to_string());
            }
        }
        let s = hex::encode(rand::random::<[u8; 16]>());
        write_private(&p, s.as_bytes())?;
        Ok(s)
    }
    pub fn server_options(&self, default: ServerOptions) -> ServerOptions {
        read_json(&self.path("server.json")).unwrap_or(default)
    }
    pub fn set_server_options(&self, o: &ServerOptions) -> anyhow::Result<()> {
        self.save("server.json", o)
    }

    // ---- audit ----
    pub fn audit(&self, who: &str, what: &str) {
        // names and paths come from the other side: a line break in one would forge a line
        let line: String = format!("{} {who} {what}", now()).chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        use std::os::unix::fs::OpenOptionsExt;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(self.path("audit.log")) {
            let _ = f.write_all(format!("{line}\n").as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(name: &str) -> State {
        let d = std::env::temp_dir().join(format!("sat-state-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        State::open(&d).unwrap()
    }

    #[test]
    fn a_pairing_code_has_five_tries() {
        let s = state("pair");
        assert!(s.pairing_try().unwrap().is_none(), "pairing isn't open");
        let code = s.new_pairing(5).unwrap().code;
        for left in [4, 3, 2, 1, 0] {
            assert_eq!(s.pairing_try().unwrap(), Some((code.clone(), left)));
        }
        assert!(s.pairing_try().unwrap().is_none() && s.pairing().is_none(), "used up");
        // the fifth try can still be the right one; then the code is gone
        assert!(!s.pairing_take("another") && s.pairing_take(&code) && !s.pairing_take(&code));
        std::fs::remove_dir_all(&s.dir).unwrap();
    }

    #[test]
    fn managers_are_forgotten_one_by_one() {
        let s = state("managers");
        s.add_manager(&"ab".repeat(32), "PC").unwrap();
        s.add_manager(&"cd".repeat(32), "Laptop").unwrap();
        s.add_manager(&"ef".repeat(32), "PC").unwrap();
        assert!(s.forget_manager("Phone").is_err() && s.forget_manager("PC").is_err(), "none, or not clear which");
        assert_eq!(s.forget_manager("abab-abab-abab-abab").unwrap(), "PC");
        assert_eq!(s.forget_manager("Laptop").unwrap(), "Laptop");
        assert!(s.is_trusted(&"ef".repeat(32)) && !s.is_trusted(&"cd".repeat(32)) && s.managers().len() == 1);
        std::fs::remove_dir_all(&s.dir).unwrap();
    }

    #[test]
    fn nobody_forges_the_log_or_writes_through_links() {
        let s = state("log");
        s.audit("eve\n1 mike@1.2.3.4", "login\r\nfailed");
        let log = std::fs::read_to_string(s.dir.join("audit.log")).unwrap();
        assert!(log.lines().count() == 1 && log.ends_with("eve 1 mike@1.2.3.4 login  failed\n"), "{log:?}");
        let victim = s.dir.join("victim");
        std::fs::write(&victim, "untouched").unwrap();
        for link in ["managers.tmp", "managers.json"] {
            std::os::unix::fs::symlink(&victim, s.dir.join(link)).unwrap();
        }
        std::fs::remove_file(s.dir.join("audit.log")).unwrap();
        std::os::unix::fs::symlink(&victim, s.dir.join("audit.log")).unwrap();
        s.audit("local", "x");
        s.add_manager("ab", "PC").unwrap();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");
        assert!(s.is_trusted("ab"));
        std::fs::remove_dir_all(&s.dir).unwrap();
    }
}

/// Argon2 deliberately uses ~19 MB per password check; hand it back to the system afterwards instead of letting the
/// allocator keep it (the agent should stay at a few MB).
pub fn release_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::malloc_trim(0);
    }
}
