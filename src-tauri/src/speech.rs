//! The words spoken at the start of each part, such as "Chapter 3, part 2" or "1 hour, 20 minutes".
//!
//! They're recordings built into the app (`voice.zip`, made by `tools/make_voice.py`), so they sound
//! the same on every system. The recordings can't say arbitrary names, so a chapter that has a
//! name but no number is announced by its position.

use crate::audio;
use crate::engine::Res;
use std::io::{Cursor, Read};

const VOICE: &[u8] = include_bytes!("../voice.zip");
/// How loud the recordings are, measured the way `Loudness` does it.
const RECORDED_AT: f32 = 0.1;
/// The highest number that can be said.
const MOST: usize = 999;

/// How a title can start, and the recording for it.
const NAMED: &[(&str, &str)] = &[
    ("opening credits", "opening-credits"),
    ("closing credits", "closing-credits"),
    ("end credits", "closing-credits"),
    ("credits", "credits"),
    ("prologue", "prologue"),
    ("epilogue", "epilogue"),
    ("introduction", "introduction"),
    ("intro", "introduction"),
    ("foreword", "foreword"),
    ("preface", "preface"),
    ("afterword", "afterword"),
    ("acknowledgements", "acknowledgements"),
    ("acknowledgments", "acknowledgements"),
    ("dedication", "dedication"),
    ("epigraph", "epigraph"),
    ("interlude", "interlude"),
    ("appendix", "appendix"),
    ("conclusion", "conclusion"),
    ("author s note", "authors-note"),
    ("authors note", "authors-note"),
    ("about the author", "about-the-author"),
];

/// The recordings that say a kind of thing ("chapter", "part" or "track") and its number.
fn numbered(kind: &str, n: usize) -> Vec<String> {
    match (n / 100 * 100, n % 100) {
        _ if n == 0 || n > MOST => Vec::new(),
        (0, _) | (_, 0) => vec![format!("{kind}-{n}")],
        (hundreds, rest) => vec![format!("{kind}-{hundreds}-and"), rest.to_string()],
    }
}

/// Works out what to say for a title, if it has a number or is something like "Prologue".
fn recognise(title: &str) -> Option<Vec<String>> {
    let lower = title.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let after = |names: &[&str]| {
        (0..words.len()).filter(|i| names.contains(&words[*i])).find_map(|i| number(&words[i + 1..]))
    };
    if let Some(n) = after(&["chapter", "chap", "ch"]).or_else(|| leading_number(&lower)) {
        return Some(numbered("chapter", n));
    }
    if words.first() == Some(&"part") {
        if let Some(n) = number(&words[1..]) {
            return Some(numbered("part", n));
        }
    }
    let spaced = format!("{} ", words.join(" "));
    NAMED.iter().find(|(name, _)| spaced.starts_with(&format!("{name} "))).map(|(_, clip)| vec![clip.to_string()])
}

/// The number in "3", "03. The Fall" or "3 - The Fall", but not in "3 Men in a Boat".
fn leading_number(title: &str) -> Option<usize> {
    let title = title.trim();
    let digits = title.bytes().take_while(u8::is_ascii_digit).count();
    let n = title[..digits].parse().ok().filter(|n| (1..=MOST).contains(n))?;
    let mut rest = title[digits..].trim_start().chars();
    let separated = rest.next().map_or(true, |c| ".:-–—)".contains(c)) && rest.next().map_or(true, char::is_whitespace);
    separated.then_some(n)
}

/// The number that some words start with, in digits, words or Roman numerals.
fn number(words: &[&str]) -> Option<usize> {
    const SMALL: [&str; 20] = [
        "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve",
        "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen",
    ];
    const TENS: [&str; 8] = ["twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];
    let first = *words.first()?;
    let mut n = 0;
    if let Ok(digits) = first.parse() {
        n = digits;
    } else if let Some(r) = roman(first) {
        n = r;
    } else {
        for w in words {
            let small = SMALL.iter().position(|s| s == w);
            let tens = TENS.iter().position(|t| t == w).map(|i| (i + 2) * 10);
            match (small, tens) {
                (Some(s), _) if n % 100 == 0 || (s < 10 && n % 10 == 0 && n % 100 >= 20) => n += s,
                (_, Some(t)) if n % 100 == 0 => n += t,
                _ if *w == "hundred" && (1..10).contains(&n) => n *= 100,
                _ if *w == "and" && n >= 100 && n % 100 == 0 => {}
                _ => break,
            }
        }
    }
    (1..=MOST).contains(&n).then_some(n)
}

fn roman(word: &str) -> Option<usize> {
    const TENS: [&str; 9] = ["", "x", "xx", "xxx", "xl", "l", "lx", "lxx", "lxxx"];
    const ONES: [&str; 10] = ["", "i", "ii", "iii", "iv", "v", "vi", "vii", "viii", "ix"];
    // A lone "l" is more likely to be a letter than 50.
    (1..90).filter(|n| *n != 50).find(|n| word.strip_prefix(TENS[n / 10]) == Some(ONES[n % 10]))
}

/// What to say for each section of a file, before any part number. `position` is the file's
/// place in the list, or None when it's the only one.
pub fn leads(titles: &[&str], position: Option<usize>) -> Vec<Vec<String>> {
    let known: Vec<_> = titles.iter().map(|t| recognise(t)).collect();
    if let [only] = &known[..] {
        return vec![only.clone().or(position.map(|p| numbered("track", p))).unwrap_or_default()];
    }
    // Chapters with only names are counted. If others have numbers of their own, calling these
    // chapters too would say the same number twice.
    let has_numbers = known.iter().flatten().any(|k| k.first().is_some_and(|c| c.starts_with("chapter-")));
    let mut unnumbered = 0;
    known
        .into_iter()
        .enumerate()
        .map(|(i, k)| {
            k.unwrap_or_else(|| {
                unnumbered += 1;
                if has_numbers { numbered("track", i + 1) } else { numbered("chapter", unnumbered) }
            })
        })
        .collect()
}

/// Adds the part number to what's said. A part with nothing else to say always gets one.
pub fn with_part(lead: &[String], part: usize, count: usize) -> Vec<String> {
    let mut clips = lead.to_vec();
    if count > 1 || clips.is_empty() {
        clips.extend(numbered("part", part));
    }
    clips
}

/// How far into a book something is, to the nearest minute.
pub fn time(seconds: f64) -> Vec<String> {
    if seconds < 1.0 {
        return vec!["beginning".into()];
    }
    let total = (seconds / 60.0).round().max(1.0) as usize;
    let (hours, minutes) = (total / 60, total % 60);
    let mut clips = match (hours / 100 * 100, hours % 100) {
        _ if hours == 0 || hours > MOST => Vec::new(),
        (0, _) | (_, 0) => vec![format!("hours-{hours}")],
        (hundreds, rest) => vec![format!("hours-{hundreds}-and"), format!("hours-{rest}")],
    };
    if minutes > 0 {
        clips.push(format!("minutes-{minutes}"));
    }
    clips
}

/// Measures how loud speech is, leaving out the pauses.
#[derive(Default)]
pub struct Loudness {
    /// Mean square of each short block, and the one being added up.
    blocks: Vec<f32>,
    sum: f32,
    count: usize,
}

impl Loudness {
    pub fn add(&mut self, chunk: &audio::Chunk) {
        for frame in chunk.samples.chunks_exact(chunk.channels) {
            let s = frame.iter().sum::<f32>() / chunk.channels as f32;
            self.sum += s * s;
            self.count += 1;
            if self.count >= chunk.rate as usize / 100 {
                self.blocks.push(self.sum / self.count as f32);
                (self.sum, self.count) = (0.0, 0);
            }
        }
    }

    /// Kept within reason, so that a quiet or silent start doesn't make the words inaudible.
    pub fn level(&self) -> f32 {
        let gate = self.blocks.iter().fold(0.0f32, |a, b| a.max(*b)) * 0.01;
        let (sum, n) = self.blocks.iter().filter(|b| **b > gate).fold((0.0, 0), |(s, n), b| (s + b, n + 1));
        if n == 0 { RECORDED_AT } else { (sum / n as f32).sqrt().clamp(0.05, 0.25) }
    }
}

/// Puts recordings together as mono audio, at the sample rate and loudness asked for.
pub fn say(clips: &[String], rate: u32, level: f32) -> Res<Vec<f32>> {
    let quiet = |seconds: f64| std::iter::repeat_n(0.0, (seconds * f64::from(rate)) as usize);
    let mut zip = zip::ZipArchive::new(Cursor::new(VOICE)).map_err(|e| e.to_string())?;
    // Some players miss the first moment of a file.
    let mut out: Vec<f32> = quiet(0.3).collect();
    for (i, name) in clips.iter().enumerate() {
        let mut mp3 = Vec::new();
        zip.by_name(&format!("{name}.mp3"))
            .map_err(|e| format!("There's no recording of \"{name}\": {e}"))?
            .read_to_end(&mut mp3)
            .map_err(|e| e.to_string())?;
        let (sound, recorded_rate) = audio::decode_mp3(mp3)?;
        if i > 0 {
            // "One hundred and" runs straight on into the rest of the number.
            out.extend(quiet(if clips[i - 1].ends_with("-and") { 0.0 } else { 0.15 }));
        }
        out.extend(resample(&sound, recorded_rate, rate));
    }
    out.extend(quiet(0.6));
    let peak = out.iter().fold(0.0f32, |a, s| a.max(s.abs()));
    let gain = (level / RECORDED_AT).min(0.95 / peak.max(0.01));
    out.iter_mut().for_each(|s| *s *= gain);
    Ok(out)
}

/// Changes the sample rate with a windowed sinc filter.
fn resample(sound: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to {
        return sound.to_vec();
    }
    const REACH: f64 = 16.0;
    let step = f64::from(from) / f64::from(to);
    // Going down, everything the new rate can't hold has to be filtered out.
    let cutoff = (1.0 / step).min(1.0);
    let reach = REACH / cutoff;
    (0..(sound.len() as f64 / step) as usize)
        .map(|i| {
            let at = i as f64 * step;
            let first = (at - reach).ceil().max(0.0) as usize;
            let last = ((at + reach) as usize).min(sound.len() - 1);
            (first..=last)
                .map(|j| {
                    let x = (j as f64 - at) * cutoff;
                    let wave = std::f64::consts::PI * x;
                    let sinc = if x.abs() < 1e-9 { 1.0 } else { wave.sin() / wave };
                    f64::from(sound[j]) * sinc * (0.5 + 0.5 * (wave / REACH).cos()) * cutoff
                })
                .sum::<f64>() as f32
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(title: &str) -> String {
        recognise(title).map_or("?".into(), |c| c.join(" "))
    }

    #[test]
    fn understands_titles() {
        for (title, expected) in [
            ("Chapter 3", "chapter-3"),
            ("Chapter 12: The Fall", "chapter-12"),
            ("CHAPTER TWENTY-THREE", "chapter-23"),
            ("Chapter One Hundred and Twelve", "chapter-100-and 12"),
            ("Chapter Four Two Men", "chapter-4"),
            ("Chapter XIV", "chapter-14"),
            ("Saltwater - Chapter 07", "chapter-7"),
            ("Part 1: Chapter 5", "chapter-5"),
            ("Part Two", "part-2"),
            ("003", "chapter-3"),
            ("04 - The Fall", "chapter-4"),
            ("5. The Fall", "chapter-5"),
            ("Chapter 300", "chapter-300"),
            ("Opening Credits", "opening-credits"),
            ("Author’s Note", "authors-note"),
            ("Prologue: 1999", "prologue"),
            ("1984", "?"),
            ("3 Men in a Boat", "?"),
            ("9-11", "?"),
            ("Chapter and Verse", "?"),
            ("Creditsville", "?"),
            ("The Fall", "?"),
            ("", "?"),
        ] {
            assert_eq!(said(title), expected, "{title}");
        }
    }

    #[test]
    fn numbers_what_has_no_number() {
        let lead = |titles: &[&str], position| leads(titles, position).iter().map(|c| c.join(" ")).collect::<Vec<_>>();
        assert_eq!(lead(&["Opening Credits", "The Fall", "The Climb"], None), ["opening-credits", "chapter-1", "chapter-2"]);
        assert_eq!(lead(&["Chapter 1", "A Map", "Chapter 2"], None), ["chapter-1", "track-2", "chapter-2"]);
        assert_eq!(lead(&["Saltwater"], None), [""]);
        assert_eq!(lead(&["Saltwater"], Some(4)), ["track-4"]);
        assert_eq!(with_part(&[], 1, 1), ["part-1"]);
        assert_eq!(with_part(&["chapter-3".into()], 1, 1), ["chapter-3"]);
        assert_eq!(with_part(&["chapter-3".into()], 2, 4), ["chapter-3", "part-2"]);
    }

    #[test]
    fn says_times_to_the_nearest_minute() {
        for (seconds, expected) in [
            (0.0, "beginning"),
            (20.0, "minutes-1"),
            (89.0, "minutes-1"),
            (480.0, "minutes-8"),
            (3580.0, "hours-1"),
            (4800.0, "hours-1 minutes-20"),
            (7200.0, "hours-2"),
            (443_100.0, "hours-100-and hours-23 minutes-5"),
        ] {
            assert_eq!(time(seconds).join(" "), expected, "{seconds}");
        }
    }

    #[test]
    fn every_recording_is_there() {
        let mut names: Vec<String> = NAMED.iter().map(|(_, clip)| clip.to_string()).collect();
        for kind in ["chapter", "part", "track"] {
            names.extend((1..=MOST).flat_map(|n| numbered(kind, n)));
        }
        names.extend(time(0.0));
        names.extend((1..=MOST * 60).step_by(59).flat_map(|m| time(m as f64 * 60.0)));
        names.sort();
        names.dedup();
        let zip = zip::ZipArchive::new(Cursor::new(VOICE)).unwrap();
        for name in names {
            assert!(zip.index_for_name(&format!("{name}.mp3")).is_some(), "{name}");
        }
    }

    #[test]
    fn comes_out_as_loud_as_asked_at_any_rate() {
        for rate in [8000, 22050, 44100, 48000] {
            for level in [0.06, 0.12] {
                let sound = say(&["chapter-100-and".into(), "23".into(), "part-2".into()], rate, level).unwrap();
                let seconds = sound.len() as f32 / rate as f32;
                assert!((2.5..6.0).contains(&seconds), "{seconds}");
                let mut heard = Loudness::default();
                heard.add(&audio::Chunk { samples: &sound, channels: 1, rate, time: 0.0 });
                assert!((heard.level() / level - 1.0).abs() < 0.2, "{rate}: {} for {level}", heard.level());
            }
        }
    }
}
