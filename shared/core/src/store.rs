//! The manager's own folder: its identity (certificate + key), the devices it has paired with, and the app's
//! settings.

use satellite_proto::identity::{write_private, Identity};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KnownDevice {
    /// The device's certificate fingerprint: its identity. Addresses can change; this can't.
    pub fingerprint: String,
    pub name: String,
    /// Last address it was reached at ("host:port").
    pub addr: String,
    pub user: Option<String>,
    pub mode: Option<satellite_proto::Mode>,
    pub paired_unix: u64,
    /// A note of the user's own about the device ("living-room Pi, the main server"). Only kept on this PC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// The largest theme file kept (pictures are stored inside it).
pub const THEME_MAX: usize = 12 * 1024 * 1024;

/// Theme ids name files: letters, digits and dashes only.
fn theme_id_ok(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// The longest description kept, in characters.
pub const DESCRIPTION_MAX: usize = 200;

pub struct Store {
    pub dir: PathBuf,
    pub identity: Identity,
}

impl Store {
    pub fn open(dir: &Path) -> anyhow::Result<Store> {
        std::fs::create_dir_all(dir)?;
        let identity = Identity::load_or_create(dir, "satellite-manager")?;
        Ok(Store { dir: dir.to_path_buf(), identity })
    }

    pub fn devices(&self) -> Vec<KnownDevice> {
        std::fs::read(self.dir.join("devices.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn device(&self, fp: &str) -> Option<KnownDevice> {
        self.devices().into_iter().find(|d| d.fingerprint == fp)
    }

    /// Adds a device, or updates it where it is in the list (so the list keeps its order).
    pub fn save_device(&self, d: KnownDevice) -> anyhow::Result<()> {
        let mut v = self.devices();
        match v.iter_mut().find(|x| x.fingerprint == d.fingerprint) {
            Some(x) => *x = d,
            None => v.push(d),
        }
        write_private(&self.dir.join("devices.json"), &serde_json::to_vec_pretty(&v)?)
    }

    /// Sets or clears (empty text) a device's description.
    pub fn set_description(&self, fp: &str, text: &str) -> anyhow::Result<()> {
        let mut d = self.device(fp).ok_or_else(|| anyhow::anyhow!("unknown device"))?;
        let t: String = text.trim().chars().take(DESCRIPTION_MAX).collect();
        d.description = (!t.is_empty()).then_some(t);
        self.save_device(d)
    }

    /// The app's settings, as the window saved them (an empty object until then).
    pub fn settings(&self) -> serde_json::Value {
        std::fs::read(self.dir.join("settings.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .filter(|v| v.is_object())
            .unwrap_or_else(|| serde_json::json!({}))
    }

    /// The themes made or imported in the app, one JSON file each in themes/.
    pub fn themes(&self) -> Vec<serde_json::Value> {
        let mut v: Vec<serde_json::Value> = std::fs::read_dir(self.dir.join("themes"))
            .map(|rd| {
                rd.flatten()
                    .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
                    .filter_map(|e| std::fs::read(e.path()).ok())
                    .filter_map(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                    .filter(|t| t.get("id").and_then(|i| i.as_str()).is_some_and(theme_id_ok))
                    .collect()
            })
            .unwrap_or_default();
        v.sort_by_key(|t| t.get("name").and_then(|n| n.as_str()).unwrap_or("").to_lowercase());
        v
    }

    pub fn save_theme(&self, t: &serde_json::Value) -> anyhow::Result<()> {
        let id = t.get("id").and_then(|i| i.as_str()).filter(|i| theme_id_ok(i)).ok_or_else(|| anyhow::anyhow!("a theme needs an id of letters, digits and dashes"))?;
        let bytes = serde_json::to_vec_pretty(t)?;
        if bytes.len() > THEME_MAX {
            anyhow::bail!("the theme is too large ({} MB; pictures make it big): use smaller pictures", bytes.len() / 1_000_000);
        }
        std::fs::create_dir_all(self.dir.join("themes"))?;
        write_private(&self.dir.join("themes").join(format!("{id}.json")), &bytes)
    }

    pub fn delete_theme(&self, id: &str) -> anyhow::Result<()> {
        if !theme_id_ok(id) {
            anyhow::bail!("bad theme id");
        }
        let p = self.dir.join("themes").join(format!("{id}.json"));
        if p.exists() {
            std::fs::remove_file(p)?;
        }
        Ok(())
    }

    pub fn save_settings(&self, v: &serde_json::Value) -> anyhow::Result<()> {
        if !v.is_object() {
            anyhow::bail!("settings must be an object");
        }
        write_private(&self.dir.join("settings.json"), &serde_json::to_vec_pretty(v)?)
    }

    pub fn forget_device(&self, fp: &str) -> anyhow::Result<()> {
        let mut v = self.devices();
        v.retain(|x| x.fingerprint != fp);
        write_private(&self.dir.join("devices.json"), &serde_json::to_vec_pretty(&v)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(fp: &str) -> KnownDevice {
        KnownDevice { fingerprint: fp.into(), name: fp.into(), addr: "a:1".into(), user: None, mode: None, paired_unix: 0, description: None }
    }

    #[test]
    fn order_kept_and_descriptions() {
        let dir = std::env::temp_dir().join(format!("satellite-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let s = Store::open(&dir).unwrap();
        for fp in ["a", "b", "c"] {
            s.save_device(dev(fp)).unwrap();
        }
        s.save_device(dev("a")).unwrap();
        assert_eq!(s.devices().iter().map(|d| d.fingerprint.as_str()).collect::<Vec<_>>(), ["a", "b", "c"]);
        s.set_description("b", "  living-room Pi  ").unwrap();
        assert_eq!(s.device("b").unwrap().description.as_deref(), Some("living-room Pi"));
        s.set_description("b", "x".repeat(500).as_str()).unwrap();
        assert_eq!(s.device("b").unwrap().description.unwrap().chars().count(), DESCRIPTION_MAX);
        s.set_description("b", "  ").unwrap();
        assert_eq!(s.device("b").unwrap().description, None);
        assert_eq!(s.settings(), serde_json::json!({}));
        s.save_settings(&serde_json::json!({ "theme": "dark" })).unwrap();
        assert_eq!(s.settings()["theme"], "dark");
        // themes: saved by id, listed by name, never written outside themes/
        s.save_theme(&serde_json::json!({ "id": "moss", "name": "Moss" })).unwrap();
        s.save_theme(&serde_json::json!({ "id": "dusk", "name": "Dusk" })).unwrap();
        assert!(s.save_theme(&serde_json::json!({ "id": "../evil", "name": "x" })).is_err());
        assert_eq!(s.themes().iter().map(|t| t["name"].as_str().unwrap()).collect::<Vec<_>>(), ["Dusk", "Moss"]);
        s.delete_theme("moss").unwrap();
        assert_eq!(s.themes().len(), 1);
        assert!(s.delete_theme("..").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
