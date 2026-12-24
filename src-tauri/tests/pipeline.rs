//! Runs the real thing on short made-up recordings. Nothing needs installing.
//! `data/book.m4b` is a tone that goes quiet for the last second of every 10, with three chapters.

use app_lib::engine::*;
use mp3lame_encoder::{max_required_buffer_size, Builder, FlushNoGap, MonoPcm, Quality, VbrMode};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn book(dir: &Path) -> PathBuf {
    let out = dir.join("book.m4b");
    std::fs::write(&out, include_bytes!("data/book.m4b")).unwrap();
    out
}

/// The same pattern of tone and quiet as an MP3 with a bitrate that varies, and nothing in the
/// file to say how long it is.
fn vbr_mp3(seconds: usize) -> Vec<u8> {
    const RATE: usize = 44100;
    let sound: Vec<f32> = (0..seconds * RATE)
        .map(|i| i as f32 / RATE as f32)
        .map(|t| if t % 10.0 < 9.0 { 0.3 * (t % 1.0 * 440.0 * std::f32::consts::TAU).sin() } else { 0.0 })
        .collect();
    let mut encoder = Builder::new()
        .unwrap()
        .with_sample_rate(RATE as u32).unwrap()
        .with_num_channels(1).unwrap()
        .with_vbr_mode(VbrMode::Mtrh).unwrap()
        .with_vbr_quality(Quality::Good).unwrap()
        .with_to_write_vbr_tag(false).unwrap()
        .build()
        .unwrap();
    let mut out = Vec::with_capacity(max_required_buffer_size(sound.len()) + 7200);
    encoder.encode_to_vec(MonoPcm(&sound[..]), &mut out).unwrap();
    encoder.flush_to_vec::<FlushNoGap>(&mut out).unwrap();
    out
}

fn opts() -> Options {
    Options { use_chapters: true, target_minutes: 2.0, bitrate_kbps: 64, mono: true, keep_mp3: true, announce: Announce::None }
}

fn plan_for(path: &Path, o: &Options) -> Vec<Part> {
    let src = probe(path);
    assert_eq!(src.problem, None);
    let pauses = find_silences(&src, &|| false, &|_| {}).unwrap();
    plan(&[(src, pauses)], o)
}

fn go(parts: &[Part], dest: &Path) -> Result<PathBuf, String> {
    run(parts, dest, Some("My: Book"), &opts(), &|| false, &|_| {})
}

#[test]
fn splits_a_book_on_chapters_and_pauses() {
    let dir = tempfile::tempdir().unwrap();
    let parts = plan_for(&book(dir.path()), &opts());
    let names: Vec<_> = parts.iter().map(|p| p.file_name.as_str()).collect();
    assert_eq!(names, [
        "001 Intro.mp3", "002 What Why part 1.mp3", "003 What Why part 2.mp3", "004 What Why part 3.mp3",
        "005 End part 1.mp3", "006 End part 2.mp3",
    ]);
    // Every split inside a chapter falls in the quiet second.
    for p in [&parts[1], &parts[2], &parts[4]] {
        assert!(p.clean_end && p.end % 10.0 > 9.0, "cut at {}", p.end);
    }

    let dest = tempfile::tempdir().unwrap();
    let out = go(&parts, dest.path()).unwrap();
    assert_eq!(out, dest.path().join("My Book"));
    let mut total = 0.0;
    for p in &parts {
        let s = probe(&out.join(&p.file_name));
        assert_eq!(s.codec, "mp3");
        assert_eq!(s.title, p.label);
        total += s.duration;
    }
    assert!((total - 600.0).abs() < 1.0, "total {total}");

    // A second run must not overwrite anything.
    assert!(go(&parts, dest.path()).unwrap_err().contains("already there"));
}

#[test]
fn cuts_vbr_mp3_without_reencoding() {
    let dir = tempfile::tempdir().unwrap();
    let mp3 = dir.path().join("talk.mp3");
    std::fs::write(&mp3, vbr_mp3(600)).unwrap();
    let src = probe(&mp3);
    assert!((src.duration - 600.0).abs() < 0.2, "{}", src.duration);
    let parts = plan_for(&mp3, &opts());
    assert!(parts.len() > 3);
    assert!(parts.iter().all(|p| p.copy));
    let dest = tempfile::tempdir().unwrap();
    let out = go(&parts, dest.path()).unwrap();
    for p in &parts {
        assert!((probe(&out.join(&p.file_name)).duration - (p.end - p.start)).abs() < 0.1);
        // The first quiet second should end where the plan says it does.
        let s = probe(&out.join(&p.file_name));
        let q = find_silences(&s, &|| false, &|_| {}).unwrap();
        let expected = 10.0 - p.start % 10.0;
        assert!(
            q.iter().any(|x| (x.end - expected).abs() < 0.2 || (x.end - expected - 10.0).abs() < 0.2),
            "{}: expected a pause ending near {expected}, got {:?}", p.file_name, &q[..2]
        );
    }
}

#[test]
fn short_mp3_is_copied_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let mp3 = dir.path().join("song.mp3");
    std::fs::write(&mp3, vbr_mp3(30)).unwrap();
    let parts = plan_for(&mp3, &opts());
    let dest = tempfile::tempdir().unwrap();
    let out = go(&parts, dest.path()).unwrap();
    assert_eq!(std::fs::read(&mp3).unwrap(), std::fs::read(out.join("001 song.mp3")).unwrap());
}

#[test]
fn file_times_follow_the_play_order() {
    let dir = tempfile::tempdir().unwrap();
    let parts = plan_for(&book(dir.path()), &opts());
    let dest = tempfile::tempdir().unwrap();
    let modified = |p: PathBuf| std::fs::metadata(p).unwrap().modified().unwrap();
    // A song that's already there, with a time in the future.
    let song = dest.path().join("song.mp3");
    std::fs::write(&song, b"mine").unwrap();
    let ahead = SystemTime::now() + Duration::from_secs(3600);
    std::fs::File::options().write(true).open(&song).unwrap().set_modified(ahead).unwrap();
    let mut last = modified(song.clone());
    for folder in ["One", "Two"] {
        let out = run(&parts, dest.path(), Some(folder), &opts(), &|| false, &|_| {}).unwrap();
        for p in &parts {
            let time = modified(out.join(&p.file_name));
            // FAT only keeps even seconds, so that's what has to differ.
            let even = |t: SystemTime| t.duration_since(UNIX_EPOCH).unwrap().as_secs() / 2;
            assert!(even(time) > even(last), "{folder}/{}", p.file_name);
            last = time;
        }
    }
    assert_eq!(std::fs::read(&song).unwrap(), b"mine");
}

/// How many seconds longer a file is than the same one without an announcement.
fn spoken_start(file: &Path, plain: &Path) -> f64 {
    probe(file).duration - probe(plain).duration
}

#[test]
fn announces_chapters_and_parts() {
    let dir = tempfile::tempdir().unwrap();
    let o = Options { announce: Announce::Chapter, ..opts() };
    let parts = plan_for(&book(dir.path()), &o);
    let spoken: Vec<_> = parts.iter().map(|p| p.spoken.join(" ")).collect();
    assert_eq!(spoken, [
        "introduction", "chapter-1 part-1", "chapter-1 part-2", "chapter-1 part-3", "chapter-2 part-1", "chapter-2 part-2",
    ]);
    let dest = tempfile::tempdir().unwrap();
    let out = go(&parts, dest.path()).unwrap();
    let plain_dest = tempfile::tempdir().unwrap();
    let plain = go(&plan_for(&book(dir.path()), &opts()), plain_dest.path()).unwrap();
    for p in &parts {
        let extra = spoken_start(&out.join(&p.file_name), &plain.join(&p.file_name));
        assert!((1.3..5.0).contains(&extra), "{}: {extra}", p.file_name);
        // The book itself follows on, with its pauses where they were.
        let pauses = |f: PathBuf| find_silences(&probe(&f), &|| false, &|_| {}).unwrap();
        let (with, without) = (pauses(out.join(&p.file_name)), pauses(plain.join(&p.file_name)));
        let second = without.iter().find(|x| x.start > 5.0).unwrap();
        assert!(with.iter().any(|x| (x.start - second.start - extra).abs() < 0.1), "{with:?} {second:?} {extra}");
    }
}

#[test]
fn announces_the_time() {
    let dir = tempfile::tempdir().unwrap();
    let o = Options { announce: Announce::Time, ..opts() };
    let src = probe(&book(dir.path()));
    let pauses = find_silences(&src, &|| false, &|_| {}).unwrap();
    let said = |parts: &[Part]| parts.iter().map(|p| p.spoken.join(" ")).collect::<Vec<_>>();
    let one = plan(&[(src.clone(), pauses.clone())], &o);
    for (p, said) in one.iter().zip(said(&one)).skip(1) {
        assert_eq!(said, format!("minutes-{}", (p.start / 60.0).round().max(1.0)), "{}", p.start);
    }
    assert_eq!(one[0].spoken, ["beginning"]);
    let dest = tempfile::tempdir().unwrap();
    let out = go(&one, dest.path()).unwrap();
    for p in &one {
        let extra = probe(&out.join(&p.file_name)).duration - (p.end - p.start);
        assert!((1.0..4.0).contains(&extra), "{}: {extra}", p.file_name);
    }

    // The time carries on through the files of one book, and starts again for another.
    let file = |album: &str| (Source { album: album.into(), ..src.clone() }, pauses.clone());
    let several = said(&plan(&[file("One"), file("One"), file("Two"), file(""), file("")], &o));
    let firsts: Vec<_> = several.iter().step_by(one.len()).collect();
    assert_eq!(firsts, ["beginning", "minutes-10", "beginning", "beginning", "beginning"]);
}

#[test]
fn announces_without_reencoding_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let mp3 = dir.path().join("talk.mp3");
    for seconds in [30, 300] {
        std::fs::write(&mp3, vbr_mp3(seconds)).unwrap();
        let o = Options { announce: Announce::Chapter, ..opts() };
        let parts = plan_for(&mp3, &o);
        assert_eq!(parts[0].spoken, ["part-1"]);
        assert!(parts.iter().all(|p| p.copy));
        let dest = tempfile::tempdir().unwrap();
        let out = go(&parts, dest.path()).unwrap();
        let plain_dest = tempfile::tempdir().unwrap();
        let plain = go(&plan_for(&mp3, &opts()), plain_dest.path()).unwrap();
        for p in &parts {
            let (file, plain) = (out.join(&p.file_name), plain.join(&p.file_name));
            let extra = spoken_start(&file, &plain);
            assert!((1.3..4.0).contains(&extra), "{extra}");
            // Leaves out the frame at the start that says how long the audio is.
            let (with, without) = (std::fs::read(&file).unwrap(), std::fs::read(&plain).unwrap());
            assert!(with.ends_with(&without[2000..]));
        }
    }
}

#[test]
fn locked_and_broken_files_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let good = book(dir.path());
    // Same file with its sample format changed to the one encrypted audio uses.
    let mut bytes = std::fs::read(&good).unwrap();
    let at = bytes.windows(4).rposition(|w| w == b"mp4a").unwrap();
    bytes[at..at + 4].copy_from_slice(b"enca");
    let locked = dir.path().join("renamed.m4b");
    std::fs::write(&locked, bytes).unwrap();
    assert!(probe(&locked).problem.unwrap().contains("DRM"));

    let aax = dir.path().join("book.aax");
    std::fs::write(&aax, b"x").unwrap();
    assert!(probe(&aax).problem.unwrap().contains("DRM"));

    let junk = dir.path().join("junk.mp3");
    std::fs::write(&junk, vec![0u8; 5000]).unwrap();
    assert!(probe(&junk).problem.is_some());
}

#[test]
fn cancelling_during_the_copy_leaves_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let parts = plan_for(&book(dir.path()), &opts());
    let dest = tempfile::tempdir().unwrap();
    std::fs::write(dest.path().join("keep.mp3"), b"mine").unwrap();
    let stop = AtomicBool::new(false);
    let r = run(&parts, dest.path(), Some("Book"), &opts(), &|| stop.load(Ordering::Relaxed), &|p| {
        if p.stage == "copy" {
            stop.store(true, Ordering::Relaxed);
        }
    });
    assert_eq!(r.unwrap_err(), CANCELLED);
    let left: Vec<_> = std::fs::read_dir(dest.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left, ["keep.mp3"]);
}

#[test]
fn makes_new_mp3s_from_an_mp3() {
    let dir = tempfile::tempdir().unwrap();
    let mp3 = dir.path().join("talk.mp3");
    std::fs::write(&mp3, vbr_mp3(300)).unwrap();
    let o = Options { keep_mp3: false, mono: false, bitrate_kbps: 192, ..opts() };
    let parts = plan_for(&mp3, &o);
    assert!(parts.len() > 1 && parts.iter().all(|p| !p.copy));
    let dest = tempfile::tempdir().unwrap();
    let out = run(&parts, dest.path(), None, &o, &|| false, &|_| {}).unwrap();
    for p in &parts {
        let s = probe(&out.join(&p.file_name));
        assert!((s.duration - (p.end - p.start)).abs() < 0.2);
        assert!((s.bitrate as f64 - 192_000.0).abs() < 2_000.0, "{}", s.bitrate);
        // Cuts land in the middle of a pause, so each part starts and ends quietly.
        let q = find_silences(&s, &|| false, &|_| {}).unwrap();
        assert!(p.start == 0.0 || q[0].start < 0.05, "{:?}", q[0]);
    }
}

#[test]
fn a_file_that_ends_early_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let mp3 = dir.path().join("talk.mp3");
    std::fs::write(&mp3, vbr_mp3(300)).unwrap();
    let parts = plan_for(&mp3, &opts());
    let bytes = std::fs::read(&mp3).unwrap();
    std::fs::write(&mp3, &bytes[..bytes.len() / 2]).unwrap();
    let dest = tempfile::tempdir().unwrap();
    assert!(go(&parts, dest.path()).unwrap_err().contains("may be damaged"));
    assert!(!dest.path().read_dir().unwrap().any(|_| true));
}

#[test]
fn reads_both_kinds_of_mp4_chapters() {
    let dir = tempfile::tempdir().unwrap();
    let file = book(dir.path());
    let titles = |p: &Path| probe(p).chapters.into_iter().map(|c| (c.title, c.start.round())).collect::<Vec<_>>();
    let expected = [("Intro".to_string(), 0.0), ("What/Why?".into(), 60.0), ("End".into(), 400.0)];
    assert_eq!(titles(&file), expected);
    // Hide each kind in turn, so the other has to be used.
    for hidden in [b"tref", b"chpl"] {
        let mut bytes = std::fs::read(&file).unwrap();
        let at = bytes.windows(4).rposition(|w| w == hidden).unwrap();
        bytes[at..at + 4].copy_from_slice(b"free");
        let other = dir.path().join("other.m4b");
        std::fs::write(&other, bytes).unwrap();
        assert_eq!(titles(&other), expected);
    }
}

/// Puts the book's audio in a raw AAC file: just the samples, each with a small header.
fn raw_aac(book: &[u8]) -> Vec<u8> {
    let u32_at = |at: usize| u32::from_be_bytes(book[at..at + 4].try_into().unwrap()) as usize;
    let table = |name: &[u8]| book.windows(4).position(|w| w == name).unwrap() + 4;
    let (sizes, chunks, runs) = (table(b"stsz"), table(b"stco"), table(b"stsc"));
    let run = |i: usize| (u32_at(runs + 8 + 12 * i), u32_at(runs + 12 + 12 * i));
    let (mut out, mut sample, mut at_run) = (Vec::new(), 0, 0);
    for chunk in 0..u32_at(chunks + 4) {
        while at_run + 1 < u32_at(runs + 4) && run(at_run + 1).0 <= chunk + 1 {
            at_run += 1;
        }
        let mut at = u32_at(chunks + 8 + 4 * chunk);
        for _ in 0..run(at_run).1 {
            let size = u32_at(sizes + 12 + 4 * sample);
            let full = size + 7;
            // AAC-LC, 22.05 kHz, mono.
            out.extend([0xFF, 0xF1, 0x5C, 0x40 | (full >> 11) as u8, (full >> 3) as u8, (full << 5) as u8 | 0x1F, 0xFC]);
            out.extend(&book[at..at + size]);
            at += size;
            sample += 1;
        }
    }
    out
}

#[test]
fn works_out_how_long_a_raw_aac_file_is() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("talk.aac");
    std::fs::write(&file, raw_aac(include_bytes!("data/book.m4b"))).unwrap();
    let src = probe(&file);
    assert_eq!(src.problem, None);
    assert!((src.duration - 600.0).abs() < 0.2, "{}", src.duration);
}

/// The same eight seconds in kinds of AAC that need more than a basic decoder. All are a tone
/// that goes quiet from 3 to 4 seconds.
#[test]
fn reads_every_kind_of_aac() {
    let dir = tempfile::tempdir().unwrap();
    let kinds: [(&str, &[u8]); 4] = [
        ("he.m4a", include_bytes!("data/he.m4a")),
        ("hev2.m4a", include_bytes!("data/hev2.m4a")),
        ("surround.m4a", include_bytes!("data/six.m4a")),
        // Plain stereo, but with its channels described the long way round.
        ("described.m4a", include_bytes!("data/pce.m4a")),
    ];
    for (name, bytes) in kinds {
        let file = dir.path().join(name);
        std::fs::write(&file, bytes).unwrap();
        let src = probe(&file);
        assert_eq!(src.problem, None, "{name}");
        assert!((src.duration - 8.0).abs() < 0.2, "{name}: {}", src.duration);
        let pauses = find_silences(&src, &|| false, &|_| {}).unwrap();
        let middle: Vec<_> = pauses.iter().filter(|p| p.start > 1.0 && p.end < 7.0).collect();
        assert_eq!(middle.len(), 1, "{name}: {pauses:?}");
        // These files start with a little padding from the encoder, more of it for HE-AAC.
        assert!((middle[0].start - 3.1).abs() < 0.15 && (middle[0].end - 4.1).abs() < 0.15, "{name}: {pauses:?}");
        let dest = tempfile::tempdir().unwrap();
        let out = go(&plan(&[(src, pauses)], &opts()), dest.path()).unwrap();
        let made = std::fs::read_dir(out).unwrap().next().unwrap().unwrap().path();
        assert!((probe(&made).duration - 8.0).abs() < 0.3, "{name}");
    }
}

#[test]
fn an_unreadable_kind_of_aac_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("odd.m4a");
    // HE-AAC's description starts with a 5. Change it to a type that isn't audio the app knows.
    let mut bytes = include_bytes!("data/he.m4a").to_vec();
    let config = bytes.windows(4).position(|w| w == [0x2B, 0x92, 0x08, 0x00]).unwrap();
    bytes[config] = 0x4B; // type 9
    std::fs::write(&file, bytes).unwrap();
    let problem = probe(&file).problem.unwrap();
    assert!(problem.contains("this kind of AAC (type 9"), "{problem}");
}
