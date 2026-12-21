//! HTTPS from the device, for the few things that need the internet: agent updates (GitHub), the reachability
//! check (Steam) and alerts (webhooks). rustls with its own root certificates; blocking, so call it from
//! `spawn_blocking`.

use std::io::Read;
use std::time::Duration;

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(60))
        .redirects(5)
        .user_agent(&format!("satellite-agent/{}", env!("CARGO_PKG_VERSION")))
        .build()
}

fn err(url: &str, e: ureq::Error) -> anyhow::Error {
    let host = url.split('/').nth(2).unwrap_or(url);
    match e {
        ureq::Error::Status(code, _) => anyhow::anyhow!("{host} answered {code}"),
        ureq::Error::Transport(t) => anyhow::anyhow!("couldn't reach {host}: {t}"),
    }
}

pub fn get_json(url: &str) -> anyhow::Result<serde_json::Value> {
    agent().get(url).set("Accept", "application/json").call().map_err(|e| err(url, e))?.into_json().map_err(|e| anyhow::anyhow!("{e}"))
}

pub fn get_text(url: &str, max: u64) -> anyhow::Result<String> {
    let mut s = String::new();
    agent().get(url).call().map_err(|e| err(url, e))?.into_reader().take(max).read_to_string(&mut s)?;
    Ok(s)
}

/// Downloads to a file, at most `max` bytes, telling `progress` (done, total if known) as it goes.
pub fn download(url: &str, to: &std::path::Path, max: u64, progress: &dyn Fn(u64, Option<u64>)) -> anyhow::Result<u64> {
    let r = agent().get(url).call().map_err(|e| err(url, e))?;
    let total = r.header("Content-Length").and_then(|v| v.parse::<u64>().ok());
    if total.is_some_and(|t| t > max) {
        anyhow::bail!("{url} is larger than expected");
    }
    let mut src = r.into_reader().take(max + 1);
    let mut out = std::fs::File::create(to)?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut done = 0u64;
    loop {
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        std::io::Write::write_all(&mut out, &buf[..n])?;
        done += n as u64;
        if done > max {
            anyhow::bail!("{url} is larger than expected");
        }
        progress(done, total);
    }
    Ok(done)
}

pub fn post_json(url: &str, body: &serde_json::Value) -> anyhow::Result<()> {
    agent().post(url).timeout(Duration::from_secs(15)).send_json(body.clone()).map_err(|e| err(url, e))?;
    Ok(())
}
