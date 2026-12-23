//! The parts of MP4 files (M4A, M4B and Audible's AAXC) that Symphonia doesn't cover:
//! chapters, spotting locked audio, and unlocking Audible downloads.

use crate::engine::{Res, CANCELLED};
use aes::cipher::{block_padding::NoPadding, BlockModeDecrypt, KeyIvInit};
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::Path;

const DAMAGED: &str = "This file is damaged";
/// Far more than any real index needs; stops a damaged size from using up all the memory.
const MAX_INDEX: u64 = 256 << 20;

/// An MP4 file's index: everything except the audio.
pub struct Movie {
    /// Contents of the "moov" box.
    moov: Vec<u8>,
    /// Where `moov` starts in the file.
    moov_at: u64,
    pub brand: [u8; 4],
}

struct Track {
    id: u32,
    kind: [u8; 4],
    timescale: u32,
    /// Tracks holding this one's chapter titles.
    chapters: Vec<u32>,
    /// The sample table box.
    stbl: Range<usize>,
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(at..at.checked_add(8)?)?.try_into().ok()?))
}

fn four(b: &[u8], at: usize) -> Option<[u8; 4]> {
    b.get(at..at.checked_add(4)?)?.try_into().ok()
}

/// The boxes directly inside `within`, as their names and contents.
fn boxes(b: &[u8], within: Range<usize>) -> Vec<([u8; 4], Range<usize>)> {
    let mut found = Vec::new();
    let mut at = within.start;
    while at + 8 <= within.end {
        let (Some(size), Some(name)) = (u32_at(b, at), four(b, at + 4)) else { break };
        let (head, size) = match size {
            0 => (8, (within.end - at) as u64),
            1 => (16, u64_at(b, at + 8).unwrap_or(0)),
            n => (8, u64::from(n)),
        };
        let end = usize::try_from(size).ok().and_then(|n| at.checked_add(n));
        let Some(end) = end.filter(|e| *e >= at + head && *e <= within.end) else { break };
        found.push((name, at + head..end));
        at = end;
    }
    found
}

fn inside(b: &[u8], within: &Range<usize>, name: &[u8; 4]) -> Option<Range<usize>> {
    boxes(b, within.clone()).into_iter().find(|(n, _)| n == name).map(|(_, r)| r)
}

impl Movie {
    /// Reads the index, or returns None if this isn't an MP4 file.
    pub fn read(path: &Path) -> Res<Option<Movie>> {
        let mut file = File::open(path).map_err(|e| e.to_string())?;
        let len = file.metadata().map_err(|e| e.to_string())?.len();
        let mut brand = None;
        let mut at = 0u64;
        while at + 8 <= len {
            let mut head = [0u8; 16];
            file.seek(SeekFrom::Start(at)).map_err(|e| e.to_string())?;
            let got = head.len().min((len - at) as usize);
            file.read_exact(&mut head[..got]).map_err(|e| e.to_string())?;
            let name = &head[4..8];
            let (skip, size) = match u32_at(&head, 0).unwrap_or(0) {
                0 => (8, len - at),
                1 => (16, u64_at(&head, 8).unwrap_or(0)),
                n => (8, u64::from(n)),
            };
            if brand.is_none() {
                if name != b"ftyp" {
                    return Ok(None);
                }
                brand = four(&head, 8);
            }
            if size < skip || size > len - at {
                return Err(DAMAGED.into());
            }
            if name == b"moov" {
                if size > MAX_INDEX {
                    return Err(DAMAGED.into());
                }
                let mut moov = vec![0; (size - skip) as usize];
                file.seek(SeekFrom::Start(at + skip)).map_err(|e| e.to_string())?;
                file.read_exact(&mut moov).map_err(|e| e.to_string())?;
                return Ok(Some(Movie { moov, moov_at: at + skip, brand: brand.unwrap_or_default() }));
            }
            at += size;
        }
        if brand.is_some() { Err(DAMAGED.into()) } else { Ok(None) }
    }

    fn all(&self) -> Range<usize> {
        0..self.moov.len()
    }

    fn tracks(&self) -> Vec<Track> {
        let b = &self.moov;
        let one = |trak: &Range<usize>| -> Option<Track> {
            let tkhd = inside(b, trak, b"tkhd")?;
            let mdia = inside(b, trak, b"mdia")?;
            let mdhd = inside(b, &mdia, b"mdhd")?;
            let hdlr = inside(b, &mdia, b"hdlr")?;
            let minf = inside(b, &mdia, b"minf")?;
            // Version 1 of these boxes has 64-bit dates ahead of the field that's wanted.
            let past_dates = |r: &Range<usize>| r.start + if b.get(r.start) == Some(&1) { 20 } else { 12 };
            let chapters = inside(b, trak, b"tref").and_then(|t| inside(b, &t, b"chap"));
            Some(Track {
                id: u32_at(b, past_dates(&tkhd))?,
                kind: four(b, hdlr.start + 8)?,
                timescale: u32_at(b, past_dates(&mdhd))?.max(1),
                chapters: chapters.into_iter().flat_map(|c| c.step_by(4)).filter_map(|at| u32_at(b, at)).collect(),
                stbl: inside(b, &minf, b"stbl")?,
            })
        };
        boxes(b, self.all()).iter().filter(|(n, _)| n == b"trak").filter_map(|(_, r)| one(r)).collect()
    }

    fn audio(&self) -> Option<Track> {
        self.tracks().into_iter().find(|t| &t.kind == b"soun")
    }

    /// Where the audio's format name is within `moov`.
    fn format_at(&self, track: &Track) -> Option<usize> {
        Some(inside(&self.moov, &track.stbl, b"stsd")?.start + 12)
    }

    /// The name of the audio's format, such as "mp4a", or "aavd" for a locked Audible book.
    pub fn audio_format(&self) -> Option<[u8; 4]> {
        four(&self.moov, self.format_at(&self.audio()?)?)
    }

    /// Position and size of each sample in a track, in playing order.
    fn samples(&self, track: &Track) -> Option<Vec<(u64, u32)>> {
        let b = &self.moov;
        let part = |name| inside(b, &track.stbl, name).map(|r| r.start);
        let sizes = part(b"stsz")?;
        let (same, count) = (u32_at(b, sizes + 4)?, u32_at(b, sizes + 8)? as usize);
        let size = |i: usize| if same > 0 { Some(same) } else { u32_at(b, sizes + 12 + 4 * i) };
        let (table, wide) = part(b"stco").map(|t| (t, false)).or(part(b"co64").map(|t| (t, true)))?;
        let runs = part(b"stsc")?;
        let run_count = u32_at(b, runs + 4)? as usize;
        // Each run is a first chunk number, counted from 1, and how many samples its chunks hold.
        let run = |i: usize| Some((u32_at(b, runs + 8 + 12 * i)? as usize, u32_at(b, runs + 12 + 12 * i)?));

        let mut found = Vec::new();
        let mut at_run = 0;
        for chunk in 0..u32_at(b, table + 4)? as usize {
            while at_run + 1 < run_count && run(at_run + 1)?.0 <= chunk + 1 {
                at_run += 1;
            }
            let mut at =
                if wide { u64_at(b, table + 8 + 8 * chunk)? } else { u64::from(u32_at(b, table + 8 + 4 * chunk)?) };
            for _ in 0..run(at_run)?.1 {
                if found.len() == count {
                    return Some(found);
                }
                let n = size(found.len())?;
                found.push((at, n));
                at = at.checked_add(u64::from(n))?;
            }
        }
        (found.len() == count).then_some(found)
    }

    /// Chapter titles and start times in seconds.
    pub fn chapters(&self, path: &Path) -> Vec<(String, f64)> {
        let from_track = self.chapters_from_track(path).unwrap_or_default();
        if from_track.is_empty() { self.chapters_from_list().unwrap_or_default() } else { from_track }
    }

    /// QuickTime chapters: a text track where each sample is a title.
    fn chapters_from_track(&self, path: &Path) -> Option<Vec<(String, f64)>> {
        let ids = self.audio()?.chapters;
        let track = self
            .tracks()
            .into_iter()
            .find(|t| ids.contains(&t.id) && [b"text", b"sbtl"].contains(&&t.kind))?;
        let b = &self.moov;
        let stts = inside(b, &track.stbl, b"stts")?.start;
        let mut file = File::open(path).ok()?;
        let samples = self.samples(&track)?;
        let mut samples = samples.iter();
        let mut found = Vec::new();
        let mut time = 0u64;
        for i in 0..u32_at(b, stts + 4)? as usize {
            let (count, each) = (u32_at(b, stts + 8 + 8 * i)?, u32_at(b, stts + 12 + 8 * i)?);
            for _ in 0..count {
                let Some(&(at, size)) = samples.next() else { return Some(found) };
                let mut text = vec![0; size.min(4096) as usize];
                file.seek(SeekFrom::Start(at)).ok()?;
                file.read_exact(&mut text).ok()?;
                // A 16-bit length, then the title. Anything after that is styling.
                let len = text.get(..2).map_or(0, |n| usize::from(u16::from_be_bytes([n[0], n[1]])));
                let title = text.get(2..).map_or(&[][..], |t| &t[..len.min(t.len())]);
                found.push((title_text(title), time as f64 / f64::from(track.timescale)));
                time += u64::from(each);
            }
        }
        Some(found)
    }

    /// Nero chapters: one list, which can't hold more than 255 of them.
    fn chapters_from_list(&self) -> Option<Vec<(String, f64)>> {
        let b = &self.moov;
        let chpl = inside(b, &inside(b, &self.all(), b"udta")?, b"chpl")?;
        let mut at = chpl.start + if b.get(chpl.start) == Some(&0) { 4 } else { 8 };
        let count = *b.get(at)?;
        at += 1;
        let mut found = Vec::new();
        for _ in 0..count {
            let start = u64_at(b, at)?;
            let len = usize::from(*b.get(at + 8)?);
            found.push((title_text(b.get(at + 9..at + 9 + len)?), start as f64 / 1e7));
            at += 9 + len;
        }
        Some(found)
    }
}

fn title_text(b: &[u8]) -> String {
    let wide = |b: &[u8], read: fn([u8; 2]) -> u16| {
        String::from_utf16_lossy(&b.chunks_exact(2).map(|c| read([c[0], c[1]])).collect::<Vec<_>>())
    };
    let text = match b {
        [0xFE, 0xFF, rest @ ..] => wide(rest, u16::from_be_bytes),
        [0xFF, 0xFE, rest @ ..] => wide(rest, u16::from_le_bytes),
        _ => String::from_utf8_lossy(b).into_owned(),
    };
    text.trim_matches(|c: char| c.is_whitespace() || c == '\0').to_string()
}

/// Saves an Audible download as an ordinary M4B. Only the audio samples and the names of the
/// formats change, so the chapters, cover and tags carry over as they are.
/// `on_part` receives how much is done, from 0 to 1.
pub fn unlock(
    source: &Path,
    to: &Path,
    key: &[u8; 16],
    iv: &[u8; 16],
    stop: &(dyn Fn() -> bool + Sync),
    on_part: &dyn Fn(f64),
) -> Res<()> {
    let movie = Movie::read(source)?.ok_or("The download isn't in Audible's usual format")?;
    let audio = movie.audio().ok_or("There's no audio in the download")?;
    let format_at = movie.format_at(&audio).ok_or(DAMAGED)?;
    let locked = movie.audio_format() == Some(*b"aavd") || &movie.brand == b"aaxc";
    let mut samples = if locked { movie.samples(&audio).ok_or(DAMAGED)? } else { Vec::new() };
    if locked && samples.is_empty() {
        return Err("The download isn't in Audible's usual format".into());
    }
    samples.sort_unstable();

    let read = |e: std::io::Error| format!("Couldn't read the download: {e}");
    let write = |e: std::io::Error| format!("Couldn't write {}: {e}", to.display());
    let file = File::open(source).map_err(read)?;
    let len = file.metadata().map_err(read)?.len().max(1);
    let mut from = BufReader::with_capacity(1 << 20, file);
    let mut out = BufWriter::with_capacity(1 << 20, File::create(to).map_err(write)?);
    let mut at = 0u64;
    let mut buf = Vec::new();
    for (i, (start, size)) in samples.into_iter().enumerate() {
        if i % 1000 == 0 {
            if stop() {
                return Err(CANCELLED.into());
            }
            on_part(at as f64 / len as f64);
        }
        let end = start.checked_add(u64::from(size)).filter(|e| start >= at && *e <= len).ok_or(DAMAGED)?;
        copy(&mut from, &mut out, start - at, stop)?;
        buf.resize(size as usize, 0);
        from.read_exact(&mut buf).map_err(read)?;
        // Every sample starts afresh, and the odd bytes at the end aren't encrypted.
        let whole = buf.len() & !15;
        cbc::Decryptor::<aes::Aes128>::new(key.into(), iv.into())
            .decrypt_padded::<NoPadding>(&mut buf[..whole])
            .map_err(|e| e.to_string())?;
        out.write_all(&buf).map_err(write)?;
        at = end;
    }
    copy(&mut from, &mut out, len - at, stop)?;

    if locked {
        out.seek(SeekFrom::Start(movie.moov_at + format_at as u64)).map_err(write)?;
        out.write_all(b"mp4a").map_err(write)?;
        out.seek(SeekFrom::Start(8)).map_err(write)?;
        out.write_all(b"M4B ").map_err(write)?;
    }
    out.flush().map_err(write)?;
    on_part(1.0);
    Ok(())
}

fn copy(from: &mut impl Read, to: &mut impl Write, mut n: u64, stop: &(dyn Fn() -> bool + Sync)) -> Res<()> {
    while n > 0 {
        if stop() {
            return Err(CANCELLED.into());
        }
        let step = n.min(8 << 20);
        let done = std::io::copy(&mut from.by_ref().take(step), to).map_err(|e| e.to_string())?;
        if done < step {
            return Err(DAMAGED.into());
        }
        n -= step;
    }
    Ok(())
}
