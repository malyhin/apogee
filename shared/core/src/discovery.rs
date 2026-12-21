//! Finding agents on the local network (mDNS / DNS-SD, the same mechanism printers and Chromecasts use).

use serde::Serialize;
use std::time::Duration;

#[derive(Debug, Clone, Serialize)]
pub struct Found {
    pub name: String,
    pub host: String,
    pub addrs: Vec<String>,
    pub port: u16,
    pub fingerprint: String,
    pub mode: String,
    pub version: String,
}

impl Found {
    /// The address to connect to: the first IPv4 address if there is one.
    pub fn addr(&self) -> String {
        let ip = self.addrs.iter().find(|a| !a.contains(':')).or(self.addrs.first()).cloned().unwrap_or_else(|| self.host.trim_end_matches('.').to_string());
        if ip.contains(':') {
            format!("[{ip}]:{}", self.port)
        } else {
            format!("{ip}:{}", self.port)
        }
    }
}

/// Starts browsing; `on_found` is called (from a background thread) for every device that answers, including
/// repeats. Keep the returned daemon alive for as long as browsing should continue.
pub fn browse(on_found: impl Fn(Found) + Send + 'static) -> anyhow::Result<mdns_sd::ServiceDaemon> {
    let d = mdns_sd::ServiceDaemon::new()?;
    let rx = d.browse(satellite_proto::MDNS_SERVICE)?;
    std::thread::spawn(move || {
        while let Ok(ev) = rx.recv() {
            if let mdns_sd::ServiceEvent::ServiceResolved(info) = ev {
                let prop = |k: &str| info.get_property_val_str(k).unwrap_or_default().to_string();
                let name = info.get_fullname().trim_end_matches(satellite_proto::MDNS_SERVICE).trim_end_matches('.').to_string();
                on_found(Found {
                    name,
                    host: info.get_hostname().to_string(),
                    addrs: info.get_addresses().iter().map(|a| a.to_string()).collect(),
                    port: info.get_port(),
                    fingerprint: prop("fp"),
                    mode: prop("mode"),
                    version: prop("v"),
                });
            }
        }
    });
    Ok(d)
}

/// Browses for `secs` and returns what answered (deduplicated by fingerprint).
pub fn scan(secs: u64) -> anyhow::Result<Vec<Found>> {
    let found = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Found>::new()));
    let f2 = found.clone();
    let d = browse(move |x| {
        let mut v = f2.lock().unwrap();
        v.retain(|y| y.fingerprint != x.fingerprint);
        v.push(x);
    })?;
    std::thread::sleep(Duration::from_secs(secs));
    let _ = d.shutdown();
    let v = found.lock().unwrap().clone();
    Ok(v)
}
