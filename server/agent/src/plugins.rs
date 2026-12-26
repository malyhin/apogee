//! The plugins of a server with Carbon (see mods.rs): source files in carbon/plugins, which Carbon compiles and
//! loads as soon as they're there, also while people play.
//!
//! Turning one off moves it to carbon/plugins/backups, as Carbon's own `c.uninstallplugin` does, so it stays off
//! after a restart. Replacing one keeps the version before it in carbon/old-plugins/<name>/ (the last few), to go
//! back to. Their settings (carbon/configs) and data (carbon/data) are never touched.

use crate::files::Files;
use crate::mods::{need_carbon, on_disk, owner, read_settings, tell, write_whole};
use crate::server::Server;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const ON: &str = "carbon/plugins";
const OFF: &str = "carbon/plugins/backups";
const OLD: &str = "carbon/old-plugins";
/// Uploads wait here to be checked: Carbon would load them from its own folder at once.
const INBOX: &str = ".apogee-plugins";
/// Versions kept of each plugin, besides the one in use.
const KEEP_OLD: usize = 3;
const MAX_PLUGIN: u64 = 8 * 1024 * 1024;

/* ---------------- what a plugin says about itself ---------------- */

#[derive(Debug, Default, Clone, PartialEq)]
struct Info {
    /// The class: what Carbon knows it by, and what its file has to be called.
    class: String,
    title: String,
    author: String,
    version: String,
    description: String,
}

#[derive(Debug, PartialEq)]
enum Token {
    Word(String),
    Text(String),
    Sign(char),
}

/// Just enough of C#'s words, texts and signs to read a plugin's attributes, skipping comments.
struct Lexer<'a> {
    rest: std::iter::Peekable<std::str::Chars<'a>>,
    line_start: bool,
}

impl Iterator for Lexer<'_> {
    type Item = Token;

    fn next(&mut self) -> Option<Token> {
        loop {
            let c = self.rest.next()?;
            let first = std::mem::replace(&mut self.line_start, false);
            match c {
                '\n' => self.line_start = true,
                c if c.is_whitespace() || c == '\u{feff}' => self.line_start = first,
                // #region Don't, #define X: a line of its own
                '#' if first => self.skip_line(),
                '/' if self.rest.peek() == Some(&'/') => self.skip_line(),
                '/' if self.rest.peek() == Some(&'*') => {
                    self.rest.next();
                    let mut last = ' ';
                    for c in self.rest.by_ref() {
                        if last == '*' && c == '/' {
                            break;
                        }
                        last = c;
                    }
                }
                '@' if self.rest.peek() == Some(&'"') => {
                    self.rest.next();
                    let mut s = String::new();
                    while let Some(c) = self.rest.next() {
                        if c == '"' && self.rest.next_if_eq(&'"').is_none() {
                            break;
                        }
                        s.push(c);
                    }
                    return Some(Token::Text(s));
                }
                '"' | '\'' => {
                    let mut s = String::new();
                    while let Some(x) = self.rest.next() {
                        match x {
                            '\\' => s.extend(self.rest.next()),
                            x if x == c || x == '\n' => break,
                            x => s.push(x),
                        }
                    }
                    return Some(Token::Text(s));
                }
                c if c.is_alphanumeric() || c == '_' => {
                    let mut s = c.to_string();
                    while let Some(c) = self.rest.next_if(|c| c.is_alphanumeric() || *c == '_') {
                        s.push(c);
                    }
                    return Some(Token::Word(s));
                }
                c => return Some(Token::Sign(c)),
            }
        }
    }
}

impl Lexer<'_> {
    fn skip_line(&mut self) {
        while self.rest.next_if(|c| *c != '\n').is_some() {}
    }
}

/// Reads `[Info("Title", "Author", "1.0.0")]`, `[Description("…")]` and the name of the class they're on. None if
/// the text has no such class: then it isn't a plugin.
fn plugin_info(source: &str) -> Option<Info> {
    let mut info: Option<Info> = None;
    let mut before = Token::Sign(';');
    let mut lex = Lexer { rest: source.chars().peekable(), line_start: true };
    while let Some(t) = lex.next() {
        let attribute = matches!(before, Token::Sign('[' | ',' | '.'));
        match &t {
            Token::Word(w) if attribute && (w == "Info" || w == "Description") => {
                let mut texts = vec![];
                if lex.next() == Some(Token::Sign('(')) {
                    for t in lex.by_ref() {
                        match t {
                            Token::Text(s) => texts.push(s),
                            Token::Sign(')') => break,
                            _ => {}
                        }
                    }
                }
                let mut texts = texts.into_iter();
                let mut text = || texts.next().unwrap_or_default().trim().chars().take(300).collect::<String>();
                if w == "Info" {
                    let i = info.get_or_insert_with(Info::default);
                    (i.title, i.author, i.version) = (text(), text(), text());
                } else {
                    info.get_or_insert_with(Info::default).description = text();
                }
            }
            Token::Word(w) if w == "class" => {
                if let (Some(i), Some(Token::Word(name))) = (info.take(), lex.next()) {
                    // a Description alone can be on anything
                    if !i.title.is_empty() && name.is_ascii() && name.len() <= 100 {
                        return Some(Info { class: name, ..i });
                    }
                }
            }
            _ => {}
        }
        before = t;
    }
    None
}

/* ---------------- the files ---------------- */

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Source,
    /// A plugin of several source files, zipped.
    Zip,
}

fn kind(name: &str) -> Option<Kind> {
    let n = name.to_ascii_lowercase();
    if n.ends_with(".cs") {
        Some(Kind::Source)
    } else if n.ends_with(".cszip") {
        Some(Kind::Zip)
    } else {
        None
    }
}

/// How Carbon compares a file's name with its class: capitals, spaces, dots, dashes and underscores don't count.
fn same_name(file: &str) -> String {
    let stem = file.rsplit_once('.').map_or(file, |x| x.0);
    stem.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// A plugin's file name as the manager gives it: one of ours to touch.
fn check_file(name: &str) -> anyhow::Result<()> {
    if kind(name).is_none() || name.starts_with('.') || name.contains(['/', '\\', '"', '\n', '\r', '\0']) || name.len() > 150 {
        anyhow::bail!("{name:?} isn't a plugin's file");
    }
    Ok(())
}

fn read(path: &Path) -> anyhow::Result<Vec<u8>> {
    if std::fs::metadata(path)?.len() > MAX_PLUGIN {
        anyhow::bail!("too large for a plugin");
    }
    Ok(std::fs::read(path)?)
}

fn info_of(path: &Path) -> Option<Info> {
    (kind(&path.to_string_lossy()) == Some(Kind::Source)).then(|| read(path).ok()).flatten().and_then(|d| plugin_info(&String::from_utf8_lossy(&d)))
}

/// The plugin files in a folder (none if it isn't there).
fn files_in(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| check_file(n).is_ok() && dir.join(n).is_file()).collect();
    v.sort_by_key(|n| n.to_lowercase());
    v
}

fn unix(md: &std::fs::Metadata) -> u64 {
    crate::files::mtime_ms(md) / 1000
}

/// The versions kept of a plugin, newest first: (path, version). Named <when>-<version>.<cs or cszip>.
fn old_versions(dir: &Path, file: &str) -> Vec<(PathBuf, String)> {
    let d = dir.join(OLD).join(same_name(file));
    let mut v: Vec<(u64, PathBuf, String)> = std::fs::read_dir(&d)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            let (when, version) = n.rsplit_once('.')?.0.split_once('-')?;
            Some((when.parse().ok()?, e.path(), version.to_string()))
        })
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    v.into_iter().map(|(_, p, v)| (p, v)).collect()
}

/// Keeps a copy of a plugin that's about to be replaced, and drops the oldest ones past KEEP_OLD.
fn keep_old(dir: &Path, path: &Path) -> anyhow::Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let version: String = info_of(path).map(|i| i.version).unwrap_or_default().chars().filter(|c| c.is_ascii_alphanumeric() || ".+_".contains(*c)).take(30).collect();
    let d = dir.join(OLD).join(same_name(&name));
    std::fs::create_dir_all(&d)?;
    let ext = if kind(&name) == Some(Kind::Zip) { "cszip" } else { "cs" };
    // in milliseconds, so two in a second keep their order
    let when = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis();
    write_whole(&d.join(format!("{when}-{}.{ext}", if version.is_empty() { "unknown" } else { &version })), &read(path)?)?;
    for (p, _) in old_versions(dir, &name).into_iter().skip(KEEP_OLD) {
        let _ = std::fs::remove_file(p);
    }
    Ok(())
}

/// Where a plugin is: its path, and whether it's on. By name, as Carbon compares them.
fn find(dir: &Path, file: &str) -> Option<(PathBuf, bool)> {
    [(ON, true), (OFF, false)].into_iter().find_map(|(d, on)| files_in(&dir.join(d)).into_iter().find(|n| same_name(n) == same_name(file)).map(|n| (dir.join(d).join(n), on)))
}

/// Checks one uploaded file and puts it in place. Returns { file, title, version, from, off }.
fn add_one(dir: &Path, upload: &Path) -> anyhow::Result<Value> {
    let name = upload.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let kind = kind(&name).ok_or_else(|| match name.rsplit('.').next().unwrap_or("").to_lowercase().as_str() {
        "dll" => anyhow::anyhow!("that's an extension or a library, not a plugin: put it in carbon/extensions from Files, if you trust it"),
        "json" => anyhow::anyhow!("that's a settings or data file: put it in carbon/configs or carbon/data from Files"),
        "zip" | "rar" | "7z" => anyhow::anyhow!("unpack it first, and drop the .cs file inside it"),
        _ => anyhow::anyhow!("a plugin is a .cs file"),
    })?;
    let data = read(upload)?;
    let (file, info) = match kind {
        Kind::Source => {
            let text = String::from_utf8_lossy(&data);
            let info = plugin_info(&text).ok_or_else(|| {
                if text.trim_start().starts_with('<') {
                    anyhow::anyhow!("that's a web page, not the plugin: use the site's download button")
                } else {
                    anyhow::anyhow!("it isn't a plugin (there's no [Info(…)] with a class in it)")
                }
            })?;
            // a browser's "Kits (1).cs" wouldn't load: the file is named after its class
            (format!("{}.cs", info.class), info)
        }
        Kind::Zip => {
            check_file(&name)?;
            let z = zip::ZipArchive::new(std::io::Cursor::new(&data)).map_err(|_| anyhow::anyhow!("it's damaged, or not a .cszip"))?;
            if !z.file_names().flatten().any(|n| n.to_lowercase().ends_with(".cs")) {
                anyhow::bail!("there's no plugin source (.cs) in it");
            }
            (name.clone(), Info { title: name.trim_end_matches(".cszip").to_string(), ..Default::default() })
        }
    };
    let there = find(dir, &file);
    let mut from = None;
    let mut target = dir.join(ON).join(&file);
    let mut on = true;
    if let Some((path, is_on)) = &there {
        from = Some(info_of(path).map(|i| i.version).unwrap_or_default());
        // the same file again: nothing to keep
        if read(path)? != data {
            keep_old(dir, path)?;
        }
        // one that's off stays off
        on = *is_on;
        target = path.with_file_name(&file);
    }
    std::fs::create_dir_all(dir.join(ON))?;
    write_whole(&target, &data)?;
    if let Some((path, _)) = there.filter(|(p, _)| *p != target) {
        let _ = std::fs::remove_file(path);
    }
    Ok(json!({ "file": file, "title": info.title, "version": info.version, "from": from, "off": !on }))
}

/* ---------------- what the manager asks for ---------------- */

/// What the running server says about its plugins, by file name (as `same_name`): state, errors and figures.
fn live_states(reply: &str) -> Option<std::collections::HashMap<String, Value>> {
    let v: Value = serde_json::from_str(reply).ok()?;
    let base = |p: &Value| p.as_str().and_then(|p| p.rsplit(['/', '\\']).next()).map(same_name);
    let mut out = std::collections::HashMap::new();
    for p in v["Unloaded"].as_array().into_iter().flatten() {
        out.extend(base(p).map(|n| (n, json!({ "state": "unloaded" }))));
    }
    for p in v["Plugins"].as_array().into_iter().flatten().flat_map(|k| k["Plugins"].as_array().into_iter().flatten()) {
        let secs = |k: &str| p[k].as_str().map(timespan_ms);
        let state = json!({ "state": "loaded", "hook_ms": secs("TotalHookTime"), "memory": p["TotalMemoryUsed"].as_f64().map(|m| m as u64), "exceptions": p["TotalHookExceptions"], "uptime_secs": p["Uptime"].as_f64().map(|u| u as u64) });
        out.extend(base(&p["FileName"]).map(|n| (n, state)));
    }
    // a plugin whose new version doesn't compile can still run its old one
    for f in v["Failed"].as_array().into_iter().flatten() {
        let errors: Vec<Value> = f["Errors"].as_array().into_iter().flatten().take(20).map(|e| json!({ "message": e["Message"], "line": e["Line"], "code": e["Number"] })).collect();
        if let Some(n) = base(&f["File"]) {
            let still = out.get(&n).is_some_and(|s| s["state"] == "loaded");
            out.insert(n, json!({ "state": "failed", "errors": errors, "old_runs": still }));
        }
    }
    Some(out)
}

/// "00:00:01.2500000" (or with days: "1.02:00:00") in milliseconds.
fn timespan_ms(t: &str) -> f64 {
    let (h, rest) = t.split_once(':').unwrap_or(("0", t));
    let (m, s) = rest.split_once(':').unwrap_or(("0", rest));
    let (d, h) = h.split_once('.').unwrap_or(("0", h));
    let n = |x: &str| x.parse::<f64>().unwrap_or(0.0);
    (((n(d) * 24.0 + n(h)) * 60.0 + n(m)) * 60.0 + n(s)) * 1000.0
}

/// Every plugin, on or off: { plugins: [{ file, name, title, author, version, description, on, size, modified_unix,
/// path, config, previous, state, errors?, … }], live }. `live`: whether the running server was asked; the states
/// (loaded, failed, unloaded, waiting) are only known then.
pub async fn list(s: &Arc<Server>, files: &Files) -> anyhow::Result<Value> {
    need_carbon(s)?;
    let dir = s.dir();
    let shown = Files { mode: files.mode, root: files.root.clone(), trash_fallback: files.trash_fallback.clone() };
    let mut plugins = on_disk(owner(s)?, move || {
        let mut v = vec![];
        for (folder, on) in [(ON, true), (OFF, false)] {
            for file in files_in(&dir.join(folder)) {
                let path = dir.join(folder).join(&file);
                let Ok(md) = std::fs::metadata(&path) else { continue };
                let i = info_of(&path);
                let stem = file.rsplit_once('.').map_or("", |x| x.0).to_string();
                let name = i.as_ref().map_or(stem, |i| i.class.clone());
                let config = dir.join(format!("carbon/configs/{name}.json"));
                let i = i.unwrap_or_default();
                v.push(json!({
                    "file": file, "name": name, "on": on, "size": md.len(), "modified_unix": unix(&md),
                    "title": if i.title.is_empty() { &name } else { &i.title }, "author": i.author, "version": i.version, "description": i.description,
                    "path": shown.shown(&path),
                    "config": config.is_file().then(|| shown.shown(&config)),
                    "previous": old_versions(&dir, &file).first().map(|(_, v)| v.clone()),
                }));
            }
        }
        Ok(v)
    })
    .await?;
    let live = match crate::rcon::of(s) {
        Ok((port, pw)) => crate::rcon::command(port, &pw, "c.plugins -j", 6).await.ok().and_then(|r| live_states(&r)),
        Err(_) => None,
    };
    if let Some(states) = &live {
        for p in plugins.iter_mut().filter(|p| p["on"] == true) {
            let state = states.get(&same_name(p["file"].as_str().unwrap_or_default())).cloned().unwrap_or_else(|| json!({ "state": "waiting" }));
            for (k, v) in state.as_object().into_iter().flatten() {
                p[k] = v.clone();
            }
        }
    }
    plugins.sort_by_key(|p| p["title"].as_str().unwrap_or_default().to_lowercase());
    Ok(json!({ "plugins": plugins, "live": live.is_some() }))
}

/// Carbon loads and unloads plugins by itself when their files change, unless that's turned off in its settings:
/// then it has to be told.
fn by_itself(dir: &Path) -> bool {
    !matches!(read_settings(dir), Ok(Some((v, _))) if v["Watchers"]["ScriptWatchers"] == false)
}

/// Tells a Carbon that isn't watching to load a plugin from its file, new or changed. Not with c.reload: that does
/// nothing, without a word, while it thinks the plugin is still starting.
async fn load_now(s: &Server, file: &str) {
    let _ = tell(s, &format!("c.load {}", crate::rcon::quote(file.rsplit_once('.').map_or(file, |x| x.0)))).await;
}

/// Adds what was uploaded into `from`. { added: [{ file, title, version, from, off }], refused: [{ file, why }] }.
pub async fn add(s: &Arc<Server>, files: &Files, from: &str) -> anyhow::Result<Value> {
    need_carbon(s)?;
    let dir = s.dir();
    let from = files.resolve(from, true)?;
    let inbox = dir.canonicalize()?.join(INBOX);
    if from.parent() != Some(inbox.as_path()) || !from.is_dir() {
        anyhow::bail!("plugins are uploaded into a folder in {INBOX} first");
    }
    let r = on_disk(owner(s)?, move || {
        let (mut added, mut refused) = (vec![], vec![]);
        let mut names: Vec<_> = std::fs::read_dir(&from)?.flatten().map(|e| e.path()).collect();
        names.sort();
        for p in names {
            match if p.is_file() { add_one(&dir, &p) } else { Err(anyhow::anyhow!("drop the plugin files, not a folder")) } {
                Ok(v) => added.push(v),
                Err(e) => refused.push(json!({ "file": p.file_name().unwrap_or_default().to_string_lossy(), "why": e.to_string() })),
            }
        }
        let _ = std::fs::remove_dir_all(&from);
        // only if nothing else is being uploaded
        let _ = std::fs::remove_dir(&inbox);
        Ok((json!({ "added": added, "refused": refused }), by_itself(&dir)))
    })
    .await?;
    if !r.1 && s.pid().is_some() {
        for a in r.0["added"].as_array().into_iter().flatten().filter(|a| a["off"] == false) {
            load_now(s, a["file"].as_str().unwrap_or_default()).await;
        }
    }
    Ok(r.0)
}

/// See `Op::PluginAction`. "remove" answers { items: [{ from, to }] }, to undo it.
pub async fn action(s: &Arc<Server>, files: &Files, file: &str, action: &str) -> anyhow::Result<Value> {
    need_carbon(s)?;
    check_file(file)?;
    let (dir, ids) = (s.dir(), owner(s)?);
    let (d, f) = (dir.clone(), file.to_string());
    let (path, on, name, by_itself) = on_disk(ids, move || {
        let (path, on) = find(&d, &f).ok_or_else(|| anyhow::anyhow!("there's no plugin {f} any more"))?;
        let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let name = info_of(&path).map_or(stem, |i| i.class);
        Ok((path, on, name, by_itself(&d)))
    })
    .await?;
    let file = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let up = s.pid().is_some();
    let quoted = crate::rcon::quote(&name);
    // before its file goes: Carbon looks for it
    if up && on && !by_itself && ["off", "remove"].contains(&action) {
        let _ = tell(s, &format!("c.unload {quoted}")).await;
    }
    let mut answer = Value::Null;
    match action {
        "reload" => {
            if !up {
                anyhow::bail!("{} isn't running: its plugins load when it starts", s.name());
            }
            if !on {
                anyhow::bail!("{name} is off: turn it on first");
            }
            // watching, it has compiled the file already: this only starts the plugin again
            if by_itself {
                tell(s, &format!("c.reload {quoted}")).await?;
            } else {
                load_now(s, &file).await;
            }
        }
        "on" | "off" => {
            if on != (action == "on") {
                let file = file.clone();
                let to = dir.join(if on { OFF } else { ON });
                on_disk(ids, move || {
                    std::fs::create_dir_all(&to)?;
                    let to = to.join(&file);
                    // one of that name left there by hand or by Carbon: kept as an old version
                    if to.exists() {
                        keep_old(&dir, &to)?;
                    }
                    Ok(std::fs::rename(&path, &to)?)
                })
                .await?;
            }
        }
        "previous" => {
            let file = file.clone();
            answer = on_disk(ids, move || {
                let (old, version) = old_versions(&dir, &file).into_iter().next().ok_or_else(|| anyhow::anyhow!("no earlier version of {file} is kept"))?;
                let data = read(&old)?;
                keep_old(&dir, &path)?;
                write_whole(&path, &data)?;
                let _ = std::fs::remove_file(&old);
                Ok(json!({ "version": version }))
            })
            .await?;
        }
        "remove" => answer = files.trash(&[files.shown(&path)])?,
        a => anyhow::bail!("unknown action {a:?}"),
    }
    if up && !by_itself && (action == "on" || action == "previous" && on) {
        load_now(s, &file).await;
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(class: &str, version: &str) -> String {
        format!("using Oxide.Core;\nnamespace Oxide.Plugins\n{{\n    [Info(\"The {class}\", \"someone\", \"{version}\")]\n    [Description(\"Does things\")]\n    public class {class} : RustPlugin {{ }}\n}}\n")
    }

    #[test]
    fn reads_what_a_plugin_says() {
        let i = plugin_info(&source("Kits", "4.0.3")).unwrap();
        assert_eq!(i, Info { class: "Kits".into(), title: "The Kits".into(), author: "someone".into(), version: "4.0.3".into(), description: "Does things".into() });
        // one bracket for both, the full name, comments, regions, other classes and attributes in between
        let odd = "\u{feff}#region Don't\n/* class Old [Info(\"no\", \"no\", \"0\")] */\n// class Nope\n#endregion\n[JsonObject] class Helper { char q = '\"'; string s = \"class X\"; }\n\
                   [Oxide.Core.Plugins.Info( \"A \\\"B\\\"\" , @\"C:\\x \"\"y\"\"\", \"1.2\" ), Description(\"d\")]\n[Obsolete(\"class Wrong\")]\ninternal sealed class My_Plugin<T> : Base {}";
        let i = plugin_info(odd).unwrap();
        assert_eq!((i.class.as_str(), i.title.as_str(), i.author.as_str(), i.version.as_str(), i.description.as_str()), ("My_Plugin", "A \"B\"", "C:\\x \"y\"", "1.2", "d"));
        for no in ["", "<!DOCTYPE html><html class=\"x\">", "class Plain { }", "[Description(\"x\")] class Y {}", "[Info(\"a\", \"b\", \"1\")]", "[Info(", "/* unfinished", "\"unfinished"] {
            assert_eq!(plugin_info(no), None, "{no}");
        }
    }

    #[test]
    fn adds_replaces_and_keeps_old_versions() {
        let d = std::env::temp_dir().join(format!("sat-plugins-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("up")).unwrap();
        let up = |name: &str, text: &str| {
            let p = d.join("up").join(name);
            std::fs::write(&p, text).unwrap();
            add_one(&d, &p)
        };
        let version = |p: &str| info_of(&d.join(p)).unwrap().version;
        // named after its class, whatever the browser called it
        let r = up("Kits (1).cs", &source("Kits", "1.0.0")).unwrap();
        assert_eq!((r["file"].as_str(), r["from"].is_null(), r["off"].as_bool()), (Some("Kits.cs"), true, Some(false)));
        // replaced: the old one is kept; the same one again isn't
        let r = up("Kits.cs", &source("Kits", "1.1.0")).unwrap();
        assert_eq!((r["from"].as_str(), version("carbon/plugins/Kits.cs").as_str()), (Some("1.0.0"), "1.1.0"));
        up("Kits.cs", &source("Kits", "1.1.0")).unwrap();
        assert_eq!(old_versions(&d, "Kits.cs").len(), 1);
        for v in ["1.2.0", "1.3.0", "1.4.0", "1.5.0"] {
            std::thread::sleep(std::time::Duration::from_millis(3));
            up("Kits.cs", &source("Kits", v)).unwrap();
        }
        assert_eq!(old_versions(&d, "Kits.cs").iter().map(|v| v.1.as_str()).collect::<Vec<_>>(), ["1.4.0", "1.3.0", "1.2.0"]);
        // one that's off is updated where it is; one with another spelling of the name is the same plugin
        std::fs::create_dir_all(d.join(OFF)).unwrap();
        std::fs::write(d.join(OFF).join("better-chat.cs"), source("BetterChat", "1.0.0")).unwrap();
        let r = up("BetterChat.cs", &source("BetterChat", "2.0.0")).unwrap();
        assert_eq!((r["off"].as_bool(), files_in(&d.join(OFF)), files_in(&d.join(ON))), (Some(true), vec!["BetterChat.cs".to_string()], vec!["Kits.cs".to_string()]));
        // what isn't a plugin says why, and nothing is written
        for (name, text) in [("page.cs", "<html>"), ("x.dll", "MZ"), ("Kits.json", "{}"), ("a.zip", "PK"), ("b.cszip", "not a zip"), ("plain.cs", "class A {}")] {
            assert!(up(name, text).is_err(), "{name}");
        }
        assert_eq!(files_in(&d.join(ON)).len(), 1);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn only_plugin_files_can_be_named() {
        for bad in ["../start.sh", "../x.cs", "a/b.cs", ".hidden.cs", "x.json", "", "a\".cs", "a\nquit.cs"] {
            assert!(check_file(bad).is_err(), "{bad:?}");
        }
        assert!(check_file("Kits.cs").is_ok() && check_file("My Plugin.cszip").is_ok());
    }

    /// As Carbon 2.0.274 answers `c.plugins -j`.
    #[test]
    fn reads_the_servers_list() {
        let reply = r#"{"Plugins":[{"Name":"Carbon Community","IsCoreMod":true,"Plugins":[{"TotalHookTime":"00:00:00","FileName":null,"Name":"CorePlugin"}]},
            {"Name":"Scripts","Plugins":[{"TotalHookTime":"00:00:01.2500000","TotalMemoryUsed":65536.0,"TotalHookExceptions":2,"FileName":"ApogeeHello.cs","Uptime":7.9},{"TotalHookTime":"1.00:00:00","FileName":"Both.cs"}]}],
            "Unloaded":["/srv/carbon/plugins/Quiet.cs"],
            "Failed":[{"File":"/srv/carbon/plugins/ApogeeBroken.cs","Errors":[{"Number":"CS0103","Message":"The name 'X' does not exist","Column":23,"Line":6}]},{"File":"/srv/carbon/plugins/Both.cs","Errors":[]}]}"#;
        let v = live_states(reply).unwrap();
        assert_eq!(v.len(), 4);
        let hello = &v["apogeehello"];
        assert_eq!((hello["state"].as_str(), hello["hook_ms"].as_f64(), hello["memory"].as_u64(), hello["exceptions"].as_u64(), hello["uptime_secs"].as_u64()), (Some("loaded"), Some(1250.0), Some(65536), Some(2), Some(7)));
        assert_eq!((v["quiet"]["state"].as_str(), v["apogeebroken"]["state"].as_str(), v["apogeebroken"]["old_runs"].as_bool()), (Some("unloaded"), Some("failed"), Some(false)));
        assert_eq!((v["apogeebroken"]["errors"][0]["line"].as_u64(), v["both"]["old_runs"].as_bool()), (Some(6), Some(true)));
        assert_eq!(timespan_ms("1.00:00:00"), 86_400_000.0);
        assert!(live_states("Unknown command").is_none());
    }
}
