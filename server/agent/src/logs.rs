//! Each instance's console output on disk: `logs/<instance>/<day>.log` under the state folder, one file per local
//! day, as the server wrote it (with its colour codes). Reading turns it into plain text: codes removed, and a line
//! redrawn in place (a status line ending in a carriage return) kept as it last looked. Kept as many days as the
//! console-log setting says (see history.rs); a day's file stops at 256 MB.

use crate::history::{local_day, logs_dir, settings};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::Mutex;

const DAY_CAP: u64 = 256 * 1024 * 1024;

struct Open {
    day: String,
    file: File,
    bytes: u64,
    capped: bool,
}

static OPEN: Mutex<Option<HashMap<String, Open>>> = Mutex::new(None);

/// Instance ids are made by the agent (letters, digits, dashes); anything else never names a folder.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') && !id.starts_with('-')
}

fn valid_day(d: &str) -> bool {
    d.len() == 10 && d.bytes().enumerate().all(|(i, b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() })
}

fn path(id: &str, day: &str) -> Option<PathBuf> {
    (valid_id(id) && valid_day(day)).then(|| logs_dir().map(|d| d.join(id).join(format!("{day}.log")))).flatten()
}

/// Appends console output (called for everything the server prints, and the agent's notes).
pub fn write(id: &str, data: &[u8]) {
    if settings().console_days == 0 || !valid_id(id) {
        return;
    }
    let day = local_day(crate::state::now());
    let mut g = OPEN.lock().unwrap();
    let map = g.get_or_insert_with(HashMap::new);
    if map.get(id).is_none_or(|o| o.day != day) {
        map.remove(id);
        let Some(p) = path(id, &day) else { return };
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let Ok(file) = std::fs::OpenOptions::new().create(true).append(true).open(&p) else { return };
        let _ = std::fs::set_permissions(&p, std::os::unix::fs::PermissionsExt::from_mode(0o600));
        let bytes = file.metadata().map(|m| m.len()).unwrap_or(0);
        map.insert(id.to_string(), Open { day, file, bytes, capped: bytes >= DAY_CAP });
    }
    let o = map.get_mut(id).unwrap();
    if o.capped {
        return;
    }
    if o.bytes + data.len() as u64 > DAY_CAP {
        let _ = o.file.write_all(b"\r\n[satellite] this day's log is full (256 MB): the rest of the day isn't kept\r\n");
        o.capped = true;
        return;
    }
    if o.file.write_all(data).is_ok() {
        o.bytes += data.len() as u64;
    }
}

/// Stops writing an instance's log (it's being deleted).
pub fn close(id: &str) {
    if let Some(m) = OPEN.lock().unwrap().as_mut() {
        m.remove(id);
    }
}
pub fn close_all() {
    *OPEN.lock().unwrap() = None;
}

/// An instance's days, newest first, with their sizes.
pub fn list(id: &str) -> anyhow::Result<serde_json::Value> {
    if !valid_id(id) {
        anyhow::bail!("no such instance");
    }
    let dir = logs_dir().ok_or_else(|| anyhow::anyhow!("logs aren't running"))?.join(id);
    let mut days: Vec<(String, u64)> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            let d = n.strip_suffix(".log")?.to_string();
            valid_day(&d).then(|| (d, e.metadata().map(|m| m.len()).unwrap_or(0)))
        })
        .collect();
    days.sort_by(|a, b| b.0.cmp(&a.0));
    Ok(serde_json::json!({ "days": days.iter().map(|(d, b)| serde_json::json!({ "day": d, "bytes": b })).collect::<Vec<_>>(), "keep_days": settings().console_days }))
}

/// Part of a day as text: up to `max` bytes ending at `before` (the file's end if None), starting at a line.
/// Returns the text and where it starts, to read further back.
pub fn read(id: &str, day: &str, before: Option<u64>, max: u32) -> anyhow::Result<serde_json::Value> {
    let p = path(id, day).ok_or_else(|| anyhow::anyhow!("no such log"))?;
    let mut f = File::open(&p).map_err(|_| anyhow::anyhow!("there's no log for {day}"))?;
    let size = f.metadata()?.len();
    let end = before.unwrap_or(size).min(size);
    let max = (max.clamp(4096, 4 * 1024 * 1024)) as u64;
    let mut start = end.saturating_sub(max);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = vec![0u8; (end - start) as usize];
    f.read_exact(&mut buf)?;
    // from a line's beginning (unless that's the file's start)
    if start > 0 {
        if let Some(i) = buf.iter().position(|&b| b == b'\n') {
            buf.drain(..=i);
            start += i as u64 + 1;
        }
    }
    Ok(serde_json::json!({ "text": plain(&buf), "start": start, "end": end, "size": size }))
}

/// Lines containing `query` (any case), newest first, at most `max`.
pub fn search(id: &str, query: &str, max: u32) -> anyhow::Result<serde_json::Value> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        anyhow::bail!("type something to look for");
    }
    let max = max.clamp(1, 1000) as usize;
    let days: Vec<String> = list(id)?["days"].as_array().cloned().unwrap_or_default().iter().filter_map(|d| d["day"].as_str().map(String::from)).collect();
    let mut found = vec![];
    let mut truncated = false;
    'days: for day in days {
        let Some(p) = path(id, &day) else { continue };
        let Ok(f) = File::open(&p) else { continue };
        let mut hits = vec![];
        for raw in std::io::BufReader::new(f).split(b'\n').map_while(Result::ok) {
            let line = plain(&raw);
            let line = line.trim_end();
            if line.to_lowercase().contains(&q) {
                hits.push(line.to_string());
            }
        }
        // newest first within the day too
        for l in hits.into_iter().rev() {
            if found.len() >= max {
                truncated = true;
                break 'days;
            }
            found.push(serde_json::json!({ "day": day, "line": l }));
        }
    }
    Ok(serde_json::json!({ "matches": found, "truncated": truncated }))
}

/// Console bytes as plain text: escape codes out, and each line as it last looked (what came after its last
/// carriage return).
pub fn plain(raw: &[u8]) -> String {
    let mut out = Vec::with_capacity(raw.len());
    let mut line_start = 0usize;
    let mut i = 0;
    while i < raw.len() {
        let b = raw[i];
        match b {
            0x1b => {
                // ESC [ params final  /  ESC ] ... BEL or ESC \  /  ESC + one byte
                i += 1;
                match raw.get(i) {
                    Some(b'[') => {
                        i += 1;
                        while i < raw.len() && !(0x40..=0x7e).contains(&raw[i]) {
                            i += 1;
                        }
                        i += 1;
                    }
                    Some(b']') => {
                        while i < raw.len() && raw[i] != 0x07 && !(raw[i] == 0x1b && raw.get(i + 1) == Some(&b'\\')) {
                            i += 1;
                        }
                        i += if raw.get(i) == Some(&0x1b) { 2 } else { 1 };
                    }
                    Some(_) => i += 1,
                    None => {}
                }
                continue;
            }
            b'\r' => {
                // "\r\n" is a line end, and so is a "\r" at the very end; a "\r" with more after it redraws the line
                if raw.get(i + 1).is_some_and(|&n| n != b'\n') {
                    out.truncate(line_start);
                }
            }
            b'\n' => {
                out.push(b'\n');
                line_start = out.len();
            }
            0x08 => {
                if out.len() > line_start {
                    out.pop();
                }
            }
            b'\t' => out.push(b),
            b if b < 0x20 || b == 0x7f => {}
            _ => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text() {
        assert_eq!(plain(b"\x1b[2m[satellite] started\x1b[0m\r\nhello\r\n"), "[satellite] started\nhello\n");
        // a status line redrawn three times: only its last look stays
        assert_eq!(plain(b"fps 60\rfps 61\rfps 62\nnext\n"), "fps 62\nnext\n");
        assert_eq!(plain(b"\x1b]0;title\x07text\n"), "text\n");
        assert_eq!(plain(b"ab\x08c\n"), "ac\n");
        // a line on its own (as search reads them) keeps its text
        assert_eq!(plain(b"\x1b[2m[satellite] limits\x1b[0m\r"), "[satellite] limits");
    }

    #[test]
    fn names() {
        assert!(valid_id("main-2") && !valid_id("../x") && !valid_id("") && !valid_id("a/b"));
        assert!(valid_day("2026-12-21") && !valid_day("2026-12-2x") && !valid_day("../../etc"));
    }
}
