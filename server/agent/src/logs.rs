//! Each instance's console output on disk: `logs/<instance>/<day>.log` under the state folder, one file per local
//! day, as the server wrote it (with its colour codes). Reading turns it into plain text: codes removed, and a line
//! redrawn in place (a status line ending in a carriage return) kept as it last looked. The status Rust redraws
//! several times a second (fps, entities, bandwidth) isn't kept. Kept as many days as the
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
static FILTERS: Mutex<Option<HashMap<String, Filter>>> = Mutex::new(None);

/// The longest unfinished line held back before it's written anyway.
const LINE_MAX: usize = 64 * 1024;

/// Leaves out Rust's status lines. Output arrives in pieces that can split a line, so it's judged a line at a time.
#[derive(Default)]
struct Filter {
    line: Vec<u8>,
    after_status: bool,
}

impl Filter {
    /// Takes more output; returns what's to be written (whole lines).
    fn feed(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = vec![];
        for part in data.split_inclusive(|&b| b == b'\n') {
            self.line.extend_from_slice(part);
            if part.ends_with(b"\n") || self.line.len() > LINE_MAX {
                let raw = std::mem::take(&mut self.line);
                let text = plain(&raw);
                match status_rest(&text) {
                    Some(rest) => {
                        self.after_status = true;
                        if !rest.is_empty() {
                            out.extend_from_slice(rest.as_bytes());
                            out.push(b'\n');
                            self.after_status = false;
                        }
                    }
                    // the empty lines drawn around the status go with it
                    None if self.after_status && text.trim().is_empty() => {}
                    None => {
                        self.after_status = false;
                        out.extend_from_slice(&raw);
                    }
                }
            }
        }
        out
    }
}

/// If a line (as plain text) is part of Rust's status, what follows the status on it (usually nothing):
/// "257fps 95gc 1h30m4s 123,154 ents, 0 slprs" and "5kb/s in, 12kb/s out [9:50] [1/10] Name [Procedural Map]".
fn status_rest(line: &str) -> Option<&str> {
    let t = line.trim_start_matches(|c: char| c.is_whitespace() || c == '>');
    let num = |w: Option<&str>, units: &[&str]| {
        w.is_some_and(|w| units.iter().any(|u| w.strip_suffix(u).is_some_and(|n| n.starts_with(|c: char| c.is_ascii_digit()) && n.bytes().all(|b| b.is_ascii_digit() || b == b',' || b == b'.'))))
    };
    const RATE: &[&str] = &["kb/s", "mb/s", "gb/s", "b/s"];
    let mut w = t.split_whitespace();
    let first = w.next();
    if num(first, RATE) {
        // the server's name ends this one, so all of it is status
        return (w.next() == Some("in,") && num(w.next(), RATE) && w.next() == Some("out")).then_some("");
    }
    if !num(first, &["fps"]) || !num(w.next(), &["gc"]) {
        return None;
    }
    let (_, after) = t.split_once(" ents,")?;
    let (sleepers, rest) = after.split_once(" slprs")?;
    if !num(Some(sleepers.trim()), &[""]) {
        return None;
    }
    let rest = rest.trim();
    Some(status_rest(rest).unwrap_or(rest))
}

/// Text without status lines, for logs written before they were left out.
fn without_status(text: &str) -> String {
    let mut f = Filter::default();
    let mut out = f.feed(text.as_bytes());
    // the last line may have no line end
    if status_rest(&String::from_utf8_lossy(&f.line)).is_none() {
        out.extend_from_slice(&f.line);
    }
    String::from_utf8_lossy(&out).into_owned()
}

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
    let data = FILTERS.lock().unwrap().get_or_insert_with(HashMap::new).entry(id.to_string()).or_default().feed(data);
    if data.is_empty() {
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
    if o.file.write_all(&data).is_ok() {
        o.bytes += data.len() as u64;
    }
}

/// Stops writing an instance's log (it's being deleted).
pub fn close(id: &str) {
    if let Some(m) = OPEN.lock().unwrap().as_mut() {
        m.remove(id);
    }
    if let Some(m) = FILTERS.lock().unwrap().as_mut() {
        m.remove(id);
    }
}
pub fn close_all() {
    *FILTERS.lock().unwrap() = None;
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
/// Returns the text and where it starts, to read further back. A part that was all status lines (in logs from before
/// they were left out) is passed over for the one before it, within reason.
pub fn read(id: &str, day: &str, before: Option<u64>, max: u32) -> anyhow::Result<serde_json::Value> {
    let p = path(id, day).ok_or_else(|| anyhow::anyhow!("no such log"))?;
    let mut f = File::open(&p).map_err(|_| anyhow::anyhow!("there's no log for {day}"))?;
    let size = f.metadata()?.len();
    let end = before.unwrap_or(size).min(size);
    let max = (max.clamp(4096, 4 * 1024 * 1024)) as u64;
    let mut part_end = end;
    for _ in 0..64 {
        let (text, start) = read_part(&mut f, part_end, max)?;
        // (a part inside one very long line doesn't move back: stop there)
        if !text.trim().is_empty() || start == 0 || start >= part_end {
            return Ok(serde_json::json!({ "text": text, "start": start, "end": end, "size": size }));
        }
        part_end = start;
    }
    Ok(serde_json::json!({ "text": "", "start": part_end, "end": end, "size": size }))
}

fn read_part(f: &mut File, end: u64, max: u64) -> anyhow::Result<(String, u64)> {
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
    Ok((without_status(&plain(&buf)), start))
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
            if line.to_lowercase().contains(&q) && status_rest(line).is_none() {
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
    fn status_left_out() {
        let status = "\x1b[37m257fps 95gc 1h30m4s   123,154 ents, 0 slprs\x1b[0m\r\n 5kb/s in, 12kb/s out [9:50] [1/10] Rust on Satellite [Procedural Map]\r\n\r\n";
        let all = format!("Saved 41,622 ents, cache(0.06)\r\n{status}Mike joined\r\n{status}{status}\r\nbye\r\n");
        // however the output is cut into pieces
        for n in [1, 7, 50, 10_000] {
            let mut f = Filter::default();
            let out: Vec<u8> = all.as_bytes().chunks(n).flat_map(|c| f.feed(c)).collect();
            assert_eq!(plain(&out), "Saved 41,622 ents, cache(0.06)\nMike joined\nbye\n", "{n}");
        }
        assert_eq!(without_status(&plain(all.as_bytes())), "Saved 41,622 ents, cache(0.06)\nMike joined\nbye\n");
        // a message on the status's own line stays; ordinary lines and blank lines aren't touched
        assert_eq!(without_status("60fps 95gc 1m 1 ents, 0 slprs  Mike joined\n"), "Mike joined\n");
        assert_eq!(without_status("60fps is fine\n\n5kb/s in total\nlast"), "60fps is fine\n\n5kb/s in total\nlast");
    }

    #[test]
    fn names() {
        assert!(valid_id("main-2") && !valid_id("../x") && !valid_id("") && !valid_id("a/b"));
        assert!(valid_day("2026-12-21") && !valid_day("2026-12-2x") && !valid_day("../../etc"));
    }
}
