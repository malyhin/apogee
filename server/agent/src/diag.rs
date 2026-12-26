//! A diagnostics bundle for bug reports: what the device is and runs, how it's set up, and its recent logs.
//! Secrets stay out: no passwords, keys, pairing codes or webhook addresses.

use crate::Agent;
use std::sync::Arc;

fn tail(path: &std::path::Path, lines: usize) -> Vec<String> {
    let t = std::fs::read_to_string(path).unwrap_or_default();
    let all: Vec<&str> = t.lines().collect();
    all[all.len().saturating_sub(lines)..].iter().map(|s| s.to_string()).collect()
}

pub fn bundle(agent: &Arc<Agent>) -> serde_json::Value {
    let cfg = &agent.cfg;
    let reg = crate::instances::reg();
    let instances: Vec<serde_json::Value> = reg
        .all()
        .iter()
        .map(|s| {
            let spec = s.spec();
            serde_json::json!({
                "spec": spec,
                "status": s.status(),
                "build": crate::steam::installed(&s.dir()),
                "backups": crate::backups::list(&s.id).len(),
                "folder_exists": s.dir().is_dir(),
            })
        })
        .collect();
    let journal = std::process::Command::new("journalctl")
        .args(["-u", "satellite-agent", "-n", "300", "--no-pager", "-o", "short-iso"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).lines().map(String::from).collect::<Vec<_>>())
        .unwrap_or_else(|| vec!["(the agent's journal can't be read here)".into()]);
    let units: Vec<serde_json::Value> = [crate::setup::UNIT_PATH, crate::update::UNIT_UPDATE_PATH, crate::update::UNIT_UPDATE, crate::update::UNIT_ROLLBACK, crate::update::UNIT_SANDBOX_SOCKET, crate::update::UNIT_SANDBOX]
        .iter()
        .map(|u| serde_json::json!({ "path": u, "exists": std::path::Path::new(u).exists() }))
        .collect();
    let uname = std::process::Command::new("uname").arg("-a").output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    serde_json::json!({
        "created_unix": crate::state::now(),
        "agent": agent.info(),
        "kernel": uname,
        "config": { "listen": cfg.listen, "mode": cfg.mode, "state_dir": cfg.state_dir, "announce": cfg.announce },
        "instances_root": reg.root(),
        "instances": instances,
        "limits": crate::limits::support(),
        "history": crate::history::report(),
        "alerts": crate::alerts::settings_shown(),
        "recent_alerts": crate::alerts::list(0).into_iter().rev().take(30).collect::<Vec<_>>(),
        "schedules": crate::schedule::list(),
        "update": crate::update::last_update(&cfg.state_dir),
        "units": units,
        "memory_page_size": crate::setup::page_size(),
        "journal": journal,
        "audit": tail(&cfg.state_dir.join("audit.log"), 200),
    })
}
