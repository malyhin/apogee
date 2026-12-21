//! TLS 1.3 with self-signed certificates on both ends. Instead of certificate authorities:
//!  - the manager pins the device's certificate fingerprint (learned during pairing), or, while pairing, accepts any
//!    certificate and records it so the pairing exchange can bind it;
//!  - the device asks for the manager's certificate, checks the TLS signature proves possession of its key, and
//!    decides afterwards (by fingerprint) whether it's a paired manager.

use crate::identity::{fingerprint, Identity};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, SignatureScheme};
use std::sync::{Arc, Mutex};

/// ring: pure Rust + small C/asm, builds anywhere (aws-lc-rs would add post-quantum key exchange but needs cmake).
#[allow(deprecated)]
pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

#[derive(Debug)]
struct AnyClientCert(Arc<CryptoProvider>);

impl ClientCertVerifier for AnyClientCert {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: UnixTime) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
    fn client_auth_mandatory(&self) -> bool {
        true
    }
}

/// The device side.
pub fn server_config(id: &Identity) -> anyhow::Result<rustls::ServerConfig> {
    let p = provider();
    Ok(rustls::ServerConfig::builder_with_provider(p.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(Arc::new(AnyClientCert(p)))
        .with_single_cert(vec![id.cert.clone()], id.key.clone_key())?)
}

/// Checks the device's certificate against a pinned fingerprint (or records it, when pairing).
#[derive(Debug)]
pub struct PinnedServer {
    provider: Arc<CryptoProvider>,
    expected: Option<String>,
    pub seen: Mutex<Option<String>>,
}

impl ServerCertVerifier for PinnedServer {
    fn verify_server_cert(&self, cert: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        let fp = fingerprint(cert.as_ref());
        *self.seen.lock().unwrap() = Some(fp.clone());
        match &self.expected {
            Some(e) if *e != fp => Err(rustls::Error::General(format!(
                "this device's identity changed (expected {}, got {}): it may be a different device, or someone in between",
                crate::short_fp(e),
                crate::short_fp(&fp)
            ))),
            _ => Ok(ServerCertVerified::assertion()),
        }
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(m, c, d, &self.provider.signature_verification_algorithms)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(m, c, d, &self.provider.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// The manager side. `expected` is the device's pinned fingerprint, or None while pairing.
pub fn client_config(id: &Identity, expected: Option<String>) -> anyhow::Result<(rustls::ClientConfig, Arc<PinnedServer>)> {
    let p = provider();
    let verifier = Arc::new(PinnedServer { provider: p.clone(), expected, seen: Mutex::new(None) });
    let cfg = rustls::ClientConfig::builder_with_provider(p)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(verifier.clone())
        .with_client_auth_cert(vec![id.cert.clone()], id.key.clone_key())?;
    Ok((cfg, verifier))
}
