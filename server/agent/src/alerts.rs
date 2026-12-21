//! Alerts: something a person should know about, even with the manager closed. Each one is kept on the device
//! (the last 300, in alerts.jsonl, for the manager to show), sent live to connected managers, and posted to the
//! Discord webhook and/or any webhook set in the alert settings. The same alert for the same instance is sent at
//! most once every 10 minutes.

use satellite_proto::{Alert, AlertSettings, Event, SystemStats};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

const KEEP: usize = 300;
const QUIET_SECS: u64 = 600;

struct Alerts {
    dir: PathBuf,
    device: String,
    settings: Mutex<AlertSettings>,
    next_id: Mutex<u64>,
    recent: Mutex<HashMap<(String, Option<String>), u64>>,
    /// Disk and temperature alerts fire once until the figure is back below the limit.
    tripped: Mutex<HashMap<String, bool>>,
}

static A: OnceLock<Alerts> = OnceLock::new();

pub fn init(state_dir: &std::path::Path, device: &str) {
    let settings: AlertSettings = std::fs::read(state_dir.join("alerts.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let last = read_all(&state_dir.join("alerts.jsonl")).last().map(|a| a.id).unwrap_or(0);
    let _ = A.set(Alerts {
        dir: state_dir.to_path_buf(),
        device: device.to_string(),
        settings: Mutex::new(settings),
        next_id: Mutex::new(last + 1),
        recent: Mutex::new(HashMap::new()),
        tripped: Mutex::new(HashMap::new()),
    });
}

fn read_all(p: &std::path::Path) -> Vec<Alert> {
    std::fs::File::open(p).map(|f| std::io::BufReader::new(f).lines().map_while(Result::ok).filter_map(|l| serde_json::from_str(&l).ok()).collect()).unwrap_or_default()
}

pub fn settings() -> AlertSettings {
    A.get().map(|a| a.settings.lock().unwrap().clone()).unwrap_or_default()
}

/// Webhook addresses shown to the manager: the host only, the secret part left out.
pub fn settings_shown() -> serde_json::Value {
    let s = settings();
    let hide = |u: &str| if u.is_empty() { String::new() } else { format!("{}/…", u.splitn(4, '/').take(3).collect::<Vec<_>>().join("/")) };
    let mut v = serde_json::to_value(&s).unwrap_or_default();
    v["discord_url"] = hide(&s.discord_url).into();
    v["webhook_url"] = hide(&s.webhook_url).into();
    v["discord_set"] = (!s.discord_url.is_empty()).into();
    v["webhook_set"] = (!s.webhook_url.is_empty()).into();
    v
}

/// New settings. A URL ending in "/…" (as shown) keeps the one that's set.
pub fn set_settings(mut new: AlertSettings) -> anyhow::Result<()> {
    let a = A.get().ok_or_else(|| anyhow::anyhow!("alerts aren't running"))?;
    let old = settings();
    for (n, o) in [(&mut new.discord_url, &old.discord_url), (&mut new.webhook_url, &old.webhook_url)] {
        if n.ends_with("/…") {
            *n = o.clone();
        }
        let t = n.trim().to_string();
        if !t.is_empty() && !t.starts_with("https://") && !t.starts_with("http://") {
            anyhow::bail!("a webhook address starts with https://");
        }
        *n = t;
    }
    satellite_proto::identity::write_private(&a.dir.join("alerts.json"), &serde_json::to_vec_pretty(&new)?)?;
    *a.settings.lock().unwrap() = new;
    Ok(())
}

/// Alerts kept after the id `after`.
pub fn list(after: u64) -> Vec<Alert> {
    A.get().map(|a| read_all(&a.dir.join("alerts.jsonl")).into_iter().filter(|x| x.id > after).collect()).unwrap_or_default()
}

fn wanted(s: &AlertSettings, kind: &str) -> bool {
    match kind {
        "crash" => s.crash,
        "not_back" => s.not_back,
        "task_failed" => s.task_failed,
        "disk" => s.disk_percent > 0,
        "temperature" => s.temp_c > 0,
        "update_available" => s.update_available,
        _ => true,
    }
}

/// Raises an alert (if that kind is on, and the same one wasn't sent in the last 10 minutes).
pub fn raise(kind: &str, instance: Option<&str>, message: &str) {
    let Some(a) = A.get() else { return };
    let s = settings();
    if !wanted(&s, kind) {
        return;
    }
    let now = crate::state::now();
    if kind != "test" {
        let mut r = a.recent.lock().unwrap();
        let key = (kind.to_string(), instance.map(String::from));
        if r.get(&key).is_some_and(|t| now - t < QUIET_SECS) {
            return;
        }
        r.insert(key, now);
    }
    let alert = {
        let mut id = a.next_id.lock().unwrap();
        let al = Alert { id: *id, time_unix: now, kind: kind.into(), instance: instance.map(String::from), message: message.into() };
        *id += 1;
        al
    };
    keep(a, &alert);
    crate::events::send(Event::Alert(alert.clone()));
    let device = a.device.clone();
    // posted from a thread of its own: a slow webhook never holds anything up
    std::thread::spawn(move || {
        if let Err(e) = post(&s, &device, &alert) {
            eprintln!("alert not delivered: {e}");
        }
    });
}

fn keep(a: &Alerts, alert: &Alert) {
    let p = a.dir.join("alerts.jsonl");
    let mut all = read_all(&p);
    all.push(alert.clone());
    let from = all.len().saturating_sub(KEEP);
    let text: String = all[from..].iter().filter_map(|x| serde_json::to_string(x).ok()).map(|l| l + "\n").collect();
    if let Ok(mut f) = std::fs::File::create(&p) {
        let _ = f.write_all(text.as_bytes());
    }
}

fn post(s: &AlertSettings, device: &str, alert: &Alert) -> anyhow::Result<()> {
    let mut errs = vec![];
    let who = match &alert.instance {
        Some(i) => format!("{device} · {i}"),
        None => device.to_string(),
    };
    if !s.discord_url.is_empty() {
        let body = serde_json::json!({ "username": "Satellite", "content": format!("**{}** · {}", who.replace('*', ""), alert.message) });
        if let Err(e) = crate::net::post_json(&s.discord_url, &body) {
            errs.push(format!("Discord: {e}"));
        }
    }
    if !s.webhook_url.is_empty() {
        let body = serde_json::json!({ "device": device, "instance": alert.instance, "kind": alert.kind, "message": alert.message, "time": alert.time_unix, "id": alert.id });
        if let Err(e) = crate::net::post_json(&s.webhook_url, &body) {
            errs.push(format!("webhook: {e}"));
        }
    }
    if errs.is_empty() { Ok(()) } else { anyhow::bail!(errs.join("; ")) }
}

/// A test alert, sent at once; returns what went wrong, if anything.
pub fn test() -> anyhow::Result<serde_json::Value> {
    let a = A.get().ok_or_else(|| anyhow::anyhow!("alerts aren't running"))?;
    let s = settings();
    let alert = Alert { id: 0, time_unix: crate::state::now(), kind: "test".into(), instance: None, message: "A test alert from Satellite: alerts reach you here.".into() };
    let r = post(&s, &a.device, &alert);
    crate::events::send(Event::Alert(alert));
    Ok(serde_json::json!({ "discord": !s.discord_url.is_empty(), "webhook": !s.webhook_url.is_empty(), "error": r.err().map(|e| e.to_string()) }))
}

/// Disk and temperature, every sample: alerts when over the limit (again only after going back under it).
pub fn check_system(sys: &SystemStats) {
    let Some(a) = A.get() else { return };
    let s = settings();
    let trip = |key: String, over: bool, kind: &str, msg: String| {
        let mut t = a.tripped.lock().unwrap();
        let was = t.get(&key).copied().unwrap_or(false);
        if over && !was {
            drop(t);
            raise(kind, None, &msg);
            a.tripped.lock().unwrap().insert(key, true);
        } else if !over && was {
            t.insert(key, false);
        }
    };
    if s.disk_percent > 0 {
        for d in &sys.disks {
            if d.total == 0 {
                continue;
            }
            let pct = d.used as f64 * 100.0 / d.total as f64;
            trip(format!("disk:{}", d.mount), pct >= s.disk_percent as f64, "disk", format!("The disk at {} is {:.0}% full ({} GB free).", d.mount, pct, (d.total - d.used) / 1_000_000_000));
        }
    }
    if s.temp_c > 0 {
        if let Some(t) = sys.temp_c {
            // a few degrees below the limit counts as back to normal
            let was = a.tripped.lock().unwrap().get("temp").copied().unwrap_or(false);
            let over = if was { t >= s.temp_c as f32 - 5.0 } else { t >= s.temp_c as f32 };
            trip("temp".into(), over, "temperature", format!("The device is at {t:.0} °C (alert at {} °C).", s.temp_c));
        }
    }
}
