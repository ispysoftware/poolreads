//! The commands the front end can call.

mod aac;
pub mod audible;
mod audio;
pub mod engine;
pub mod install;
mod mp3;
mod mp4;
mod speech;
pub mod update;

use audible::{Book, Cli, Login};
use engine::{Options, Part, Progress, Res, Silence, Source, CANCELLED};
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::SystemTime;
use tauri::{AppHandle, Emitter, Manager};

/// Path, size and modified time, so an edited file is scanned again.
type ScanKey = (PathBuf, u64, Option<SystemTime>);

#[derive(Default)]
struct State {
    scans: Mutex<HashMap<ScanKey, Vec<Silence>>>,
    /// Goes up with each plan request, which makes any older one stop.
    plan_id: AtomicU64,
    cancel: AtomicBool,
    running: AtomicBool,
    audible: Mutex<Option<PathBuf>>,
    /// Set while audible-cli is being installed.
    installing: AtomicBool,
    /// A sign-in that's been started and is waiting for Amazon's answer.
    login: Mutex<Option<Login>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Drive {
    path: PathBuf,
    name: String,
    free: u64,
    total: u64,
}

/// Runs slow work off the UI thread.
async fn background<T: Send + 'static>(f: impl FnOnce() -> Res<T> + Send + 'static) -> Res<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())?
}

/// Files passed on the command line, such as from "Open with".
#[tauri::command]
fn startup_files() -> Vec<PathBuf> {
    std::env::args_os().skip(1).map(PathBuf::from).filter(|p| p.exists()).collect()
}

#[tauri::command]
async fn read_files(paths: Vec<PathBuf>) -> Res<Vec<Source>> {
    background(move || Ok(engine::collect(&paths).iter().map(|p| engine::probe(p)).collect())).await
}

#[tauri::command]
async fn make_plan(app: AppHandle, sources: Vec<Source>, options: Options) -> Res<Vec<Part>> {
    let id = app.state::<State>().plan_id.fetch_add(1, Ordering::SeqCst) + 1;
    background(move || {
        let state = app.state::<State>();
        let stop = || state.plan_id.load(Ordering::SeqCst) != id;

        let key = |s: &Source| -> ScanKey {
            let m = std::fs::metadata(&s.path).ok();
            (s.path.clone(), m.as_ref().map_or(0, |m| m.len()), m.and_then(|m| m.modified().ok()))
        };
        let to_scan: Vec<&Source> = sources
            .iter()
            .filter(|s| engine::needs_scan(s, &options) && !state.scans.lock().unwrap().contains_key(&key(s)))
            .collect();
        let total: f64 = to_scan.iter().map(|s| s.duration).sum();
        let mut before = 0.0;
        for s in to_scan {
            let found = engine::find_silences(s, &stop, &|time| {
                let _ = app.emit("progress", Progress { stage: "scan", done: before + time, total });
            })?;
            before += s.duration;
            state.scans.lock().unwrap().insert(key(s), found);
        }
        if stop() {
            return Err(CANCELLED.into());
        }
        let scans = state.scans.lock().unwrap();
        let with_pauses: Vec<_> =
            sources.into_iter().map(|s| { let k = key(&s); (s, scans.get(&k).cloned().unwrap_or_default()) }).collect();
        Ok(engine::plan(&with_pauses, &options))
    })
    .await
}

#[tauri::command]
async fn list_drives() -> Res<Vec<Drive>> {
    background(|| {
        Ok(sysinfo::Disks::new_with_refreshed_list()
            .map_err(|e| e.to_string())?
            .iter()
            .filter(|d| d.is_removable())
            .map(|d| Drive {
                path: d.mount_point().to_path_buf(),
                name: match d.name().to_string_lossy() {
                    // Linux reports the device node, so use the mount folder's name there.
                    n if n.is_empty() || n.starts_with("/dev/") => d
                        .mount_point()
                        .file_name()
                        .map_or_else(|| "USB drive".into(), |f| f.to_string_lossy().into_owned()),
                    n => n.into_owned(),
                },
                free: d.available_space(),
                total: d.total_space(),
            })
            .collect())
    })
    .await
}

#[tauri::command]
fn free_space(path: PathBuf) -> Option<u64> {
    fs4::available_space(path).ok()
}

#[tauri::command]
async fn start(app: AppHandle, parts: Vec<Part>, dest: PathBuf, folder: Option<String>, options: Options) -> Res<PathBuf> {
    if app.state::<State>().running.swap(true, Ordering::SeqCst) {
        return Err("Already running".into());
    }
    app.state::<State>().cancel.store(false, Ordering::SeqCst);
    let handle = app.clone();
    let result = background(move || {
        let state = handle.state::<State>();
        engine::run(
            &parts,
            &dest,
            folder.as_deref(),
            &options,
            &|| state.cancel.load(Ordering::Relaxed),
            &|p| { let _ = handle.emit("progress", p); },
        )
    })
    .await;
    app.state::<State>().running.store(false, Ordering::SeqCst);
    result
}

#[tauri::command]
fn cancel(app: AppHandle) {
    app.state::<State>().cancel.store(true, Ordering::SeqCst);
}

/// The version of a newer PoolReads, if there is one.
#[tauri::command]
async fn check_update(app: AppHandle) -> Res<Option<String>> {
    background(move || Ok(update::newer(update::LATEST, &app.package_info().version)?.map(|v| v.to_string()))).await
}

/// Opens the download page in the person's own browser.
#[tauri::command]
async fn open_download_page() -> Res<()> {
    background(|| open::that_detached(update::PAGE).map_err(|e| format!("Couldn't open {}: {e}", update::PAGE))).await
}

// ------------------------------------------------------------------ Audible

const LOGIN_WINDOW: &str = "audible-login";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AudibleStatus {
    cli: Option<PathBuf>,
    /// The marketplace you're signed in to, if you are.
    country: Option<String>,
    books_dir: PathBuf,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct BookProgress {
    asin: String,
    stage: &'static str,
    done: f64,
    total: f64,
}

/// Where the app keeps its audible-cli settings, sign-in file and half-finished downloads.
fn audible_dir(app: &AppHandle) -> Res<PathBuf> {
    Ok(app.path().app_data_dir().map_err(|e| e.to_string())?.join("audible"))
}

/// Where the app installs its own copy of audible-cli. Nothing else goes in there.
fn own_cli_dir(app: &AppHandle) -> Res<PathBuf> {
    Ok(app.path().app_local_data_dir().map_err(|e| e.to_string())?.join("audible-cli"))
}

fn cli(app: &AppHandle) -> Res<Cli> {
    let exe = app.state::<State>().audible.lock().unwrap().clone().ok_or("audible-cli hasn't been found yet")?;
    Ok(Cli { exe, dir: audible_dir(app)? })
}

/// The folder unlocked books are saved in: the one chosen, or one named after the app in your music folder.
fn books_dir(app: &AppHandle, chosen: Option<PathBuf>) -> Res<PathBuf> {
    match chosen {
        Some(dir) => Ok(dir),
        None => {
            let music = app.path().audio_dir().or_else(|_| app.path().app_data_dir()).map_err(|e| e.to_string())?;
            Ok(music.join(&app.package_info().name))
        }
    }
}

#[tauri::command]
async fn audible_status(app: AppHandle, folder: Option<PathBuf>, books: Option<PathBuf>) -> Res<AudibleStatus> {
    background(move || {
        let found = audible::find_cli(folder.as_deref(), &own_cli_dir(&app)?);
        *app.state::<State>().audible.lock().unwrap() = found.clone();
        Ok(AudibleStatus {
            cli: found,
            country: audible::signed_in(&audible_dir(&app)?),
            books_dir: books_dir(&app, books)?,
        })
    })
    .await
}

/// Installs audible-cli, for when there isn't a copy on this computer.
#[tauri::command]
async fn audible_install(app: AppHandle) -> Res<()> {
    if app.state::<State>().installing.swap(true, Ordering::SeqCst) {
        return Err("audible-cli is already being installed".into());
    }
    let handle = app.clone();
    let result = background(move || {
        install::install(install::LATEST, &own_cli_dir(&handle)?, &|p| {
            let _ = handle.emit("audible-install", p);
        })
    })
    .await;
    app.state::<State>().installing.store(false, Ordering::SeqCst);
    result.map(|_| ())
}

/// Starts a sign-in and returns the address of Amazon's sign-in page.
#[tauri::command]
async fn audible_login_begin(app: AppHandle, country: String) -> Res<String> {
    background(move || {
        if let Some(old) = app.state::<State>().login.lock().unwrap().take() {
            audible::cancel_login(old);
        }
        let login = audible::begin_login(&cli(&app)?, &country)?;
        let url = login.url.clone();
        *app.state::<State>().login.lock().unwrap() = Some(login);
        Ok(url)
    })
    .await
}

/// Shows Amazon's sign-in page in its own window and waits for the address it ends on.
/// That window is given no access to the app. Closing it counts as cancelling.
#[tauri::command]
async fn audible_login_window(app: AppHandle) -> Res<String> {
    let url = app
        .state::<State>()
        .login
        .lock()
        .unwrap()
        .as_ref()
        .map(|l| l.url.clone())
        .ok_or("Start signing in first")?;
    if app.get_webview_window(LOGIN_WINDOW).is_some() {
        return Err("The sign-in window is already open".into());
    }
    let (tx, rx) = std::sync::mpsc::channel::<Option<String>>();
    let landed = tx.clone();
    let page: tauri::Url = url.parse().map_err(|_| "audible-cli gave an address that can't be opened")?;
    let window = tauri::WebviewWindowBuilder::new(&app, LOGIN_WINDOW, tauri::WebviewUrl::External(page))
        .title("Sign in to Audible")
        .inner_size(480.0, 760.0)
        .on_navigation(move |to| {
            // The last hop is a page that doesn't exist; its address is all that's wanted.
            if audible::has_code(to.as_str()) {
                let _ = landed.send(Some(to.to_string()));
                return false;
            }
            true
        })
        .build()
        .map_err(|e| format!("Couldn't open the sign-in window: {e}"))?;
    window.on_window_event(move |event| {
        if matches!(event, tauri::WindowEvent::Destroyed) {
            let _ = tx.send(None);
        }
    });
    let address = background(move || Ok(rx.recv().ok().flatten())).await?;
    let _ = window.close();
    address.ok_or_else(|| CANCELLED.to_string())
}

/// Finishes a sign-in with the address Amazon ended on, from the window or pasted in.
#[tauri::command]
async fn audible_login_finish(app: AppHandle, address: String) -> Res<()> {
    if !audible::has_code(address.trim()) {
        return Err("That address has no sign-in code in it. Copy the whole address of the page Amazon ends on, \
                    the one that says the page can't be found."
            .into());
    }
    background(move || {
        let login = app.state::<State>().login.lock().unwrap().take().ok_or("Start signing in first")?;
        audible::finish_login(login, &cli(&app)?, &address)
    })
    .await
}

#[tauri::command]
fn audible_login_cancel(app: AppHandle) {
    if let Some(login) = app.state::<State>().login.lock().unwrap().take() {
        audible::cancel_login(login);
    }
    if let Some(window) = app.get_webview_window(LOGIN_WINDOW) {
        let _ = window.close();
    }
}

#[tauri::command]
async fn audible_sign_out(app: AppHandle) -> Res<Option<String>> {
    background(move || audible::sign_out(&cli(&app)?, &audible_dir(&app)?.join("library.json"))).await
}

#[tauri::command]
async fn audible_library(app: AppHandle, refresh: bool, books: Option<PathBuf>) -> Res<Vec<Book>> {
    background(move || {
        audible::library(&cli(&app)?, &audible_dir(&app)?.join("library.json"), refresh, &books_dir(&app, books)?)
    })
    .await
}

/// Downloads a book and saves an unlocked copy. Returns the saved files.
#[tauri::command]
async fn audible_fetch(app: AppHandle, book: Book, books: Option<PathBuf>) -> Res<Vec<PathBuf>> {
    if app.state::<State>().running.swap(true, Ordering::SeqCst) {
        return Err("Something else is still running".into());
    }
    app.state::<State>().cancel.store(false, Ordering::SeqCst);
    let handle = app.clone();
    let result = background(move || {
        let state = handle.state::<State>();
        audible::fetch(
            &cli(&handle)?,
            &book,
            &books_dir(&handle, books)?,
            &audible_dir(&handle)?.join("downloads"),
            &|| state.cancel.load(Ordering::Relaxed),
            &|p| {
                let progress = BookProgress { asin: book.asin.clone(), stage: p.stage, done: p.done, total: p.total };
                let _ = handle.emit("audible-progress", progress);
            },
        )
    })
    .await;
    app.state::<State>().running.store(false, Ordering::SeqCst);
    result
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(State::default())
        .invoke_handler(tauri::generate_handler![
            startup_files, read_files, make_plan, list_drives, free_space, start, cancel,
            check_update, open_download_page,
            audible_status, audible_install, audible_login_begin, audible_login_window,
            audible_login_finish, audible_login_cancel, audible_sign_out, audible_library, audible_fetch
        ])
        .run(tauri::generate_context!())
        .expect("error while running the app");
}
