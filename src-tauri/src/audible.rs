//! Talks to audible-cli (https://github.com/mkb79/audible-cli), which is run as its own
//! program. install.rs gets a copy if there isn't one. No Tauri in here, so it can be tested on its own.
//!
//! The app keeps its own audible-cli settings folder, apart from any you use in a terminal.

use crate::engine::{self, Progress, Res, CANCELLED};
use crate::{audio, mp4};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

// The app was called Lap Loader once. These names, and the identifier in tauri.conf.json, stay as they
// were so that nobody loses their sign-in or settings.
const PROFILE: &str = "laploader";
const AUTH_FILE: &str = "laploader.json";
/// The marketplaces audible-cli accepts.
pub const COUNTRIES: &[&str] = &["au", "us", "uk", "ca", "de", "fr", "it", "es", "in", "jp", "br"];
/// What the address Amazon sends you to after signing in has in it.
const CODE: &str = "openid.oa2.authorization_code=";

/// Where unlocked books go unless you choose somewhere else: a folder named after the app, or the
/// "Lap Loader" one from before it was renamed, if that's there.
pub fn default_books_dir(music: &Path, app_name: &str) -> PathBuf {
    let old = music.join("Lap Loader");
    if old.is_dir() { old } else { music.join(app_name) }
}

#[derive(Clone, Debug)]
pub struct Cli {
    pub exe: PathBuf,
    /// Where this app's audible-cli config and sign-in file live.
    pub dir: PathBuf,
}

impl Cli {
    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = engine::command(&self.exe);
        c.args(args)
            .env("AUDIBLE_CONFIG_DIR", &self.dir)
            // Without these, Python on Windows can fail on titles with accents when piped.
            .env("PYTHONUTF8", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        // Its own group, so that kill_tree can stop whatever it starts as well.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut c, 0);
        c
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Book {
    pub asin: String,
    pub title: String,
    pub authors: String,
    pub narrators: String,
    pub series: String,
    pub minutes: u32,
    pub cover_url: String,
    pub purchased: String,
    /// Unlocked copies already in the books folder, in playing order.
    pub files: Vec<PathBuf>,
}

// ------------------------------------------------------------------ finding

/// Looks for audible-cli in a chosen folder, next to the app, on PATH,
/// where `uv tool install` and `pip install --user` put it, then in `own`, where this app
/// installs its copy.
pub fn find_cli(chosen: Option<&Path>, own: &Path) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(d) = chosen {
        dirs.push(d.to_path_buf());
        dirs.push(d.join("bin"));
        dirs.push(d.join("Scripts"));
    }
    if let Some(d) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        dirs.push(d);
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        dirs.push(Path::new(&home).join(".local").join("bin"));
    }
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    dirs.push(own.join("bin"));
    find_in(&dirs)
}

/// The first working audible-cli in these folders.
pub(crate) fn find_in(dirs: &[PathBuf]) -> Option<PathBuf> {
    let exe = std::env::consts::EXE_SUFFIX;
    dirs.iter().map(|d| d.join(format!("audible{exe}"))).find(|p| {
        // --help rather than --version, which goes online to look for a newer release.
        p.is_file()
            && engine::command(p)
                .arg("--help")
                .stdin(Stdio::null())
                .output()
                .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).contains("activation-bytes"))
    })
}

// ------------------------------------------------------------------ running

fn lossy_lines(pipe: impl Read) -> impl Iterator<Item = String> {
    let mut reader = BufReader::new(pipe);
    std::iter::from_fn(move || {
        let mut buf = Vec::new();
        match reader.read_until(b'\n', &mut buf) {
            Ok(n) if n > 0 => Some(String::from_utf8_lossy(&buf).trim_end().to_string()),
            _ => None,
        }
    })
}

/// Stops a program and anything it started. `audible` is often a small launcher with
/// Python running underneath, which a plain kill would leave behind.
fn kill_tree(child: &mut Child) {
    #[cfg(windows)]
    {
        let _ = engine::command(Path::new("taskkill"))
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-KILL", "--", &format!("-{}", child.id())])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Picks out what went wrong from everything audible-cli printed.
fn reason(log: &str) -> String {
    let lines: Vec<&str> = log.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    // Not always at the start of a line: after a question, the answer isn't echoed,
    // so whatever comes next carries on from the question itself.
    let errors: Vec<&str> = lines
        .iter()
        .filter_map(|l| l.split_once("error: ").map(|(_, said)| said))
        // The closing count of failed downloads only says that something was reported further up.
        .filter(|e| !e.starts_with("Uncaught Exception") && !e.contains("job(s) failed"))
        .collect();
    let text = errors
        .iter()
        .find(|e| e.starts_with("download_") && e.contains(" failed for "))
        .or_else(|| errors.iter().find(|e| e.starts_with("Error downloading ")))
        .or(errors.last())
        .or(lines.last())
        .copied()
        .unwrap_or("audible-cli stopped without saying why");
    // A whole web page can end up in here.
    let text: String = text.chars().take(600).collect();
    if text.to_lowercase().contains("unauthorized") {
        return format!("Audible didn't accept the saved sign-in. Sign out and sign in again. ({text})");
    }
    if text.contains("LicenseDenied") {
        return format!(
            "Audible wouldn't license this download. If every book does this, sign out and sign in again. ({text})"
        );
    }
    text
}

/// Runs audible-cli to the end and returns what it printed. `tick` is called a few times a second while it works.
fn run(mut cmd: Command, stop: &(dyn Fn() -> bool + Sync), tick: &mut dyn FnMut()) -> Res<String> {
    let mut child = cmd.spawn().map_err(|e| format!("Couldn't start audible-cli: {e}"))?;
    let pipe = child.stderr.take().unwrap();
    let reader = std::thread::spawn(move || lossy_lines(pipe).collect::<Vec<_>>().join("\n"));
    let status = loop {
        if stop() {
            // The reader isn't waited for: something the program started may still hold the pipe.
            kill_tree(&mut child);
            return Err(CANCELLED.into());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => return Err(e.to_string()),
        }
        tick();
        std::thread::sleep(Duration::from_millis(250));
    };
    let log = reader.join().unwrap_or_default();
    if status.success() {
        Ok(log)
    } else {
        Err(reason(&log))
    }
}

// ------------------------------------------------------------------ account

/// The marketplace you're signed in to, or None if you aren't signed in.
pub fn signed_in(dir: &Path) -> Option<String> {
    if !dir.join(AUTH_FILE).is_file() {
        return None;
    }
    let config = fs::read_to_string(dir.join("config.toml")).ok()?;
    let value = config.lines().find_map(|l| l.trim().strip_prefix("country_code"))?;
    let code = value.trim_start_matches([' ', '=']).trim().trim_matches('"').to_string();
    COUNTRIES.contains(&code.as_str()).then_some(code)
}

fn write_config(dir: &Path, country: &str) -> Res<()> {
    fs::create_dir_all(dir).map_err(|e| format!("Couldn't create {}: {e}", dir.display()))?;
    let text = format!(
        "title = \"Audible Config File\"\n\n[APP]\nprimary_profile = \"{PROFILE}\"\n\n\
         [profile.{PROFILE}]\nauth_file = \"{AUTH_FILE}\"\ncountry_code = \"{country}\"\n"
    );
    fs::write(dir.join("config.toml"), text).map_err(|e| e.to_string())
}

/// A sign-in that has been started: audible-cli is waiting to be told where Amazon sent you.
pub struct Login {
    child: Child,
    stdin: ChildStdin,
    log: Arc<Mutex<String>>,
    /// Amazon's sign-in page for this attempt.
    pub url: String,
}

pub fn has_code(address: &str) -> bool {
    address.starts_with("https://") && address.contains(CODE)
}

/// Starts audible-cli's browser sign-in and returns once it has said which page to open.
pub fn begin_login(cli: &Cli, country: &str) -> Res<Login> {
    if !COUNTRIES.contains(&country) {
        return Err(format!("\"{country}\" isn't an Audible marketplace"));
    }
    if cli.dir.join(AUTH_FILE).exists() {
        return Err("Already signed in".into());
    }
    write_config(&cli.dir, country)?;
    let mut cmd = cli.cmd(&["manage", "auth-file", "add", "-f", AUTH_FILE, "-p", "", "-cc", country, "--external-login"]);
    let mut child = cmd.stdin(Stdio::piped()).spawn().map_err(|e| format!("Couldn't start audible-cli: {e}"))?;
    let stdin = child.stdin.take().unwrap();
    let pipe = child.stderr.take().unwrap();
    let log = Arc::new(Mutex::new(String::new()));
    let (tx, rx) = mpsc::channel();
    let keep = log.clone();
    std::thread::spawn(move || {
        for line in lossy_lines(pipe) {
            if line.starts_with("https://") {
                let _ = tx.send(line.clone());
                continue; // the address is long and not worth keeping
            }
            let mut log = keep.lock().unwrap();
            log.push_str(&line);
            log.push('\n');
        }
    });
    match rx.recv_timeout(Duration::from_secs(30)) {
        Ok(url) => Ok(Login { child, stdin, log, url }),
        Err(_) => {
            kill_tree(&mut child);
            Err(format!("audible-cli didn't offer a sign-in page. {}", reason(&log.lock().unwrap())))
        }
    }
}

/// Hands audible-cli the address Amazon sent you to. It registers this computer as a device
/// on your account and saves the sign-in file.
pub fn finish_login(mut login: Login, cli: &Cli, address: &str) -> Res<()> {
    let sent = writeln!(login.stdin, "{}", address.trim()).and_then(|()| login.stdin.flush());
    drop(login.stdin);
    let deadline = Instant::now() + Duration::from_secs(90);
    let status = loop {
        match login.child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(200)),
            _ => {
                kill_tree(&mut login.child);
                break None;
            }
        }
    };
    // The reader thread may still be handing over the last lines.
    std::thread::sleep(Duration::from_millis(150));
    let log = login.log.lock().unwrap().clone();
    match status {
        Some(s) if s.success() && sent.is_ok() && cli.dir.join(AUTH_FILE).is_file() => Ok(()),
        Some(_) => Err(format!("Signing in didn't work. {}", reason(&log))),
        None => Err("Signing in took too long and was stopped. Check your connection and try again.".into()),
    }
}

pub fn cancel_login(mut login: Login) {
    kill_tree(&mut login.child);
}

/// Removes this computer from your Amazon account's device list and forgets the sign-in.
/// Returns a note if the sign-in was forgotten here but Amazon couldn't be told.
pub fn sign_out(cli: &Cli, library_cache: &Path) -> Res<Option<String>> {
    let _ = fs::remove_file(library_cache);
    let auth = cli.dir.join(AUTH_FILE);
    if !auth.exists() {
        return Ok(None);
    }
    let told = run(cli.cmd(&["manage", "auth-file", "remove", "-f", AUTH_FILE]), &|| false, &mut || {});
    if auth.exists() {
        fs::remove_file(&auth).map_err(|e| format!("Couldn't remove the saved sign-in: {e}"))?;
    }
    Ok(told.err().map(|e| {
        format!("Signed out here, but this computer may still be listed under your Amazon account's devices. ({e})")
    }))
}

// ------------------------------------------------------------------ library

/// Reads what `audible library export --format json` writes.
pub fn parse_library(json: &str) -> Res<Vec<Book>> {
    let rows: Vec<serde_json::Value> =
        serde_json::from_str(json).map_err(|e| format!("Couldn't read the library list: {e}"))?;
    let text = |row: &serde_json::Value, key: &str| match &row[key] {
        serde_json::Value::String(s) => s.trim().to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        _ => String::new(),
    };
    let mut books: Vec<Book> = rows
        .iter()
        .map(|row| {
            let (series, number) = (text(row, "series_title"), text(row, "series_sequence"));
            Book {
                asin: text(row, "asin"),
                title: text(row, "title"),
                authors: text(row, "authors"),
                narrators: text(row, "narrators"),
                series: if number.is_empty() { series } else { format!("{series}, book {number}") },
                minutes: row["runtime_length_min"].as_f64().unwrap_or(0.0) as u32,
                cover_url: text(row, "cover_url").trim_matches('-').to_string(),
                purchased: text(row, "purchase_date").chars().take(10).collect(),
                files: Vec::new(),
            }
        })
        // Podcast shows are listed with no length; there's nothing to download for those.
        .filter(|b| valid_asin(&b.asin) && b.minutes > 0)
        .collect();
    books.sort_by(|a, b| b.purchased.cmp(&a.purchased).then_with(|| a.title.cmp(&b.title)));
    Ok(books)
}

/// Your library, newest purchase first. Uses the saved copy unless `refresh` is set.
pub fn library(cli: &Cli, cache: &Path, refresh: bool, books_dir: &Path) -> Res<Vec<Book>> {
    if refresh || !cache.is_file() {
        let fresh = cache.with_extension("new");
        let out = fresh.to_string_lossy().into_owned();
        run(cli.cmd(&["library", "export", "--format", "json", "--output", &out]), &|| false, &mut || {})?;
        fs::rename(&fresh, cache).map_err(|e| e.to_string())?;
    }
    let mut books = parse_library(&fs::read_to_string(cache).map_err(|e| e.to_string())?)?;
    let mut have = unlocked(books_dir);
    for b in &mut books {
        b.files = have.remove(&b.asin).unwrap_or_default();
    }
    Ok(books)
}

fn valid_asin(asin: &str) -> bool {
    (8..=16).contains(&asin.len()) && asin.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Unlocked books are saved as "Title [ASIN].m4b", so the folder itself is the record.
fn unlocked(books_dir: &Path) -> HashMap<String, Vec<PathBuf>> {
    let mut found: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for entry in fs::read_dir(books_dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let asin = stem.rsplit_once('[').and_then(|(_, rest)| rest.strip_suffix(']'));
        if let Some(asin) = asin.filter(|a| valid_asin(a) && path.is_file()) {
            found.entry(asin.to_string()).or_default().push(path);
        }
    }
    for files in found.values_mut() {
        files.sort_by_cached_key(|p| engine::natural_key(&p.to_string_lossy()));
    }
    found
}

// ----------------------------------------------------------------- fetching

/// The parts of a voucher file this app uses. audible-cli saves one beside each download.
#[derive(Debug, Default, PartialEq)]
struct Voucher {
    key: String,
    iv: String,
    bytes: u64,
}

fn read_voucher(path: &Path) -> Res<Voucher> {
    let v: serde_json::Value = fs::read_to_string(path)
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
        .map_err(|e| format!("Couldn't read the licence file for this book: {e}"))?;
    let licence = &v["content_license"];
    let hex = |name: &str| {
        let s = licence["license_response"][name].as_str().unwrap_or("").to_string();
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_hexdigit()) { String::new() } else { s }
    };
    Ok(Voucher {
        key: hex("key"),
        iv: hex("iv"),
        bytes: licence["content_metadata"]["content_reference"]["content_size_in_bytes"].as_u64().unwrap_or(0),
    })
}

fn files_with(dir: &Path, exts: &[&str]) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && exts.contains(&engine::ext(p).as_str()))
        .collect();
    found.sort_by_cached_key(|p| engine::natural_key(&p.to_string_lossy()));
    found
}

/// How far a download has got, from the files in its folder.
fn download_progress(work: &Path) -> (u64, u64) {
    let total = files_with(work, &["voucher"]).iter().filter_map(|p| read_voucher(p).ok()).map(|v| v.bytes).sum();
    let done = files_with(work, &["aaxc", "mp3", "resume", "tmp"])
        .iter()
        .filter_map(|p| fs::metadata(p).ok())
        .map(|m| m.len())
        .sum();
    (done, total)
}

fn move_file(from: &Path, to: &Path) -> Res<()> {
    let _ = fs::remove_file(to);
    // rename can't cross drives, so fall back to a copy.
    fs::rename(from, to)
        .or_else(|_| fs::copy(from, to).and_then(|_| fs::remove_file(from)))
        .map_err(|e| format!("Couldn't save {}: {e}", to.display()))
}

/// Downloads one book and saves a playable copy in `books_dir`.
/// `work_root` holds the download while it's in progress; a stopped download carries on from
/// where it was next time. Returns the saved files, in playing order.
pub fn fetch(
    cli: &Cli,
    book: &Book,
    books_dir: &Path,
    work_root: &Path,
    stop: &(dyn Fn() -> bool + Sync),
    report: &dyn Fn(Progress),
) -> Res<Vec<PathBuf>> {
    if !valid_asin(&book.asin) {
        return Err("That book has no usable Audible ID".into());
    }
    let work = work_root.join(&book.asin);
    fs::create_dir_all(&work).map_err(|e| format!("Couldn't create {}: {e}", work.display()))?;
    fs::create_dir_all(books_dir).map_err(|e| format!("Couldn't create {}: {e}", books_dir.display()))?;

    let out_dir = work.to_string_lossy().into_owned();
    let cmd = cli.cmd(&[
        "download", "--asin", &book.asin, "--aaxc", "--quality", "best", "--output-dir", &out_dir,
        "--filename-mode", "asin_only", "--jobs", "1", "--no-confirm", "--no-progress",
    ]);
    let log = run(cmd, stop, &mut || {
        let (done, total) = download_progress(&work);
        report(Progress { stage: "download", done: done as f64, total: total as f64 });
    })?;

    let sources = files_with(&work, &["aaxc", "mp3"]);
    if sources.is_empty() {
        // Some failures, such as a refused file, are only mentioned along the way.
        let why = if log.contains("error: ") { reason(&log) } else { "The book may not be downloadable.".into() };
        return Err(format!("audible-cli finished, but there was no audio file. {why}"));
    }
    let name = engine::safe_name(&book.title, 80);
    let total = f64::from(book.minutes) * 60.0;
    let each = total / sources.len() as f64;
    let mut saved = Vec::new();
    for (i, source) in sources.iter().enumerate() {
        let part = if sources.len() > 1 { format!(" part {}", i + 1) } else { String::new() };
        let locked = engine::ext(source) == "aaxc";
        let to = books_dir.join(format!("{name}{part} [{}].{}", book.asin, if locked { "m4b" } else { "mp3" }));
        if locked {
            let voucher = read_voucher(&source.with_extension("voucher"))?;
            let ready = work.join(format!("unlocked-{}.m4b", i + 1));
            let before = each * i as f64;
            unlock(source, &voucher, &ready, stop, &|part| {
                report(Progress { stage: "unlock", done: before + part * each, total });
            })?;
            move_file(&ready, &to)?;
        } else {
            move_file(source, &to)?;
        }
        saved.push(to);
    }
    // Only the app's own working copy, and only once the playable one is safely saved.
    let _ = fs::remove_dir_all(&work);
    Ok(saved)
}

/// Saves an Audible download as an ordinary M4B. The audio itself isn't re-encoded.
fn unlock(
    source: &Path,
    voucher: &Voucher,
    to: &Path,
    stop: &(dyn Fn() -> bool + Sync),
    on_part: &dyn Fn(f64),
) -> Res<()> {
    let (Some(key), Some(iv)) = (sixteen(&voucher.key), sixteen(&voucher.iv)) else {
        return Err("The licence file for this book has no key in it, so it can't be unlocked.".into());
    };
    mp4::unlock(source, to, &key, &iv, stop, on_part)?;
    let made = engine::probe(to);
    if let Some(problem) = made.problem {
        return Err(format!("The unlocked file isn't usable: {problem}"));
    }
    // With the wrong key everything looks right until it's played, so listen to a little.
    let length = made.duration.min(10.0);
    let heard = match audio::decode(to, None, (0.0, length), stop, &mut |_| Ok(())) {
        Err(e) if e != CANCELLED => return Err(format!("The unlocked file doesn't play. {e}")),
        other => other?,
    };
    if heard < length * 0.9 {
        return Err("The unlocked file doesn't play. The key in its licence file may be wrong.".into());
    }
    Ok(())
}

/// Reads 16 bytes written as hex.
fn sixteen(hex: &str) -> Option<[u8; 16]> {
    if hex.len() != 32 || !hex.is_ascii() {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..16).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()).collect();
    bytes?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_an_exported_library() {
        let json = r#"[
            {"asin": "B00OLDER01", "title": "Older", "authors": "A. Writer", "runtime_length_min": 61,
             "purchase_date": "2020-01-02T03:04:05Z", "cover_url": "-"},
            {"asin": "B00NEWER02", "title": "Newer", "authors": "B. Writer, C. Writer", "narrators": "N. Reader",
             "series_title": "Saga", "series_sequence": "2", "runtime_length_min": 600,
             "purchase_date": "2026-05-06T00:00:00Z", "cover_url": "https://m.media-amazon.com/images/I/x.jpg"},
            {"asin": "B00PODCAST", "title": "A show with no length"},
            {"asin": "../etc", "title": "Bad id", "runtime_length_min": 5}
        ]"#;
        let books = parse_library(json).unwrap();
        assert_eq!(books.iter().map(|b| b.title.as_str()).collect::<Vec<_>>(), ["Newer", "Older"]);
        assert_eq!(books[0].series, "Saga, book 2");
        assert_eq!(books[0].purchased, "2026-05-06");
        assert_eq!(books[1].cover_url, "");
        assert!(parse_library("not json").is_err());
    }

    #[test]
    fn picks_the_useful_error_line() {
        assert_eq!(reason("Traceback\n  File x\nerror: No profile set\n"), "No profile set");
        assert_eq!(reason("error: Uncaught Exception\nTraceback\nKeyError: 'x'\n"), "KeyError: 'x'");
        assert!(reason("error: Client error '401 Unauthorized'").starts_with("Audible didn't accept"));
        assert_eq!(reason("Please insert the copied url (after login): error: Nope"), "Nope");
        assert!(!reason("").is_empty());
        let failed = "error: download_aaxc failed for A: Book (B004010000): LicenseDenied: License not granted\n\
                      No new files downloaded.\n\
                      error: 1 job(s) failed. Use --ignore-errors to download the rest anyway\n";
        let said = reason(failed);
        assert!(said.starts_with("Audible wouldn't license"), "{said}");
        assert!(said.contains("A: Book (B004010000): LicenseDenied: License not granted"), "{said}");
        assert_eq!(reason("error: Error downloading x. Message: <a>\nerror: </a>\n"), "Error downloading x. Message: <a>");
    }

    #[test]
    fn spots_the_address_with_the_code() {
        assert!(has_code("https://www.amazon.com.au/ap/maplanding?x=1&openid.oa2.authorization_code=abc"));
        assert!(!has_code("https://www.amazon.com.au/ap/signin?openid.oa2.response_type=code"));
        assert!(!has_code("javascript:openid.oa2.authorization_code=abc"));
    }

    #[test]
    fn config_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        write_config(dir.path(), "uk").unwrap();
        assert_eq!(signed_in(dir.path()), None, "no sign-in file yet");
        fs::write(dir.path().join(AUTH_FILE), "{}").unwrap();
        assert_eq!(signed_in(dir.path()).as_deref(), Some("uk"));
    }

    #[test]
    fn finds_unlocked_books_by_the_id_in_their_name() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["Big Book part 10 [B00AAAAAA1].m4b", "Big Book part 2 [B00AAAAAA1].m4b", "Other [B00BBBBBB2].m4b", "notes [draft].txt"] {
            fs::write(dir.path().join(name), "x").unwrap();
        }
        let found = unlocked(dir.path());
        assert_eq!(found.len(), 2);
        let parts: Vec<_> = found["B00AAAAAA1"].iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(parts, ["Big Book part 2 [B00AAAAAA1].m4b", "Big Book part 10 [B00AAAAAA1].m4b"]);
    }

    #[test]
    fn reads_a_voucher() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.voucher");
        fs::write(&path, r#"{"content_license": {"license_response": {"key": "00ff", "iv": "zz; rm"},
            "content_metadata": {"content_reference": {"content_size_in_bytes": 1234}}}}"#).unwrap();
        assert_eq!(read_voucher(&path).unwrap(), Voucher { key: "00ff".into(), iv: String::new(), bytes: 1234 });
    }
}
