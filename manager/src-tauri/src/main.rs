//! Satellite manager (desktop). The window is plain HTML/JS (../ui); this file connects it to satellite-core:
//! finding devices, pairing, logging in, requests, live stats, and terminal streams.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use satellite_core::discovery::Found;
use satellite_core::{Incoming, KnownDevice, Session, Store};
use satellite_proto::{Op, StreamKind};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, Manager, State};

mod update;

const CLIENT_NAME: &str = "Apogee";
/// The project's GitHub repository: where releases (the app's and the agent's) come from, unless the build names
/// another (SATELLITE_REPO).
const DEFAULT_REPO: &str = "malyhin/apogee";

struct Device {
    session: Arc<Session>,
    streams: Arc<Mutex<HashMap<u32, Channel<String>>>>,
}

struct App {
    store: Store,
    found: Arc<Mutex<HashMap<String, Found>>>,
    devices: tokio::sync::Mutex<HashMap<String, Arc<Device>>>,
    /// Stop switches of running uploads and downloads, by the job name the window gave them.
    stops: Mutex<HashMap<String, Arc<AtomicBool>>>,
    /// The signature of a downloaded update of the app, waiting for the restart.
    staged: Mutex<Option<String>>,
    /// The window is closed for an update, but the app isn't done.
    updating: AtomicBool,
    /// How an update went that this start is part of, for the window to tell once.
    update_news: Mutex<Option<serde_json::Value>>,
}

impl App {
    fn new_job(&self, job: &str) -> Arc<AtomicBool> {
        let s = Arc::new(AtomicBool::new(false));
        self.stops.lock().unwrap().insert(job.to_string(), s.clone());
        s
    }
    fn end_job(&self, job: &str) {
        self.stops.lock().unwrap().remove(job);
    }
}

type R<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[derive(Serialize)]
struct DeviceView {
    fingerprint: String,
    short_fp: String,
    name: String,
    addr: String,
    user: Option<String>,
    mode: Option<satellite_proto::Mode>,
    description: Option<String>,
    online: bool,
    connected: bool,
}

#[derive(Serialize)]
struct DeviceList {
    known: Vec<DeviceView>,
    /// On the network but not paired with this manager.
    nearby: Vec<Found>,
}

#[tauri::command]
async fn list_devices(app: State<'_, App>) -> R<DeviceList> {
    let found = app.found.lock().unwrap().clone();
    let connected = app.devices.lock().await;
    let known: Vec<DeviceView> = app
        .store
        .devices()
        .into_iter()
        .map(|d| DeviceView {
            short_fp: satellite_proto::short_fp(&d.fingerprint),
            online: found.contains_key(&d.fingerprint) || connected.contains_key(&d.fingerprint),
            connected: connected.contains_key(&d.fingerprint),
            fingerprint: d.fingerprint,
            name: d.name,
            addr: d.addr,
            user: d.user,
            mode: d.mode,
            description: d.description,
        })
        .collect();
    let nearby = found.values().filter(|f| !known.iter().any(|k| k.fingerprint == f.fingerprint)).cloned().collect();
    Ok(DeviceList { known, nearby })
}

#[derive(Serialize)]
struct Probe {
    name: String,
    words: String,
    setup_done: bool,
    fingerprint: String,
    short_fp: String,
    mode: Option<satellite_proto::Mode>,
    os: String,
    arch: String,
    has_users: bool,
    known: bool,
}

fn normalize_addr(addr: &str) -> String {
    let a = addr.trim();
    if a.contains(':') && !a.ends_with(']') { a.to_string() } else { format!("{a}:{}", satellite_proto::DEFAULT_PORT) }
}

/// Looks at a device before pairing: what it is, and whether it already has an account.
#[tauri::command]
async fn probe(app: State<'_, App>, addr: String) -> R<Probe> {
    let addr = normalize_addr(&addr);
    let (s, _rx) = Session::connect(&addr, &app.store.identity, None, CLIENT_NAME).await.map_err(err)?;
    Ok(Probe {
        name: s.agent.name.clone(),
        words: s.agent.words.clone(),
        setup_done: s.agent.setup_done,
        short_fp: satellite_proto::short_fp(&s.device_fp),
        fingerprint: s.device_fp.clone(),
        mode: s.agent.mode,
        os: s.agent.os.clone(),
        arch: s.agent.arch.clone(),
        has_users: s.has_users,
        known: s.known,
    })
}

/// Pairs with the code shown on the device, then creates the account (new device) or logs in.
#[tauri::command]
async fn pair(handle: AppHandle, app: State<'_, App>, addr: String, code: String, user: String, password: String, description: Option<String>) -> R<String> {
    let addr = normalize_addr(&addr);
    let (s, rx) = Session::connect(&addr, &app.store.identity, None, CLIENT_NAME).await.map_err(err)?;
    if !s.known {
        s.pair(&code).await.map_err(err)?;
    }
    if s.has_users {
        s.login(&user, &password).await.map_err(err)?;
    } else {
        s.setup_user(&user, &password).await.map_err(err)?;
    }
    let fp = s.device_fp.clone();
    // pairing again keeps the description it had, unless a new one was typed
    let description = description
        .map(|t| t.trim().chars().take(satellite_core::DESCRIPTION_MAX).collect::<String>())
        .filter(|t| !t.is_empty())
        .or_else(|| app.store.device(&fp).and_then(|d| d.description));
    app.store
        .save_device(KnownDevice { fingerprint: fp.clone(), name: s.agent.name.clone(), addr, user: Some(user), mode: s.agent.mode, paired_unix: now(), description })
        .map_err(err)?;
    attach(&handle, &app, s, rx).await;
    Ok(fp)
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Connects to a paired device (pinned to its identity) and logs in.
#[tauri::command]
async fn connect(handle: AppHandle, app: State<'_, App>, fingerprint: String, password: String) -> R<serde_json::Value> {
    let mut d = app.store.device(&fingerprint).ok_or("unknown device")?;
    // the device may have a new address since last time: prefer what the network says now
    let fresh = app.found.lock().unwrap().get(&fingerprint).map(|f| f.addr());
    let mut last = String::new();
    for addr in fresh.iter().chain(std::iter::once(&d.addr)) {
        match Session::connect(addr, &app.store.identity, Some(fingerprint.clone()), CLIENT_NAME).await {
            Ok((s, rx)) => {
                let user = d.user.clone().unwrap_or_default();
                s.login(&user, &password).await.map_err(err)?;
                let info = serde_json::to_value(&s.agent).map_err(err)?;
                d.addr = addr.clone();
                d.name = s.agent.name.clone();
                d.mode = s.agent.mode;
                let _ = app.store.save_device(d);
                attach(&handle, &app, s, rx).await;
                return Ok(info);
            }
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}

/// Keeps a logged-in session: forwards its events to the window and terminal output to the open terminals.
async fn attach(handle: &AppHandle, app: &App, s: Session, mut rx: tokio::sync::mpsc::Receiver<Incoming>) {
    let fp = s.device_fp.clone();
    let session = Arc::new(s);
    let streams: Arc<Mutex<HashMap<u32, Channel<String>>>> = Default::default();
    let dev = Arc::new(Device { session: session.clone(), streams: streams.clone() });
    if let Some(old) = app.devices.lock().await.insert(fp.clone(), dev) {
        drop(old);
    }
    let _ = session.request(Op::Stats { on: true }).await;
    let h = handle.clone();
    tauri::async_runtime::spawn(async move {
        while let Some(m) = rx.recv().await {
            match m {
                Incoming::Data(id, d) => {
                    let ch = streams.lock().unwrap().get(&id).cloned();
                    if let Some(ch) = ch {
                        let _ = ch.send(B64.encode(d));
                    }
                }
                Incoming::Event(ev) => {
                    let _ = h.emit("device-event", serde_json::json!({ "fp": fp, "ev": ev }));
                }
                Incoming::StreamClosed(id, reason) => {
                    streams.lock().unwrap().remove(&id);
                    let _ = h.emit("stream-closed", serde_json::json!({ "fp": fp, "id": id, "reason": reason }));
                }
                Incoming::Closed(reason) => {
                    let st = h.state::<App>();
                    let mut d = st.devices.lock().await;
                    if d.get(&fp).is_some_and(|x| Arc::ptr_eq(&x.session, &session)) {
                        d.remove(&fp);
                    }
                    let _ = h.emit("device-event", serde_json::json!({ "fp": fp, "ev": { "kind": "closed", "reason": reason } }));
                    break;
                }
            }
        }
    });
}

async fn device(app: &App, fp: &str) -> R<Arc<Device>> {
    app.devices.lock().await.get(fp).cloned().ok_or_else(|| "not connected".to_string())
}

#[tauri::command]
async fn disconnect(app: State<'_, App>, fingerprint: String) -> R<()> {
    app.devices.lock().await.remove(&fingerprint);
    Ok(())
}

#[tauri::command]
async fn forget(app: State<'_, App>, fingerprint: String) -> R<()> {
    app.devices.lock().await.remove(&fingerprint);
    app.store.forget_device(&fingerprint).map_err(err)
}

/// Sets a device's description (empty text clears it). Kept on this PC only.
#[tauri::command]
fn set_description(handle: AppHandle, app: State<'_, App>, fingerprint: String, description: String) -> R<()> {
    app.store.set_description(&fingerprint, &description).map_err(err)?;
    let _ = handle.emit("devices-changed", ());
    Ok(())
}

/// The app's settings (settings.json in the manager's folder), as the window last saved them.
#[tauri::command]
fn get_settings(app: State<'_, App>) -> serde_json::Value {
    app.store.settings()
}

#[tauri::command]
fn save_settings(app: State<'_, App>, settings: serde_json::Value) -> R<()> {
    app.store.save_settings(&settings).map_err(err)
}

/// Any request (see satellite_proto::Op), e.g. {"op":"server_start"}.
#[tauri::command]
async fn request(app: State<'_, App>, fingerprint: String, op: serde_json::Value) -> R<serde_json::Value> {
    let op: Op = serde_json::from_value(op).map_err(err)?;
    let d = device(&app, &fingerprint).await?;
    d.session.request(op).await.map_err(err)
}

#[tauri::command]
async fn open_terminal(app: State<'_, App>, fingerprint: String, kind: String, cols: u16, rows: u16, instance: Option<String>, on_data: Channel<String>) -> R<u32> {
    let kind = match kind.as_str() {
        "server" => StreamKind::ServerConsole,
        "system" => StreamKind::SystemShell,
        k => return Err(format!("unknown terminal {k}")),
    };
    let d = device(&app, &fingerprint).await?;
    // register the channel before the stream opens, so no output is missed
    let id = d.session.open_stream(kind, cols, rows, instance.as_deref().unwrap_or("")).await.map_err(err)?;
    d.streams.lock().unwrap().insert(id, on_data);
    Ok(id)
}

#[tauri::command]
async fn terminal_input(app: State<'_, App>, fingerprint: String, id: u32, data: String) -> R<()> {
    let d = device(&app, &fingerprint).await?;
    d.session.send_input(id, data.into_bytes()).await.map_err(err)
}

#[tauri::command]
async fn terminal_resize(app: State<'_, App>, fingerprint: String, id: u32, cols: u16, rows: u16) -> R<()> {
    let d = device(&app, &fingerprint).await?;
    d.session.resize(id, cols, rows).await.map_err(err)
}

#[tauri::command]
async fn close_terminal(app: State<'_, App>, fingerprint: String, id: u32) -> R<()> {
    if let Ok(d) = device(&app, &fingerprint).await {
        d.streams.lock().unwrap().remove(&id);
        let _ = d.session.close_stream(id).await;
    }
    Ok(())
}

/// A file picker on this PC (for packages to upload).
#[tauri::command]
async fn pick_file(handle: AppHandle, title: String, extensions: Vec<String>) -> R<Option<String>> {
    use tauri_plugin_dialog::DialogExt;
    let exts: Vec<&str> = extensions.iter().map(String::as_str).collect();
    let mut d = handle.dialog().file().set_title(&title);
    if !exts.is_empty() {
        d = d.add_filter("Package", &exts);
    }
    let picked = tauri::async_runtime::spawn_blocking(move || d.blocking_pick_file()).await.map_err(err)?;
    Ok(picked.and_then(|p| p.into_path().ok()).map(|p| p.to_string_lossy().to_string()))
}

#[derive(Serialize)]
struct LocalFile {
    path: String,
    name: String,
    size: u64,
}

#[tauri::command]
fn local_file_info(path: String) -> R<LocalFile> {
    let md = std::fs::metadata(&path).map_err(err)?;
    if !md.is_file() {
        return Err("that's a folder, not a file".into());
    }
    let name = std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    Ok(LocalFile { path, name, size: md.len() })
}

/// Sends a file from this PC to the device; progress arrives as "upload-progress" events {fp, upload, sent, total}.
#[tauri::command]
async fn upload_file(handle: AppHandle, app: State<'_, App>, fingerprint: String, local: String, remote: String, upload: String) -> R<String> {
    let d = device(&app, &fingerprint).await?;
    let mut last = std::time::Instant::now() - std::time::Duration::from_secs(1);
    d.session
        .upload(std::path::Path::new(&local), &remote, |sent, total| {
            if last.elapsed() > std::time::Duration::from_millis(150) || sent == total {
                last = std::time::Instant::now();
                let _ = handle.emit("upload-progress", serde_json::json!({ "fp": fingerprint, "upload": upload, "sent": sent, "total": total }));
            }
        })
        .await
        .map_err(err)
}

// ---------------- file manager: transfers between this PC and the device ----------------

/// Progress of an upload or download, sent as "transfer-progress" events at most a few times a second.
struct Progress {
    handle: AppHandle,
    fp: String,
    job: String,
    total: u64,
    last: std::time::Instant,
}

impl Progress {
    fn new(handle: &AppHandle, fp: &str, job: &str, total: u64) -> Progress {
        Progress { handle: handle.clone(), fp: fp.into(), job: job.into(), total, last: std::time::Instant::now() - std::time::Duration::from_secs(1) }
    }
    fn send(&mut self, done: u64, name: &str, force: bool) {
        if force || self.last.elapsed() > std::time::Duration::from_millis(150) {
            self.last = std::time::Instant::now();
            let _ = self.handle.emit("transfer-progress", serde_json::json!({ "fp": self.fp, "job": self.job, "done": done, "total": self.total, "name": name }));
        }
    }
}

/// Joins a device path and a relative one with "/" (the device is Linux, whatever this PC uses).
fn remote_join(dir: &str, rel: &str) -> String {
    format!("{}/{}", dir.trim_end_matches('/'), rel.trim_start_matches('/'))
}

/// Sends files and folders from this PC into `remote_dir` on the device, folders with everything in them.
/// Returns how many files went.
#[tauri::command]
async fn upload_items(handle: AppHandle, app: State<'_, App>, fingerprint: String, locals: Vec<String>, remote_dir: String, job: String) -> R<u32> {
    let d = device(&app, &fingerprint).await?;
    // what to send: (local file, path relative to remote_dir) and the folders to make first
    let mut files: Vec<(std::path::PathBuf, String, u64)> = vec![];
    let mut dirs: Vec<String> = vec![];
    fn walk(p: &std::path::Path, rel: String, files: &mut Vec<(std::path::PathBuf, String, u64)>, dirs: &mut Vec<String>) -> std::io::Result<()> {
        let md = std::fs::symlink_metadata(p)?;
        if md.is_dir() {
            dirs.push(rel.clone());
            for e in std::fs::read_dir(p)? {
                let e = e?;
                walk(&e.path(), format!("{rel}/{}", e.file_name().to_string_lossy()), files, dirs)?;
            }
        } else if md.is_file() {
            files.push((p.to_path_buf(), rel, md.len()));
        }
        Ok(())
    }
    for l in &locals {
        let p = std::path::Path::new(l);
        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).ok_or("bad path")?;
        walk(p, name, &mut files, &mut dirs).map_err(|e| format!("{l}: {e}"))?;
    }
    let stop = app.new_job(&job);
    let total: u64 = files.iter().map(|f| f.2).sum();
    let mut prog = Progress::new(&handle, &fingerprint, &job, total);
    let result = async {
        for dir in &dirs {
            d.session.request(Op::MakeDir { path: remote_join(&remote_dir, dir) }).await.map_err(err)?;
        }
        let mut before = 0u64;
        for (local, rel, size) in &files {
            if stop.load(Ordering::Relaxed) {
                return Err("stopped".to_string());
            }
            d.session.upload_stoppable(local, &remote_join(&remote_dir, rel), |sent, _| prog.send(before + sent, rel, false), &stop).await.map_err(|e| format!("{rel}: {e}"))?;
            before += size;
        }
        prog.send(total, "", true);
        Ok(files.len() as u32)
    }
    .await;
    app.end_job(&job);
    result
}

#[derive(Deserialize)]
struct RemoteItem {
    path: String,
    is_dir: bool,
}

/// One file to fetch for a zip: where it is on the device, its name inside the zip, size and permissions.
struct ZipFile {
    remote: String,
    name: String,
    size: u64,
    mode: u32,
}

/// Fetches files from the device to this PC, after a Save dialog: one file saves as itself, anything else as one
/// .zip with the folders inside it. Returns where it was saved, or None if the dialog was cancelled.
#[tauri::command]
async fn download_items(handle: AppHandle, app: State<'_, App>, fingerprint: String, items: Vec<RemoteItem>, suggested: String, job: String) -> R<Option<String>> {
    use std::io::Write;
    use tauri_plugin_dialog::DialogExt;
    let d = device(&app, &fingerprint).await?;
    if items.is_empty() {
        return Ok(None);
    }
    let single = items.len() == 1 && !items[0].is_dir;
    let mut dlg = handle.dialog().file().set_title(if single { "Save the file" } else { "Save as a zip" }).set_file_name(&suggested);
    if !single {
        dlg = dlg.add_filter("Zip archive", &["zip"]);
    }
    let Some(dest) = tauri::async_runtime::spawn_blocking(move || dlg.blocking_save_file()).await.map_err(err)?.and_then(|p| p.into_path().ok()) else {
        return Ok(None);
    };
    let tmp = {
        let mut t = dest.clone().into_os_string();
        t.push(".part");
        std::path::PathBuf::from(t)
    };
    let stop = app.new_job(&job);
    let result: R<()> = async {
        if single {
            let it = &items[0];
            let mut f = std::fs::File::create(&tmp).map_err(err)?;
            let mut prog = Progress::new(&handle, &fingerprint, &job, 0);
            let name = it.path.rsplit('/').next().unwrap_or("").to_string();
            d.session
                .download(&it.path, |b| f.write_all(b), |got, total| {
                    prog.total = total;
                    prog.send(got, &name, false);
                }, &stop)
                .await
                .map_err(err)?;
            f.sync_all().map_err(err)?;
            return Ok(());
        }
        // everything in the selection, folders walked on the device (links to folders aren't followed)
        let mut list: Vec<ZipFile> = vec![];
        let mut dirs: Vec<String> = vec![];
        let mut queue: Vec<(String, String, u32)> = vec![];
        for it in &items {
            let name = it.path.trim_end_matches('/').rsplit('/').next().unwrap_or("files").to_string();
            if it.is_dir {
                queue.push((it.path.clone(), name, 0));
            } else {
                let parent = it.path.rsplit_once('/').map(|(p, _)| if p.is_empty() { "/" } else { p }).unwrap_or("/").to_string();
                let l = d.session.request(Op::ListDir { path: parent }).await.map_err(err)?;
                let e = l["entries"].as_array().and_then(|v| v.iter().find(|e| e["name"] == name.as_str())).cloned().unwrap_or_default();
                list.push(ZipFile { remote: it.path.clone(), name, size: e["size"].as_u64().unwrap_or(0), mode: e["mode"].as_u64().unwrap_or(0o644) as u32 });
            }
        }
        while let Some((path, name, depth)) = queue.pop() {
            if depth > 64 {
                return Err(format!("{path}: folders nested too deep"));
            }
            dirs.push(name.clone());
            let l = d.session.request(Op::ListDir { path: path.clone() }).await.map_err(err)?;
            let base = l["path"].as_str().unwrap_or(&path).to_string();
            for e in l["entries"].as_array().cloned().unwrap_or_default() {
                let n = e["name"].as_str().unwrap_or("").to_string();
                let (remote, inner) = (remote_join(&base, &n), format!("{name}/{n}"));
                if e["is_dir"].as_bool() == Some(true) {
                    if e["is_link"].as_bool() != Some(true) {
                        queue.push((remote, inner, depth + 1));
                    }
                } else {
                    list.push(ZipFile { remote, name: inner, size: e["size"].as_u64().unwrap_or(0), mode: e["mode"].as_u64().unwrap_or(0o644) as u32 });
                }
            }
        }
        let total: u64 = list.iter().map(|f| f.size).sum();
        let mut prog = Progress::new(&handle, &fingerprint, &job, total);
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&tmp).map_err(err)?);
        for dir in &dirs {
            zip.add_directory(dir.as_str(), zip::write::SimpleFileOptions::default()).map_err(err)?;
        }
        let mut before = 0u64;
        for f in &list {
            // already-compressed files are stored as they are: squeezing them again only costs time
            let packed = [".zip", ".gz", ".tgz", ".xz", ".bz2", ".7z", ".png", ".jpg", ".jpeg", ".webp", ".mp4", ".ogg", ".mp3"].iter().any(|x| f.name.to_lowercase().ends_with(x));
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(if packed { zip::CompressionMethod::Stored } else { zip::CompressionMethod::Deflated })
                .compression_level(if packed { None } else { Some(1) })
                .large_file(f.size >= u32::MAX as u64)
                .unix_permissions(f.mode & 0o777);
            zip.start_file(f.name.as_str(), opts).map_err(err)?;
            let z = &mut zip;
            d.session.download(&f.remote, |b| z.write_all(b), |got, _| prog.send(before + got, &f.name, false), &stop).await.map_err(|e| format!("{}: {e}", f.name))?;
            before += f.size;
        }
        zip.finish().map_err(err)?.sync_all().map_err(err)?;
        prog.send(total, "", true);
        Ok(())
    }
    .await;
    app.end_job(&job);
    match result {
        Ok(()) => {
            let _ = std::fs::remove_file(&dest);
            std::fs::rename(&tmp, &dest).map_err(err)?;
            Ok(Some(dest.to_string_lossy().to_string()))
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

#[tauri::command]
fn stop_transfer(app: State<'_, App>, job: String) {
    if let Some(s) = app.stops.lock().unwrap().get(&job) {
        s.store(true, Ordering::Relaxed);
    }
}

/// Files or a folder on this PC to upload.
#[tauri::command]
async fn pick_upload(handle: AppHandle, folder: bool) -> R<Vec<String>> {
    use tauri_plugin_dialog::DialogExt;
    let d = handle.dialog().file().set_title(if folder { "Upload a folder" } else { "Upload files" });
    let picked = tauri::async_runtime::spawn_blocking(move || if folder { d.blocking_pick_folder().into_iter().collect::<Vec<_>>() } else { d.blocking_pick_files().unwrap_or_default() }).await.map_err(err)?;
    Ok(picked.into_iter().filter_map(|p| p.into_path().ok()).map(|p| p.to_string_lossy().to_string()).collect())
}

/// Saves text to a file on this PC after a Save dialog (theme export). Returns the path, or None if cancelled.
#[tauri::command]
async fn save_text_as(handle: AppHandle, title: String, name: String, text: String, extension: String) -> R<Option<String>> {
    use tauri_plugin_dialog::DialogExt;
    let d = handle.dialog().file().set_title(&title).set_file_name(&name).add_filter(&extension, &[extension.as_str()]);
    let Some(p) = tauri::async_runtime::spawn_blocking(move || d.blocking_save_file()).await.map_err(err)?.and_then(|p| p.into_path().ok()) else {
        return Ok(None);
    };
    std::fs::write(&p, text).map_err(err)?;
    Ok(Some(p.to_string_lossy().to_string()))
}

/// Shows a saved file in Explorer (or the folder, elsewhere).
#[tauri::command]
fn reveal(path: String) -> R<()> {
    #[cfg(windows)]
    let r = std::process::Command::new("explorer").arg(format!("/select,{path}")).spawn();
    #[cfg(not(windows))]
    let r = std::process::Command::new("xdg-open").arg(std::path::Path::new(&path).parent().unwrap_or(std::path::Path::new("/"))).spawn();
    r.map(|_| ()).map_err(err)
}

// ---------------- themes ----------------

#[tauri::command]
fn list_themes(app: State<'_, App>) -> Vec<serde_json::Value> {
    app.store.themes()
}

#[tauri::command]
fn save_theme(app: State<'_, App>, theme: serde_json::Value) -> R<()> {
    app.store.save_theme(&theme).map_err(err)
}

#[tauri::command]
fn delete_theme(app: State<'_, App>, id: String) -> R<()> {
    app.store.delete_theme(&id).map_err(err)
}

#[tauri::command]
fn manager_info(app: State<'_, App>) -> serde_json::Value {
    serde_json::json!({
        "fingerprint": app.store.identity.fingerprint,
        "short_fp": satellite_proto::short_fp(&app.store.identity.fingerprint),
        "version": env!("CARGO_PKG_VERSION"),
        "oldest": update::OLDEST,
        "data_dir": app.store.dir.to_string_lossy(),
        "repo": match option_env!("SATELLITE_REPO") { Some(r) if !r.trim().is_empty() => r, _ => DEFAULT_REPO },
    })
}

// ---------------- GitHub releases: the app's updates, and agent builds for devices without internet ----------------

/// "owner/name", checked (it goes into URLs).
fn check_repo(repo: &str) -> R<String> {
    let r = repo.trim();
    let ok = r.split('/').count() == 2 && !r.contains("..") && r.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b));
    if ok { Ok(r.to_string()) } else { Err("which GitHub repository? Set it as owner/name in the app settings".into()) }
}

fn http() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout_connect(std::time::Duration::from_secs(15)).timeout_read(std::time::Duration::from_secs(60)).user_agent(concat!("apogee/", env!("CARGO_PKG_VERSION"))).build()
}

/// Asks GitHub about the repository's releases: `what` is the end of the address.
async fn ask_releases(repo: String, what: &'static str) -> R<serde_json::Value> {
    let repo = check_repo(&repo)?;
    tauri::async_runtime::spawn_blocking(move || http().get(&format!("https://api.github.com/repos/{repo}/releases{what}")).call().map_err(|e| format!("GitHub: {e}"))?.into_json().map_err(err)).await.map_err(err)?
}

/// A release as the window wants it: { tag, latest: its version, notes, url, assets, published }.
fn release_view(r: &serde_json::Value) -> serde_json::Value {
    let tag = r["tag_name"].as_str().unwrap_or_default();
    let assets: Vec<&str> = r["assets"].as_array().map(|a| a.iter().filter_map(|x| x["name"].as_str()).collect()).unwrap_or_default();
    serde_json::json!({ "tag": tag, "latest": tag.trim_start_matches('v'), "notes": r["body"], "url": r["html_url"], "assets": assets, "published": r["published_at"] })
}

/// The newest release of the repository.
#[tauri::command]
async fn latest_release(repo: String) -> R<serde_json::Value> {
    Ok(release_view(&ask_releases(repo, "/latest").await?))
}

/// The repository's releases, the newest 100, without pre-releases.
#[tauri::command]
async fn list_releases(repo: String) -> R<Vec<serde_json::Value>> {
    let all = ask_releases(repo, "?per_page=100").await?;
    Ok(all.as_array().into_iter().flatten().filter(|r| r["prerelease"] != true && r["draft"] != true).map(release_view).collect())
}

/// Where a release's files are: `tag`'s, or the newest release's.
fn release_files(repo: &str, tag: &str) -> R<String> {
    let repo = check_repo(repo)?;
    if !tag.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) {
        return Err("that isn't a release tag".into());
    }
    Ok(if tag.is_empty() { format!("https://github.com/{repo}/releases/latest/download") } else { format!("https://github.com/{repo}/releases/download/{tag}") })
}

fn get_file(url: &str) -> R<ureq::Response> {
    http().get(url).call().map_err(|e| match e {
        ureq::Error::Status(404, _) => format!("the release has no {}", url.rsplit('/').next().unwrap_or("")),
        e => format!("GitHub: {e}"),
    })
}

/// Reads a download into `to`, telling the window how far it is ("fetch-progress"). Returns its size.
fn save_file(handle: &AppHandle, resp: ureq::Response, to: &mut impl std::io::Write, job: &str) -> R<u64> {
    use std::io::Read;
    let total: Option<u64> = resp.header("content-length").and_then(|v| v.parse().ok());
    let mut r = resp.into_reader().take(128 << 20);
    let mut buf = vec![0u8; 64 << 10];
    let (mut done, mut last) = (0u64, std::time::Instant::now());
    loop {
        let n = r.read(&mut buf).map_err(err)?;
        if n == 0 {
            return Ok(done);
        }
        to.write_all(&buf[..n]).map_err(err)?;
        done += n as u64;
        if last.elapsed() > std::time::Duration::from_millis(200) {
            last = std::time::Instant::now();
            let _ = handle.emit("fetch-progress", serde_json::json!({ "job": job, "done": done, "total": total }));
        }
    }
}

/// Downloads a device's agent build and its signature from a release to a temporary file on this PC, for
/// upload_file and then agent_update_install (the device checks the signature). Progress: "fetch-progress".
#[tauri::command]
async fn fetch_agent_build(handle: AppHandle, repo: String, tag: String, arch: String, job: String) -> R<serde_json::Value> {
    let arch = match arch.as_str() {
        a if a.starts_with("aarch64") || a.starts_with("arm64") => "aarch64",
        a if a.starts_with("x86_64") || a == "amd64" => "x86_64",
        a => return Err(format!("no agent builds for {a}")),
    };
    let base = release_files(&repo, &tag)?;
    let asset = format!("satellite-agent-{arch}");
    tauri::async_runtime::spawn_blocking(move || -> R<serde_json::Value> {
        let signature = get_file(&format!("{base}/{asset}.sig"))?.into_string().map_err(err)?;
        let resp = get_file(&format!("{base}/{asset}"))?;
        let dir = std::env::temp_dir().join("satellite-agent-builds");
        std::fs::create_dir_all(&dir).map_err(err)?;
        let path = dir.join(&asset);
        let mut f = std::fs::File::create(&path).map_err(err)?;
        let size = save_file(&handle, resp, &mut f, &job)?;
        Ok(serde_json::json!({ "path": path.to_string_lossy(), "signature": signature.trim(), "size": size }))
    })
    .await
    .map_err(err)?
}

/// Downloads the app's build from a release and checks it (see update.rs): a newer one, or with `back` exactly the
/// earlier one `tag` names. Returns its version; app_update_restart then installs it. Progress: "fetch-progress".
#[tauri::command]
async fn app_update_download(handle: AppHandle, app: State<'_, App>, repo: String, tag: String, back: bool, job: String) -> R<String> {
    let base = release_files(&repo, &tag)?;
    let (signature, version) = tauri::async_runtime::spawn_blocking(move || -> R<(String, String)> {
        let want = if back { update::Want::Back(tag.trim_start_matches('v')) } else { update::Want::Newer };
        want.check_target(env!("CARGO_PKG_VERSION")).map_err(err)?;
        let files = update::Files::here().map_err(err)?;
        files.check_replaceable().map_err(err)?;
        let signature = get_file(&format!("{base}/{}.sig", update::ASSET))?.into_string().map_err(err)?;
        let mut data = vec![];
        save_file(&handle, get_file(&format!("{base}/{}", update::ASSET))?, &mut data, &job)?;
        let version = files.stage(&update::public_key().map_err(err)?, &data, &signature, want, env!("CARGO_PKG_VERSION")).map_err(err)?;
        Ok((signature, version))
    })
    .await
    .map_err(err)??;
    *app.staged.lock().unwrap() = Some(signature);
    Ok(version)
}

/// Puts the downloaded version in place, closes the window and opens it. If it doesn't open, this one comes back and
/// says so.
#[tauri::command]
async fn app_update_restart(handle: AppHandle, app: State<'_, App>) -> R<()> {
    let signature = app.staged.lock().unwrap().take().ok_or("there's no update to install: check for updates again")?;
    let files = update::Files::here().map_err(err)?;
    let f = files.clone();
    tauri::async_runtime::spawn_blocking(move || f.swap(&update::public_key()?, &signature)).await.map_err(err)?.map_err(err)?;
    app.updating.store(true, Ordering::SeqCst);
    if let Some(w) = handle.get_webview_window("main") {
        let _ = w.destroy();
    }
    std::thread::spawn(move || {
        if let Err(e) = files.start_new(env!("CARGO_PKG_VERSION")) {
            let _ = std::process::Command::new(files.swap_back()).args([update::FAILED_ARG, &e.to_string()]).spawn();
        }
        handle.exit(0);
    });
    Ok(())
}

/// The window is up. After an update, that's what the old version waits for; returns how the update went, once:
/// { updated_from } or { failed }.
#[tauri::command]
fn window_up(app: State<'_, App>) -> Option<serde_json::Value> {
    let news = app.update_news.lock().unwrap().take()?;
    if news.get("updated_from").is_some() {
        update::say_ready();
        clean_up_update();
    }
    Some(news)
}

fn clean_up_update() {
    if let Ok(f) = update::Files::here() {
        f.clean_up();
    }
}

/// A Windows notification (alerts from devices).
#[tauri::command]
fn notify(handle: AppHandle, title: String, body: String) -> R<()> {
    use tauri_plugin_notification::NotificationExt;
    handle.notification().builder().title(title).body(body).show().map_err(err)
}

/// The UI scale from the app settings (0.5 to 1.5): the web view's own zoom, as Ctrl and + would do, so text,
/// terminals and the editor all stay sharp and their mouse positions right.
#[tauri::command]
fn set_ui_scale(handle: AppHandle, scale: f64) -> R<()> {
    let w = handle.get_webview_window("main").ok_or("no window")?;
    w.set_zoom(scale.clamp(0.5, 1.5)).map_err(err)
}

/// The window's icon follows the taskbar's colour: white on a dark taskbar, black on a light one. Windows keeps
/// that colour in one registry value, read every two seconds, so switching Windows' mode switches the icon. (The
/// .exe's own icon, in Explorer and when pinned, is fixed at build time: the white one, from icons/icon.ico.)
fn follow_taskbar(handle: AppHandle) {
    std::thread::spawn(move || {
        let mut shown: Option<bool> = None;
        loop {
            let light = taskbar_is_light();
            if shown != Some(light) {
                if let Some(w) = handle.get_webview_window("main") {
                    let png: &[u8] = if light { include_bytes!("../icons/window-black.png") } else { include_bytes!("../icons/window-white.png") };
                    if let Ok(img) = tauri::image::Image::from_bytes(png) {
                        let _ = w.set_icon(img);
                        shown = Some(light);
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    });
}

/// Windows' own mode ("Choose your Windows mode"), which colours the taskbar; apps have a separate setting.
#[cfg(windows)]
fn taskbar_is_light() -> bool {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|k| k.get_value::<u32, _>("SystemUsesLightTheme"))
        .map(|v| v != 0)
        .unwrap_or(false)
}

/// Elsewhere (Linux builds, used for checking): a dark taskbar.
#[cfg(not(windows))]
fn taskbar_is_light() -> bool {
    false
}

/// The first start after the rename from Satellite: the app's settings and themes come along (paired devices
/// don't: each is added again with a new pairing code).
fn carry_over_from_satellite(dir: &std::path::Path) {
    let Some(old) = dir.parent().map(|p| p.join("dev.satellite.manager")) else { return };
    if dir.exists() || !old.is_dir() {
        return;
    }
    let _ = std::fs::create_dir_all(dir.join("themes"));
    let _ = std::fs::copy(old.join("settings.json"), dir.join("settings.json"));
    for e in std::fs::read_dir(old.join("themes")).into_iter().flatten().flatten() {
        let _ = std::fs::copy(e.path(), dir.join("themes").join(e.file_name()));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let update_news = match (args.first().map(String::as_str), args.get(1)) {
        (Some(update::VERSION_ARG), _) => {
            println!("{}", update::version_line());
            return;
        }
        (Some(update::UPDATED_ARG), Some(from)) => Some(serde_json::json!({ "updated_from": from })),
        (Some(update::FAILED_ARG), Some(why)) => Some(serde_json::json!({ "failed": why })),
        _ => None,
    };
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .setup(move |app| {
            // (right after an update, once the window is up: until then the old .exe may be needed again)
            if update_news.as_ref().is_none_or(|n| n.get("updated_from").is_none()) {
                clean_up_update();
            }
            let dir = app.path().app_data_dir()?;
            carry_over_from_satellite(&dir);
            let store = Store::open(&dir).map_err(|e| e.to_string())?;
            let found: Arc<Mutex<HashMap<String, Found>>> = Default::default();
            let f2 = found.clone();
            let handle = app.handle().clone();
            // keep browsing for devices for as long as the app runs
            match satellite_core::discovery::browse(move |f| {
                let new = f2.lock().unwrap().insert(f.fingerprint.clone(), f.clone()).is_none();
                if new {
                    let _ = handle.emit("devices-changed", ());
                }
            }) {
                Ok(d) => std::mem::forget(d),
                Err(e) => eprintln!("device discovery is off: {e}"),
            }
            app.manage(App { store, found, devices: Default::default(), stops: Default::default(), staged: Default::default(), updating: Default::default(), update_news: Mutex::new(update_news) });
            follow_taskbar(app.handle().clone());
            // Development builds only: SATELLITE_E2E_SCRIPT=<file.js> runs a script in the window, for automated tests.
            #[cfg(debug_assertions)]
            if let Ok(path) = std::env::var("SATELLITE_E2E_SCRIPT") {
                if let (Ok(js), Some(w)) = (std::fs::read_to_string(path), app.get_webview_window("main")) {
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_secs(3));
                        let _ = w.eval(&js);
                    });
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            set_ui_scale,
            list_devices,
            probe,
            pair,
            connect,
            disconnect,
            forget,
            set_description,
            get_settings,
            save_settings,
            request,
            open_terminal,
            terminal_input,
            terminal_resize,
            close_terminal,
            pick_file,
            local_file_info,
            upload_file,
            upload_items,
            download_items,
            stop_transfer,
            pick_upload,
            save_text_as,
            reveal,
            list_themes,
            save_theme,
            delete_theme,
            manager_info,
            latest_release,
            list_releases,
            fetch_agent_build,
            app_update_download,
            app_update_restart,
            window_up,
            notify
        ])
        .build(tauri::generate_context!())
        .expect("error while running Apogee")
        .run(|handle, event| {
            // closing the window ends the app, except while an update waits for the new version to open
            if let tauri::RunEvent::ExitRequested { code: None, api, .. } = event {
                if handle.state::<App>().updating.load(Ordering::SeqCst) {
                    api.prevent_exit();
                }
            }
        });
}
