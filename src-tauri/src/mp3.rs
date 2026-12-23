//! MP3 files at the frame level: finding every frame, cutting without re-encoding, and tags.

use crate::engine::{Res, CANCELLED};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

const V1_KBPS: [u32; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
const V2_KBPS: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];

/// The four bytes that start a frame. Only Layer III counts.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Header {
    raw: [u8; 4],
    v1: bool,
    rate: u32,
    size: usize,
}

impl Header {
    fn parse(b: &[u8]) -> Option<Header> {
        let raw: [u8; 4] = b.get(..4)?.try_into().ok()?;
        if raw[0] != 0xFF || raw[1] & 0xE6 != 0xE2 {
            return None;
        }
        // 3 is MPEG 1, 2 is MPEG 2, 0 is MPEG 2.5 and 1 isn't used.
        let version = raw[1] >> 3 & 3;
        let halvings = match version { 3 => 0, 2 => 1, 0 => 2, _ => return None };
        let rate = *[44100, 48000, 32000].get(usize::from(raw[2] >> 2 & 3))? >> halvings;
        let v1 = version == 3;
        let kbps = *if v1 { &V1_KBPS } else { &V2_KBPS }.get(usize::from(raw[2] >> 4)).filter(|k| **k > 0)?;
        let padding = u32::from(raw[2] >> 1 & 1);
        let size = ((if v1 { 144_000 } else { 72_000 }) * kbps / rate + padding) as usize;
        Some(Header { raw, v1, rate, size })
    }

    fn samples(&self) -> u32 {
        if self.v1 { 1152 } else { 576 }
    }

    /// Where a Xing header goes: after the frame header and the side information.
    fn xing_at(&self) -> usize {
        let mono = self.raw[3] >> 6 == 3;
        4 + match (self.v1, mono) { (true, false) => 32, (false, true) => 9, _ => 17 }
    }

    /// Turns a frame into silence but leaves its data in place, for later frames that lean on it.
    fn mute(&self, frame: &mut [u8]) {
        let side = self.xing_at() - 4;
        let checked = self.raw[1] & 1 == 0;
        let at = if checked { 6 } else { 4 };
        if frame.len() < at + side {
            return;
        }
        frame[at..at + side].fill(0);
        if checked {
            let sum = [&frame[2..4], &frame[6..6 + side]].concat().iter().fold(0xFFFFu16, |sum, byte| {
                (0..8).fold(sum ^ u16::from(*byte) << 8, |s, _| s << 1 ^ if s & 0x8000 != 0 { 0x8005 } else { 0 })
            });
            frame[4..6].copy_from_slice(&sum.to_be_bytes());
        }
    }

    fn same_stream(&self, other: &Header) -> bool {
        self.v1 == other.v1 && self.rate == other.rate
    }
}

/// Reads a file forwards while letting the caller look a little way ahead.
struct Ahead {
    file: File,
    buf: Vec<u8>,
    /// Where `buf` starts in the file.
    base: u64,
    ended: bool,
}

impl Ahead {
    /// Up to `n` bytes from `at`; fewer only at the end of the file. `at` must not go backwards.
    fn see(&mut self, at: u64, n: usize) -> std::io::Result<&[u8]> {
        while !self.ended && self.base + (self.buf.len() as u64) < at + n as u64 {
            let used = ((at - self.base) as usize).min(self.buf.len());
            self.buf.drain(..used);
            self.base += used as u64;
            if self.buf.is_empty() && self.base < at {
                self.file.seek(SeekFrom::Start(at))?;
                self.base = at;
            }
            self.ended = (&mut self.file).take(1 << 20).read_to_end(&mut self.buf)? == 0;
        }
        let from = (at.saturating_sub(self.base) as usize).min(self.buf.len());
        Ok(&self.buf[from..(from + n).min(self.buf.len())])
    }

    /// Whether `n` more frames follow on from each other at `at`, or the file ends neatly first.
    fn chain(&mut self, mut at: u64, like: &Header, n: usize, len: u64) -> std::io::Result<bool> {
        for _ in 0..n {
            if at == len {
                return Ok(true);
            }
            match Header::parse(self.see(at, 4)?).filter(|h| h.same_stream(like)) {
                Some(h) => at += h.size as u64,
                None => return Ok(false),
            }
        }
        Ok(true)
    }
}

/// Where every frame of an MP3 is. This is what makes exact lengths and cuts possible, because
/// the length and positions MP3s give for themselves are often missing or wrong.
pub struct Index {
    frames: Vec<u64>,
    end: u64,
    first: Header,
    vbr: bool,
}

impl Index {
    /// Returns None if there's no MP3 audio in the file.
    pub fn read(path: &Path, stop: &(dyn Fn() -> bool + Sync)) -> Res<Option<Index>> {
        let file = File::open(path).map_err(|e| e.to_string())?;
        let len = file.metadata().map_err(|e| e.to_string())?.len();
        let mut a = Ahead { file, buf: Vec::new(), base: 0, ended: false };
        let mut index: Option<Index> = None;
        let mut at = 0u64;
        let mut in_step = false;
        let mut looked = 0u32;
        while at + 4 <= len {
            looked = looked.wrapping_add(1);
            if looked % 4096 == 0 && stop() {
                return Err(CANCELLED.into());
            }
            let head = a.see(at, 10).map_err(|e| e.to_string())?;
            if head.len() == 10 && head.starts_with(b"ID3") && head[6..].iter().all(|b| *b < 128) {
                at += 10 + head[6..].iter().fold(0u64, |n, b| n << 7 | u64::from(*b));
                in_step = false;
                continue;
            }
            let like = index.as_ref().map(|i| i.first);
            let header = Header::parse(head)
                .filter(|h| like.map_or(true, |l| l.same_stream(h)) && at + h.size as u64 <= len);
            let Some(h) = header else {
                in_step = false;
                at += 1;
                continue;
            };
            // Bytes that look like a header turn up in other data too, so check what comes next.
            let next = at + h.size as u64;
            if !in_step && !a.chain(next, &h, 2, len).map_err(|e| e.to_string())? {
                at += 1;
                continue;
            }
            in_step = true;
            let i = index.get_or_insert(Index { frames: Vec::new(), end: 0, first: h, vbr: false });
            if i.frames.is_empty() && i.end == 0 {
                i.end = next;
                let start = a.see(at, 48).map_err(|e| e.to_string())?;
                let at_xing = start.get(h.xing_at()..).unwrap_or_default();
                if at_xing.starts_with(b"Xing") || at_xing.starts_with(b"Info") || start[start.len().min(36)..].starts_with(b"VBRI") {
                    at = next; // describes the file rather than holding audio
                    continue;
                }
            }
            i.vbr |= h.raw[2] >> 4 != i.first.raw[2] >> 4 && !i.frames.is_empty();
            if i.frames.is_empty() {
                i.first = h;
            }
            i.frames.push(at);
            i.end = next;
            at = next;
        }
        Ok(index.filter(|i| !i.frames.is_empty()))
    }

    fn frame_length(&self) -> f64 {
        f64::from(self.first.samples()) / f64::from(self.first.rate)
    }

    pub fn duration(&self) -> f64 {
        self.frames.len() as f64 * self.frame_length()
    }

    pub fn bitrate(&self) -> u64 {
        ((self.end - self.frames[0]) as f64 * 8.0 / self.duration()) as u64
    }

    fn nearest(&self, time: f64) -> usize {
        ((time / self.frame_length()).round().max(0.0) as usize).min(self.frames.len())
    }

    fn position(&self, frame: usize) -> u64 {
        self.frames.get(frame).copied().unwrap_or(self.end)
    }

    /// Where to start reading to decode from `time`, and the time that position is at.
    /// It's a little early, because frames can lean on data from the ones before them.
    pub fn lead_in(&self, time: f64) -> (u64, f64) {
        let frame = self.nearest(time).saturating_sub(12).min(self.frames.len() - 1);
        (self.frames[frame], frame as f64 * self.frame_length())
    }

    pub fn end(&self) -> u64 {
        self.end
    }

    /// The sample rate, whether it's mono, and a bitrate in kbps that suits audio put in front.
    pub fn sound(&self) -> (u32, bool, u32) {
        let kbps = if self.vbr { 128 } else { (self.bitrate() + 500) / 1000 };
        // The older versions of MP3, for low sample rates, stop at 160.
        (self.first.rate, self.first.raw[3] >> 6 == 3, (kbps as u32).min(if self.first.v1 { 320 } else { 160 }))
    }

    /// Writes the frames between two times, without re-encoding, and returns the length of them.
    /// `intro` is MP3 frames to put in front, with the same sample rate and number of channels.
    pub fn cut(&self, source: &Path, start: f64, end: f64, intro: &[u8], out: &mut impl Write) -> Res<f64> {
        let (a, b) = (self.nearest(start), self.nearest(end));
        if a >= b {
            return Ok(0.0);
        }
        let mut file = File::open(source).map_err(|e| e.to_string())?;
        let mut front = intro.to_vec();
        let mut starts = Vec::new();
        let mut at = 0;
        while let Some(h) = intro.get(at..).and_then(Header::parse) {
            starts.push(at as u64);
            at += h.size;
        }
        if at != intro.len() {
            return Err("The announcement didn't come out as an MP3".into());
        }
        if !intro.is_empty() {
            // Frames can lean on up to 511 bytes from the ones before them. Without those, the
            // decoder would use bytes from the announcement, which could make a noise.
            let mut first = a;
            let mut spare = 0;
            while first > 0 && spare < 511 {
                first -= 1;
                spare += (self.position(first + 1) - self.position(first)).saturating_sub(38);
            }
            for i in first..a {
                let mut frame = vec![0; (self.position(i + 1) - self.position(i)) as usize];
                file.seek(SeekFrom::Start(self.position(i))).map_err(|e| e.to_string())?;
                file.read_exact(&mut frame).map_err(|e| e.to_string())?;
                if let Some(h) = Header::parse(&frame) {
                    frame.truncate(h.size);
                    h.mute(&mut frame);
                    starts.push(front.len() as u64);
                    front.extend(frame);
                }
            }
        }
        let (from, len) = (self.position(a), front.len() as u64);
        starts.extend((a..b).map(|i| self.position(i) - from + len));
        let mixed = self.vbr || Header::parse(intro).is_some_and(|h| h.raw[2] >> 4 != self.first.raw[2] >> 4);
        out.write_all(&self.summary(&starts, len + self.position(b) - from, mixed)).map_err(|e| e.to_string())?;
        out.write_all(&front).map_err(|e| e.to_string())?;
        file.seek(SeekFrom::Start(self.position(a))).map_err(|e| e.to_string())?;
        std::io::copy(&mut file.take(self.position(b) - self.position(a)), out).map_err(|e| e.to_string())?;
        Ok((b - a) as f64 * self.frame_length())
    }

    /// A silent first frame saying how long the audio is, so players show the right time
    /// and can skip around in it. `starts` is where each frame that follows it starts.
    fn summary(&self, starts: &[u64], bytes: u64, vbr: bool) -> Vec<u8> {
        let mut raw = self.first.raw;
        raw[1] |= 1; // no checksum
        let need = self.first.xing_at() + 120;
        let header = (1..15u8)
            .filter_map(|rate| {
                raw[2] = rate << 4 | self.first.raw[2] & 0x0C;
                Header::parse(&raw)
            })
            .find(|h| h.size >= need)
            .unwrap_or(self.first);
        let mut frame = vec![0; header.size.max(need)];
        let total = bytes + frame.len() as u64;
        frame[..4].copy_from_slice(&header.raw);
        let mut x = Vec::with_capacity(116);
        x.extend(if vbr { b"Xing" } else { b"Info" });
        x.extend(7u32.to_be_bytes()); // has a frame count, a byte count and positions
        x.extend((starts.len() as u32).to_be_bytes());
        x.extend((total.min(u64::from(u32::MAX)) as u32).to_be_bytes());
        x.extend((0..100).map(|percent| {
            let here = starts[starts.len() * percent / 100] + frame.len() as u64;
            (here * 256 / total).min(255) as u8
        }));
        let at = header.xing_at();
        frame[at..at + x.len()].copy_from_slice(&x);
        frame
    }
}

/// An ID3v2.3 tag, which is the version the most players understand.
pub fn tag(title: &str, album: &str, track: usize) -> Vec<u8> {
    let mut body = Vec::new();
    for (id, value) in [(b"TIT2", title), (b"TALB", album), (b"TRCK", &track.to_string())] {
        if value.is_empty() {
            continue;
        }
        // 1 means UTF-16 with a byte order mark.
        let text: Vec<u8> =
            [1, 0xFF, 0xFE].into_iter().chain(value.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        body.extend(id);
        body.extend((text.len() as u32).to_be_bytes());
        body.extend([0, 0]);
        body.extend(text);
    }
    let size = body.len() as u32;
    let mut out = b"ID3\x03\0\0".to_vec();
    out.extend([21, 14, 7, 0].map(|shift| (size >> shift & 127) as u8));
    out.extend(body);
    out
}
