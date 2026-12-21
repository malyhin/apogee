//! Pairing: proves both sides know the one-time code shown on the device, and binds that proof to the two TLS
//! certificates actually in use, so a machine in the middle (which would present different certificates to each
//! side) is detected.
//!
//! SPAKE2 (a password-authenticated key exchange) turns the short code into a strong shared key without ever sending
//! the code, so an eavesdropper learns nothing and an active attacker gets one guess per attempt. Each side then
//! sends HMAC(key, role || device fingerprint || manager fingerprint).

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use hmac::{Hmac, Mac};
use rand::Rng;
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};

const ID_MANAGER: &[u8] = b"satellite-manager";
const ID_DEVICE: &[u8] = b"satellite-device";

/// Codes look like `K7M2-QX9P`: 8 characters from an alphabet without look-alikes (40 bits).
pub fn new_code() -> String {
    const ALPHA: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut rng = rand::rngs::OsRng;
    let s: String = (0..8).map(|_| ALPHA[rng.gen_range(0..ALPHA.len())] as char).collect();
    format!("{}-{}", &s[..4], &s[4..])
}

/// Codes are compared without the dash and case-insensitively.
pub fn normalize_code(code: &str) -> String {
    code.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase()).collect()
}

fn mac(key: &[u8], role: &[u8], device_fp: &str, manager_fp: &str) -> Vec<u8> {
    let mut m = <Hmac<Sha256>>::new_from_slice(key).expect("hmac key");
    m.update(role);
    m.update(device_fp.as_bytes());
    m.update(manager_fp.as_bytes());
    m.finalize().into_bytes().to_vec()
}

fn check(key: &[u8], role: &[u8], device_fp: &str, manager_fp: &str, got_b64: &str) -> bool {
    let Ok(got) = B64.decode(got_b64) else { return false };
    let mut m = <Hmac<Sha256>>::new_from_slice(key).expect("hmac key");
    m.update(role);
    m.update(device_fp.as_bytes());
    m.update(manager_fp.as_bytes());
    m.verify_slice(&got).is_ok()
}

/// Manager side.
pub struct ManagerPairing {
    state: Option<Spake2<Ed25519Group>>,
    key: Vec<u8>,
}

impl ManagerPairing {
    /// Returns the state and the first message (base64) to send in `PairBegin`.
    pub fn start(code: &str) -> (ManagerPairing, String) {
        let (s, msg) = Spake2::<Ed25519Group>::start_a(&Password::new(normalize_code(code).as_bytes()), &Identity::new(ID_MANAGER), &Identity::new(ID_DEVICE));
        (ManagerPairing { state: Some(s), key: vec![] }, B64.encode(msg))
    }

    /// Takes the device's `PairReply`; on success returns the `PairConfirm` mac to send.
    pub fn finish(&mut self, spake_b64: &str, device_mac_b64: &str, device_fp: &str, manager_fp: &str) -> anyhow::Result<String> {
        let msg = B64.decode(spake_b64)?;
        let key = self.state.take().ok_or_else(|| anyhow::anyhow!("pairing already finished"))?.finish(&msg).map_err(|e| anyhow::anyhow!("pairing failed: {e:?}"))?;
        if !check(&key, b"device", device_fp, manager_fp, device_mac_b64) {
            anyhow::bail!("wrong pairing code (or a different device answered)");
        }
        self.key = key;
        Ok(B64.encode(mac(&self.key, b"manager", device_fp, manager_fp)))
    }
}

/// Device side: answers a `PairBegin`. Returns (spake reply, device mac, pending state for the confirm).
pub fn device_respond(code: &str, manager_spake_b64: &str, device_fp: &str, manager_fp: &str) -> anyhow::Result<(String, String, DevicePending)> {
    let msg = B64.decode(manager_spake_b64)?;
    let (s, reply) = Spake2::<Ed25519Group>::start_b(&Password::new(normalize_code(code).as_bytes()), &Identity::new(ID_MANAGER), &Identity::new(ID_DEVICE));
    let key = s.finish(&msg).map_err(|e| anyhow::anyhow!("pairing failed: {e:?}"))?;
    let m = B64.encode(mac(&key, b"device", device_fp, manager_fp));
    Ok((B64.encode(reply), m, DevicePending { key }))
}

pub struct DevicePending {
    key: Vec<u8>,
}

impl DevicePending {
    pub fn confirm(&self, manager_mac_b64: &str, device_fp: &str, manager_fp: &str) -> bool {
        check(&self.key, b"manager", device_fp, manager_fp, manager_mac_b64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn right_code_pairs_wrong_code_fails() {
        let code = new_code();
        let (mut m, msg) = ManagerPairing::start(&code.to_lowercase());
        let (reply, dmac, pending) = device_respond(&code, &msg, "dev", "mgr").unwrap();
        let cmac = m.finish(&reply, &dmac, "dev", "mgr").unwrap();
        assert!(pending.confirm(&cmac, "dev", "mgr"));

        let (mut m, msg) = ManagerPairing::start("AAAA-AAAA");
        let (reply, dmac, _) = device_respond(&code, &msg, "dev", "mgr").unwrap();
        assert!(m.finish(&reply, &dmac, "dev", "mgr").is_err());

        // right code, but the manager saw a different device certificate (a machine in the middle)
        let (mut m, msg) = ManagerPairing::start(&code);
        let (reply, dmac, _) = device_respond(&code, &msg, "dev", "mgr").unwrap();
        assert!(m.finish(&reply, &dmac, "other-dev", "mgr").is_err());
    }
}
