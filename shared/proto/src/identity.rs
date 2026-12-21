//! A device's or manager's long-term identity: an Ed25519 key and a self-signed certificate, stored as PEM files.
//! The SHA-256 of the certificate is the fingerprint the other side pins after pairing.

use anyhow::Context;
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use sha2::{Digest, Sha256};
use std::path::Path;

pub struct Identity {
    pub cert: CertificateDer<'static>,
    pub key: PrivateKeyDer<'static>,
    pub fingerprint: String,
}

impl Clone for Identity {
    fn clone(&self) -> Self {
        Identity { cert: self.cert.clone(), key: self.key.clone_key(), fingerprint: self.fingerprint.clone() }
    }
}

pub fn fingerprint(cert: &[u8]) -> String {
    hex::encode(Sha256::digest(cert))
}

impl Identity {
    /// Loads `<dir>/identity.crt` and `<dir>/identity.key`, creating them the first time.
    pub fn load_or_create(dir: &Path, common_name: &str) -> anyhow::Result<Identity> {
        let crt = dir.join("identity.crt");
        let key = dir.join("identity.key");
        if !crt.exists() || !key.exists() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
            let kp = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519)?;
            let mut params = rcgen::CertificateParams::new(vec![common_name.to_string()])?;
            params.not_before = rcgen::date_time_ymd(2024, 1, 1);
            params.not_after = rcgen::date_time_ymd(2124, 1, 1);
            params.distinguished_name.push(rcgen::DnType::CommonName, common_name);
            let cert = params.self_signed(&kp)?;
            write_private(&key, kp.serialize_pem().as_bytes())?;
            std::fs::write(&crt, cert.pem())?;
            give_to_dir_owner(dir, &[&key, &crt]);
        }
        let cert = CertificateDer::from_pem_file(&crt).with_context(|| format!("reading {}", crt.display()))?;
        let key = PrivateKeyDer::from_pem_file(&key).with_context(|| format!("reading {}", key.display()))?;
        let fingerprint = fingerprint(cert.as_ref());
        Ok(Identity { cert, key, fingerprint })
    }
}

/// Writes a file only its owner can read (mode 0600 on Unix).
pub fn write_private(path: &Path, data: &[u8]) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let tmp = path.with_extension("tmp");
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)?;
    }
    #[cfg(not(unix))]
    {
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, data)?;
        std::fs::rename(&tmp, path)?;
    }
    Ok(())
}

/// When running as root (e.g. `sudo satellite-agent status`), files created in a folder owned by another user go
/// to that user, so the service (running as them) can still read them.
pub fn give_to_dir_owner(dir: &Path, files: &[&Path]) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(md) = std::fs::metadata(dir) {
            if unsafe { libc_geteuid() } == 0 {
                for f in files {
                    let _ = std::os::unix::fs::chown(f, Some(md.uid()), Some(md.gid()));
                }
            }
        }
    }
    #[cfg(not(unix))]
    let _ = (dir, files);
}

#[cfg(unix)]
extern "C" {
    #[link_name = "geteuid"]
    fn libc_geteuid() -> u32;
}
