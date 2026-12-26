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
        }
        let cert = CertificateDer::from_pem_file(&crt).with_context(|| format!("reading {}", crt.display()))?;
        let key = PrivateKeyDer::from_pem_file(&key).with_context(|| format!("reading {}", key.display()))?;
        let fingerprint = fingerprint(cert.as_ref());
        Ok(Identity { cert, key, fingerprint })
    }
}

/// Writes a file only its owner can read (mode 0600 on Unix), in one step. It's written beside it first, under a name
/// nobody can guess: a file or link waiting there would otherwise be written through.
pub fn write_private(path: &Path, data: &[u8]) -> anyhow::Result<()> {
    use std::io::Write;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = path.with_file_name(format!(".{name}.{:016x}.tmp", rand::random::<u64>()));
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let r = (|| {
        let mut f = o.open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r.with_context(|| format!("writing {}", path.display()))
}
