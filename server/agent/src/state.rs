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
        write_private(&p, &serde_json::to_vec_pretty(v)?)?;
        self.give_to_owner(&p);
        Ok(())
    }

    /// `sudo satellite-agent pair` runs as root, but the service may run as another user: files it writes in the
    /// state folder must belong to whoever owns the folder, or the service can't read them.
    pub fn give_to_owner(&self, p: &Path) {
        if nix::unistd::geteuid().is_root() {
            if let Ok(md) = std::fs::metadata(&self.dir) {
                use std::os::unix::fs::MetadataExt;
                let _ = std::os::unix::fs::chown(p, Some(md.uid()), Some(md.gid()));
            }
        }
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

    // ---- users ----
    pub fn users(&self) -> Vec<User> {
        read_json(&self.path("users.json")).unwrap_or_default()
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
    pub fn pairing_failed(&self) -> anyhow::Result<u32> {
        let _g = self.lock.lock().unwrap();
        let mut p: Pairing = read_json(&self.path("pairing.json")).ok_or_else(|| anyhow::anyhow!("no pairing code"))?;
        p.failures += 1;
        self.save("pairing.json", &p)?;
        Ok(p.failures)
    }
    pub fn pairing_used(&self) {
        let _ = std::fs::remove_file(self.path("pairing.json"));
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
        self.give_to_owner(&p);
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
        let line = format!("{} {} {}\n", now(), who, what.replace('\n', " "));
        let p = self.path("audit.log");
        use std::os::unix::fs::OpenOptionsExt;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(&p) {
            let _ = f.write_all(line.as_bytes());
        }
        self.give_to_owner(&p);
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
