//! Everything that touches audio. No Tauri in here, so it can be tested on its own.

use crate::audio::{self, Chunk, Mp3Writer};
use crate::mp3::{self, Index};
use crate::mp4::Movie;
use crate::speech::{self, Loudness};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub type Res<T> = Result<T, String>;
pub const CANCELLED: &str = "Cancelled";

const AUDIO_EXT: &[&str] = &[
    "mp3", "m4a", "m4b", "flac", "wav", "ogg", "opus", "aac", "wma", "aax", "aaxc", "m4p",
];
const LOCKED_EXT: &[&str] = &["aax", "aaxc", "m4p"];
/// MP4 audio formats that mean the audio is encrypted.
const LOCKED_FORMATS: &[&[u8; 4]] = &[b"aavd", b"enca", b"drms"];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chapter {
    pub title: String,
    pub start: f64,
    pub end: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub path: PathBuf,
    pub name: String,
    pub title: String,
    pub album: String,
    pub codec: String,
    pub duration: f64,
    pub bitrate: u64,
    pub chapters: Vec<Chapter>,
    /// Set when the file can't be used; shown to the user as is.
    pub problem: Option<String>,
}

/// What to say at the start of each part.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Announce {
    None,
    /// The chapter and part number.
    Chapter,
    /// How far into the book the part starts.
    Time,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Options {
    pub use_chapters: bool,
    pub target_minutes: f64,
    pub bitrate_kbps: u32,
    pub mono: bool,
    /// Cut MP3 sources without re-encoding them.
    pub keep_mp3: bool,
    pub announce: Announce,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Part {
    pub source: PathBuf,
    pub start: f64,
    pub end: f64,
    pub label: String,
    pub file_name: String,
    /// The recordings to play at the start. Empty for none.
    pub spoken: Vec<String>,
    /// The part is the entire source file.
    pub whole: bool,
    /// Copy the MP3 stream instead of re-encoding.
    pub copy: bool,
    /// False when no pause was found near the cut that ends this part.
    pub clean_end: bool,
    pub est_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Silence {
    pub start: f64,
    pub end: f64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    /// "scan", "convert" or "copy", and for Audible books "download" or "unlock"
    pub stage: &'static str,
    pub done: f64,
    pub total: f64,
}

/// A program that runs without opening a console window.
pub(crate) fn command(program: &Path) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

// ------------------------------------------------------------------ reading

pub(crate) fn ext(p: &Path) -> String {
    p.extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

/// Expands folders and returns audio files in natural order (2 before 10).
pub fn collect(paths: &[PathBuf]) -> Vec<PathBuf> {
    fn walk(dir: &Path, depth: u8, out: &mut Vec<PathBuf>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            // Skips hidden files, including the "._" ones macOS leaves on USB drives.
            if e.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            if p.is_dir() {
                if depth > 0 {
                    walk(&p, depth - 1, out);
                }
            } else if AUDIO_EXT.contains(&ext(&p).as_str()) {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    for p in paths {
        if p.is_dir() {
            walk(p, 5, &mut out);
        } else {
            out.push(p.clone());
        }
    }
    out.sort_by_cached_key(|p| natural_key(&p.to_string_lossy()));
    let mut seen = HashSet::new();
    out.retain(|p| seen.insert(p.clone()));
    out
}

/// Splits text into (word, number) pairs so numbers compare by value.
pub(crate) fn natural_key(s: &str) -> Vec<(String, u64)> {
    let mut key = Vec::new();
    let mut chars = s.chars().peekable();
    while chars.peek().is_some() {
        let mut text = String::new();
        while let Some(c) = chars.next_if(|c| !c.is_ascii_digit()) {
            text.extend(c.to_lowercase());
        }
        let mut n = 0u64;
        while let Some(c) = chars.next_if(|c| c.is_ascii_digit()) {
            n = n.saturating_mul(10).saturating_add(u64::from(c as u8 - b'0'));
        }
        key.push((text, n));
    }
    key
}

pub fn probe(path: &Path) -> Source {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let mut src = Source {
        path: path.to_path_buf(),
        name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        title: stem,
        ..Default::default()
    };
    if let Err(problem) = fill(path, &mut src) {
        src.problem = Some(problem);
    }
    src
}

fn fill(path: &Path, src: &mut Source) -> Res<()> {
    const LOCKED: &str = "Locked with DRM, so it can't be used";
    let ext = ext(path);
    if LOCKED_EXT.contains(&ext.as_str()) {
        return Err(LOCKED.into());
    }
    if ext == "wma" {
        return Err("WMA audio isn't supported".into());
    }
    let movie = Movie::read(path)?;
    if let Some(m) = &movie {
        if m.audio_format().is_some_and(|f| LOCKED_FORMATS.contains(&&f)) || m.brand.starts_with(b"aax") {
            return Err(LOCKED.into());
        }
    }
    let index = mp3_index(path, &|| false)?;
    let about = match (audio::about(path), &index) {
        (Ok(about), _) => about,
        // The frames are what matter, so an MP3 with odd tags is still fine.
        (Err(_), Some(_)) => Default::default(),
        (Err(e), None) => return Err(e),
    };
    if let Some(i) = &index {
        (src.codec, src.duration, src.bitrate) = ("mp3".into(), i.duration(), i.bitrate());
    } else {
        let bytes = fs::metadata(path).map_or(0, |m| m.len());
        (src.codec, src.duration) = (about.codec, about.duration);
        src.bitrate = (bytes as f64 * 8.0 / src.duration.max(0.1)) as u64;
    }
    if src.duration < 0.1 {
        return Err("Couldn't work out how long this file is".into());
    }
    if !about.title.is_empty() {
        src.title = about.title;
    }
    src.album = about.album;
    let mut chapters = movie.map_or(about.chapters, |m| m.chapters(path));
    chapters.sort_by(|a, b| a.1.total_cmp(&b.1));
    src.chapters = (0..chapters.len())
        .map(|i| Chapter {
            title: if chapters[i].0.is_empty() { format!("Chapter {}", i + 1) } else { chapters[i].0.clone() },
            start: chapters[i].1,
            end: chapters.get(i + 1).map_or(src.duration, |next| next.1),
        })
        .collect();
    Ok(())
}

/// Where the frames are, if it's an MP3.
fn mp3_index(path: &Path, stop: &(dyn Fn() -> bool + Sync)) -> Res<Option<Index>> {
    if ext(path) == "mp3" { Index::read(path, stop) } else { Ok(None) }
}

pub fn find_silences(src: &Source, stop: &(dyn Fn() -> bool + Sync), on_time: &dyn Fn(f64)) -> Res<Vec<Silence>> {
    const QUIET: f32 = 0.0178; // -35 dB
    const SHORTEST: f64 = 0.4;
    let index = mp3_index(&src.path, stop)?;
    let mut found: Vec<Silence> = Vec::new();
    // When the current quiet spell began, and when the audio so far ends.
    let mut since: Option<f64> = None;
    let mut now = 0.0;
    let mut reported = 0.0;
    let mut close = |since: &mut Option<f64>, end: f64| {
        if let Some(start) = since.take().filter(|s| end - s >= SHORTEST) {
            found.push(Silence { start, end });
        }
    };
    audio::decode(&src.path, index.as_ref(), (0.0, f64::INFINITY), stop, &mut |chunk| {
        let step = 1.0 / f64::from(chunk.rate);
        for (i, frame) in chunk.samples.chunks_exact(chunk.channels).enumerate() {
            let time = chunk.time + i as f64 * step;
            if frame.iter().all(|s| s.abs() < QUIET) {
                since.get_or_insert(time);
            } else if since.is_some() {
                close(&mut since, time);
            }
        }
        now = chunk.time + (chunk.samples.len() / chunk.channels) as f64 * step;
        if now - reported > 20.0 {
            reported = now;
            on_time(now);
        }
        Ok(())
    })?;
    close(&mut since, now);
    Ok(found)
}

// ----------------------------------------------------------------- planning

/// Chapters as gap-free sections covering the whole file.
fn sections(src: &Source, use_chapters: bool) -> Vec<(String, f64, f64)> {
    let mut starts: Vec<(&str, f64)> = Vec::new();
    if use_chapters && src.chapters.len() > 1 {
        for c in &src.chapters {
            let after_last = starts.last().map_or(true, |l| c.start - l.1 > 0.5);
            if after_last && src.duration - c.start > 0.5 {
                starts.push((&c.title, c.start));
            }
        }
    }
    if starts.len() < 2 {
        return vec![(src.title.clone(), 0.0, src.duration)];
    }
    starts[0].1 = 0.0;
    (0..starts.len())
        .map(|i| {
            let end = starts.get(i + 1).map_or(src.duration, |n| n.1);
            (starts[i].0.to_string(), starts[i].1, end)
        })
        .collect()
}

/// A section only gets split once it's well over the target, so you never get a tiny last part.
fn too_long(len: f64, target: f64) -> bool {
    len > target * 1.4
}

pub fn needs_scan(src: &Source, o: &Options) -> bool {
    src.problem.is_none()
        && sections(src, o.use_chapters).iter().any(|(_, s, e)| too_long(e - s, o.target_minutes * 60.0))
}

/// Returns the cut points inside a section, and whether each one landed in a pause.
fn cuts(start: f64, end: f64, target: f64, silences: &[Silence]) -> Vec<(f64, bool)> {
    let len = end - start;
    if !too_long(len, target) {
        return Vec::new();
    }
    let n = (len / target).round().max(2.0) as usize;
    // Narrow enough that neighbouring cuts can't cross.
    let window = (target * 0.35).min(90.0);
    (1..n)
        .map(|i| {
            let ideal = start + len * i as f64 / n as f64;
            // Near is good, and so is long: long pauses tend to be paragraph or scene breaks.
            let score = |s: &Silence| {
                ((s.start + s.end) / 2.0 - ideal).abs() / window - (s.end - s.start).min(2.0) * 0.25
            };
            silences
                .iter()
                .filter(|s| ((s.start + s.end) / 2.0 - ideal).abs() <= window)
                .min_by(|a, b| score(a).total_cmp(&score(b)))
                .map_or((ideal, false), |s| ((s.start + s.end) / 2.0, true))
        })
        .collect()
}

pub fn plan(sources: &[(Source, Vec<Silence>)], o: &Options) -> Vec<Part> {
    let mut parts = Vec::new();
    let usable: Vec<_> = sources.iter().filter(|(s, _)| s.problem.is_none()).collect();
    // Where the current file starts in its book, for books that come as several files.
    let mut offset = 0.0;
    for (n, (src, silences)) in usable.iter().enumerate() {
        offset = match n.checked_sub(1).map(|before| &usable[before].0) {
            Some(before) if !src.album.is_empty() && src.album == before.album => offset + before.duration,
            _ => 0.0,
        };
        let secs = sections(src, o.use_chapters);
        let copy = o.keep_mp3 && src.codec == "mp3" && ext(&src.path) == "mp3";
        let titles: Vec<&str> = secs.iter().map(|(title, ..)| title.as_str()).collect();
        let leads = speech::leads(&titles, (usable.len() > 1).then_some(n + 1));
        for ((title, start, end), lead) in secs.iter().zip(&leads) {
            let inner = cuts(*start, *end, o.target_minutes * 60.0, silences);
            let count = inner.len() + 1;
            let mut from = *start;
            for (i, (to, clean)) in inner.into_iter().chain([(*end, true)]).enumerate() {
                let bits = if copy { src.bitrate as f64 } else { f64::from(o.bitrate_kbps) * 1000.0 };
                let spoken = match o.announce {
                    Announce::None => Vec::new(),
                    Announce::Chapter => speech::with_part(lead, i + 1, count),
                    Announce::Time => speech::time(offset + from),
                };
                let extra = if spoken.is_empty() { 0.0 } else { 4.0 };
                parts.push(Part {
                    source: src.path.clone(),
                    start: from,
                    end: to,
                    label: if count > 1 { format!("{title} part {}", i + 1) } else { title.clone() },
                    file_name: String::new(),
                    spoken,
                    whole: secs.len() == 1 && count == 1,
                    copy,
                    clean_end: clean,
                    est_bytes: ((to - from + extra) * bits / 8.0) as u64 + 4096,
                });
                from = to;
            }
        }
    }
    let width = parts.len().to_string().len().max(3);
    for (i, p) in parts.iter_mut().enumerate() {
        // The part number goes last, so shorten the title rather than the end.
        let (title, tail) = match p.label.rfind(" part ") {
            Some(at) => p.label.split_at(at),
            None => (p.label.as_str(), ""),
        };
        p.file_name = format!("{:0width$} {}{tail}.mp3", i + 1, safe_name(title, 48));
    }
    parts
}

/// Makes text safe as a file name on FAT32, which is what swim players use.
pub fn safe_name(s: &str, max: usize) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { ' ' } else { c })
        .collect();
    let joined = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = joined.chars().take(max).collect();
    let name = cut.trim_matches(|c| c == '.' || c == ' ').to_string();
    let upper = name.split('.').next().unwrap_or("").to_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&upper.as_str())
        || (upper.len() == 4 && (upper.starts_with("COM") || upper.starts_with("LPT")));
    match (name.is_empty(), reserved) {
        (true, _) => "Untitled".into(),
        (_, true) => format!("_{name}"),
        _ => name,
    }
}

// ------------------------------------------------------------------ writing

/// The spoken start of a part, as loud as the audio that comes after it.
fn announcement(part: &Part, index: Option<&Index>, rate: u32, stop: &(dyn Fn() -> bool + Sync)) -> Res<Vec<f32>> {
    let mut heard = Loudness::default();
    let span = (part.start, part.end.min(part.start + 30.0));
    audio::decode(&part.source, index, span, stop, &mut |chunk| {
        heard.add(&chunk);
        Ok(())
    })?;
    speech::say(&part.spoken, rate, heard.level())
}

fn convert(
    part: &Part,
    index: Option<&Index>,
    number: usize,
    album: &str,
    o: &Options,
    out: &Path,
    stop: &(dyn Fn() -> bool + Sync),
    on_time: &dyn Fn(f64),
) -> Res<()> {
    let announce = !part.spoken.is_empty();
    if part.whole && part.copy && !announce {
        fs::copy(&part.source, out).map_err(|e| format!("Couldn't read {}: {e}", part.source.display()))?;
        return Ok(());
    }
    let len = part.end - part.start;
    let fail = |e: std::io::Error| format!("Couldn't write {}: {e}", out.display());
    let mut file = BufWriter::new(fs::File::create(out).map_err(fail)?);
    file.write_all(&mp3::tag(&part.label, album, number)).map_err(fail)?;
    let got = match index {
        Some(index) if part.copy => {
            let intro = if announce {
                let (rate, mono, kbps) = index.sound();
                audio::mp3_frames(&announcement(part, Some(index), rate, stop)?, rate, mono, kbps)?
            } else {
                Vec::new()
            };
            let got = index.cut(&part.source, part.start, part.end, &intro, &mut file)?;
            file.flush().map_err(fail)?;
            got
        }
        _ => {
            let mut mp3 = Mp3Writer::new(file, o)?;
            let mut reported = 0.0;
            let mut started = false;
            let got = audio::decode(&part.source, index, (part.start, part.end), stop, &mut |chunk| {
                let done = chunk.time - part.start;
                if done - reported > 5.0 {
                    reported = done;
                    on_time(done);
                }
                // The sample rate isn't known until there's some audio.
                if announce && !started {
                    let samples = announcement(part, index, chunk.rate, stop)?;
                    mp3.write(&Chunk { samples: &samples, channels: 1, rate: chunk.rate, time: 0.0 })?;
                }
                started = true;
                mp3.write(&chunk)
            })?;
            if got > 0.0 {
                mp3.finish()?;
            }
            got
        }
    };
    // A damaged source can stop early or have gaps, so check the length that came out.
    if (got - len).abs() > 2.0 {
        return Err(format!(
            "\"{}\" came out {got:.0}s long instead of {len:.0}s. The source file may be damaged.",
            part.file_name
        ));
    }
    Ok(())
}

/// Converts every part to a temporary folder, then copies them to `dest` one at a time.
/// Copying in order matters: many players play files in the order they were written, and some
/// seem to tell that from the files' times. So each file also gets a later time than the one before.
/// If it fails or is cancelled, everything it wrote to `dest` is removed again.
pub fn run(
    parts: &[Part],
    dest: &Path,
    folder: Option<&str>,
    o: &Options,
    stop: &(dyn Fn() -> bool + Sync),
    report: &(dyn Fn(Progress) + Sync),
) -> Res<PathBuf> {
    if parts.is_empty() {
        return Err("There's nothing to copy".into());
    }
    if !dest.is_dir() {
        return Err("The destination isn't there any more. Is the player still plugged in?".into());
    }
    let folder = folder.map(|f| safe_name(f, 48));
    let target = folder.as_ref().map_or(dest.to_path_buf(), |f| dest.join(f));
    if let Some(p) = parts.iter().find(|p| target.join(&p.file_name).exists()) {
        return Err(format!(
            "\"{}\" is already there. Pick a different folder name, or remove the old files first.",
            p.file_name
        ));
    }
    let estimate: u64 = parts.iter().map(|p| p.est_bytes).sum();
    check_space(dest, estimate)?;

    let temp = tempfile::Builder::new().prefix(concat!(env!("CARGO_PKG_NAME"), "-")).tempdir().map_err(|e| e.to_string())?;
    check_space(temp.path(), estimate)?;

    // Parts share their source's index, so each file is only gone through once.
    let mut indexes: HashMap<&Path, Option<Index>> = HashMap::new();
    for p in parts.iter().filter(|p| !(p.whole && p.copy && p.spoken.is_empty())) {
        if !indexes.contains_key(p.source.as_path()) {
            indexes.insert(&p.source, mp3_index(&p.source, stop)?);
        }
    }

    // Convert, several at once.
    let total: f64 = parts.iter().map(|p| p.end - p.start).sum();
    let album = folder.clone().unwrap_or_default();
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let error: Mutex<Option<String>> = Mutex::new(None);
    let done = Mutex::new(vec![0.0f64; parts.len()]);
    let halt = || stop() || failed.load(Ordering::Relaxed);
    let workers = std::thread::available_parallelism().map_or(2, |n| n.get()).min(8).min(parts.len());
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= parts.len() || halt() {
                    return;
                }
                let p = &parts[i];
                let tick = |t: f64| {
                    let mut d = done.lock().unwrap();
                    d[i] = t.clamp(0.0, p.end - p.start);
                    report(Progress { stage: "convert", done: d.iter().sum(), total });
                };
                let index = indexes.get(p.source.as_path()).and_then(|i| i.as_ref());
                match convert(p, index, i + 1, &album, o, &temp.path().join(&p.file_name), &halt, &tick) {
                    Ok(()) => tick(p.end - p.start),
                    Err(e) => {
                        // Keep the first real error; the others are just workers being stopped.
                        if !failed.swap(true, Ordering::Relaxed) {
                            *error.lock().unwrap() = Some(e);
                        }
                    }
                }
            });
        }
    });
    if stop() {
        return Err(CANCELLED.into());
    }
    if let Some(e) = error.into_inner().unwrap() {
        return Err(e);
    }

    // Copy, strictly in order.
    let sizes: Vec<u64> = parts
        .iter()
        .map(|p| fs::metadata(temp.path().join(&p.file_name)).map(|m| m.len()))
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    let bytes: u64 = sizes.iter().sum();
    check_space(dest, bytes)?;
    let made_folder = !target.exists();
    fs::create_dir_all(&target).map_err(|e| format!("Couldn't create the folder: {e}"))?;
    let mut written: Vec<PathBuf> = Vec::new();
    let mut copied = 0u64;
    let first = first_time(dest);
    let result = parts.iter().enumerate().try_for_each(|(i, p)| {
        let to = target.join(&p.file_name);
        let time = first + TIME_STEP * i as u32;
        copy_one(&temp.path().join(&p.file_name), &to, time, &mut written, stop, &mut |n| {
            copied += n;
            report(Progress { stage: "copy", done: copied as f64, total: bytes as f64 });
        })
    });
    if let Err(e) = result {
        for f in &written {
            let _ = fs::remove_file(f);
        }
        if made_folder {
            let _ = fs::remove_dir(&target);
        }
        return Err(e);
    }
    Ok(target)
}

/// FAT drives keep modified times to the nearest two seconds, and several parts can be copied in
/// that time. Any closer together and they'd tie, leaving the player to pick an order.
const TIME_STEP: Duration = Duration::from_secs(2);

/// The time to give the first file: now, or just after the newest audio already in `dest`.
fn first_time(dest: &Path) -> SystemTime {
    let newest = collect(&[dest.to_path_buf()])
        .iter()
        .filter_map(|p| fs::metadata(p).and_then(|m| m.modified()).ok())
        .fold(SystemTime::now(), SystemTime::max);
    let step = TIME_STEP.as_secs();
    let seconds = newest.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    UNIX_EPOCH + Duration::from_secs((seconds / step + 1) * step)
}

fn set_time(file: &fs::File, time: SystemTime) -> std::io::Result<()> {
    let times = fs::FileTimes::new().set_modified(time);
    #[cfg(windows)]
    let times = std::os::windows::fs::FileTimesExt::set_created(times, time);
    file.set_times(times)
}

fn copy_one(
    from: &Path,
    to: &Path,
    time: SystemTime,
    written: &mut Vec<PathBuf>,
    stop: &(dyn Fn() -> bool + Sync),
    on_bytes: &mut dyn FnMut(u64),
) -> Res<()> {
    let fail = |e: std::io::Error| format!("Couldn't write {}: {e}", to.display());
    let mut r = fs::File::open(from).map_err(fail)?;
    // create_new means an existing file is never overwritten.
    let mut w = fs::OpenOptions::new().write(true).create_new(true).open(to).map_err(fail)?;
    written.push(to.to_path_buf());
    let mut buf = vec![0u8; 1 << 20];
    loop {
        if stop() {
            return Err(CANCELLED.into());
        }
        let n = r.read(&mut buf).map_err(fail)?;
        if n == 0 {
            break;
        }
        w.write_all(&buf[..n]).map_err(fail)?;
        on_bytes(n as u64);
    }
    // Not every drive lets times be set. The files are still written in order.
    let _ = set_time(&w, time);
    // Wait until it's really on the player, not just in the OS cache.
    w.sync_all().map_err(fail)
}

fn check_space(at: &Path, need: u64) -> Res<()> {
    let free = fs4::available_space(at).map_err(|e| format!("Couldn't check free space: {e}"))?;
    if need > free {
        let mb = |b: u64| b.div_ceil(1_000_000);
        return Err(format!(
            "Not enough space on {}: needs about {} MB and has {} MB free.",
            at.display(), mb(need), mb(free)
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order() {
        let mut v = vec!["Ch 10", "ch 2", "Ch 1"];
        v.sort_by_cached_key(|s| natural_key(s));
        assert_eq!(v, ["Ch 1", "ch 2", "Ch 10"]);
    }

    #[test]
    fn names_are_fat_safe() {
        assert_eq!(safe_name("What? A/B: \"test\"...", 48), "What A B test");
        assert_eq!(safe_name("con", 48), "_con");
        assert_eq!(safe_name("???", 48), "Untitled");
        assert_eq!(safe_name("ééééé", 3), "ééé");
    }

    #[test]
    fn cuts_stay_in_order_and_cover_the_section() {
        // Pauses placed awkwardly, for a wide range of lengths.
        for len in (100..4000).step_by(37) {
            let len = f64::from(len);
            let silences: Vec<Silence> = (0..400)
                .map(|i| f64::from(i) * 13.7 + f64::from(i % 5))
                .map(|s| Silence { start: s, end: s + 0.5 })
                .collect();
            let mut last = 0.0;
            for (c, _) in cuts(0.0, len, 120.0, &silences) {
                assert!(c > last + 1.0 && c < len - 1.0, "len {len}: {c} after {last}");
                last = c;
            }
        }
    }
}
