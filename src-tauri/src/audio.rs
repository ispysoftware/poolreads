//! Reading audio with Symphonia, helped by FDK for AAC, and making MP3s with LAME.

use crate::aac::{self, Aac};
use crate::engine::{Options, Res, CANCELLED};
use crate::mp3::Index;
use mp3lame_encoder::{max_required_buffer_size, Bitrate, Builder, Encoder, FlushNoGap, InterleavedPcm, MonoPcm, Quality};
use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::num::NonZeroU32;
use std::path::Path;
use symphonia::core::codecs::audio::well_known::{
    CODEC_ID_AAC, CODEC_ID_AC3, CODEC_ID_AC4, CODEC_ID_ALAC, CODEC_ID_EAC3, CODEC_ID_FLAC, CODEC_ID_MP3, CODEC_ID_OPUS,
    CODEC_ID_VORBIS, CODEC_ID_WMA,
};
use symphonia::core::codecs::audio::{AudioCodecId, AudioDecoder, AudioDecoderOptions};
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::packet::Packet;
use symphonia::core::meta::{ChapterGroup, ChapterGroupItem, MetadataOptions, StandardTag, Tag};
use symphonia::core::units::{Duration, Time, TimeBase, Timestamp};

fn codec_name(id: AudioCodecId) -> &'static str {
    match id {
        CODEC_ID_AAC => "aac",
        CODEC_ID_AC3 | CODEC_ID_EAC3 | CODEC_ID_AC4 => "Dolby",
        CODEC_ID_ALAC => "alac",
        CODEC_ID_FLAC => "flac",
        CODEC_ID_MP3 => "mp3",
        CODEC_ID_OPUS => "Opus",
        CODEC_ID_VORBIS => "vorbis",
        CODEC_ID_WMA => "WMA",
        _ => "",
    }
}

/// Part of a file, which looks like a whole one to whatever reads it.
struct Window {
    file: File,
    start: u64,
    len: u64,
    at: u64,
}

impl Read for Window {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = (&mut self.file).take(self.len.saturating_sub(self.at)).read(buf)?;
        self.at += n as u64;
        Ok(n)
    }
}

impl Seek for Window {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let at = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.len.checked_add_signed(n),
            SeekFrom::Current(n) => self.at.checked_add_signed(n),
        }
        .ok_or(std::io::ErrorKind::InvalidInput)?;
        self.file.seek(SeekFrom::Start(self.start + at))?;
        self.at = at;
        Ok(at)
    }
}

impl MediaSource for Window {
    fn is_seekable(&self) -> bool {
        true
    }
    fn byte_len(&self) -> Option<u64> {
        Some(self.len)
    }
}

enum Decoder {
    Aac(Aac),
    Other(Box<dyn AudioDecoder>),
}

impl Decoder {
    /// Decodes one packet into `out`, and returns its sample rate and number of channels.
    fn decode(&mut self, packet: &Packet, out: &mut Vec<f32>) -> Result<(u32, usize), String> {
        match self {
            Decoder::Aac(d) => d.decode(&packet.data, out),
            Decoder::Other(d) => {
                let audio = d.decode(packet).map_err(|e| e.to_string())?;
                audio.copy_to_vec_interleaved(out);
                Ok((audio.spec().rate(), audio.spec().channels().count()))
            }
        }
    }
}

struct Opened {
    format: Box<dyn FormatReader>,
    decoder: Decoder,
    track: u32,
    time_base: TimeBase,
    codec: &'static str,
    length: Option<Duration>,
}

fn open(source: Box<dyn MediaSource>, ext: &str) -> Res<Opened> {
    let stream = MediaSourceStream::new(source, Default::default());
    let mut hint = Hint::new();
    hint.with_extension(ext);
    let format = symphonia::default::get_probe()
        .probe(&hint, stream, FormatOptions::default(), MetadataOptions::default())
        .map_err(|_| "This isn't a kind of audio file the app can read")?;
    let track = format.default_track(TrackType::Audio).ok_or("No audio found in this file")?;
    let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or("No audio found in this file")?;
    let codec = codec_name(params.codec);
    let made = symphonia::default::get_codecs().make_audio_decoder(params, &AudioDecoderOptions::default());
    let decoder = match made {
        // Symphonia is several times faster, but only reads plain AAC. At low sample rates it can
        // also miss that the high notes are stored separately, which is what HE-AAC does.
        Ok(d) if codec != "aac" || params.sample_rate.is_some_and(|r| r > 24000) => Decoder::Other(d),
        _ if codec == "aac" => {
            let plain = || aac::plain_config(params.sample_rate?, params.channels.as_ref().map_or(2, |c| c.count()));
            let config = match &params.extra_data {
                Some(config) => config.to_vec(),
                None => plain().ok_or("This file doesn't say what kind of AAC it has")?.to_vec(),
            };
            Decoder::Aac(Aac::new(&config)?)
        }
        _ if codec.is_empty() => return Err("This kind of audio isn't supported".into()),
        _ => return Err(format!("{codec} audio isn't supported")),
    };
    let rate = params.sample_rate.and_then(NonZeroU32::new);
    let time_base = track
        .time_base
        .or(rate.map(|r| TimeBase::new(NonZeroU32::MIN, r)))
        .ok_or("Couldn't work out how long this file is")?;
    let (track, length) = (track.id, track.duration.or(track.num_frames.map(Duration::new)));
    Ok(Opened { format, decoder, track, time_base, codec, length })
}

fn ext(path: &Path) -> String {
    crate::engine::ext(path)
}

/// What a file says about itself.
#[derive(Default)]
pub struct About {
    pub title: String,
    pub album: String,
    pub codec: String,
    pub duration: f64,
    /// Titles and start times in seconds.
    pub chapters: Vec<(String, f64)>,
}

pub fn about(path: &Path) -> Res<About> {
    let file = File::open(path).map_err(|e| format!("Couldn't open this file: {e}"))?;
    let mut o = open(Box::new(file), &ext(path))?;
    let mut found = About { codec: o.codec.into(), ..Default::default() };
    if let Some(revision) = o.format.metadata().skip_to_latest() {
        let tags = || revision.media.tags.iter().chain(revision.per_track.iter().flat_map(|t| &t.metadata.tags));
        found.title = text(tags(), |t| matches!(t, StandardTag::TrackTitle(_)));
        found.album = text(tags(), |t| matches!(t, StandardTag::Album(_)));
    }
    if let Some(group) = o.format.chapters() {
        list_chapters(group, &mut found.chapters);
    }
    // Raw AAC files don't say how long they are and get a rough guess, so add those up too.
    let length = match o.length.filter(|_| ext(path) != "aac") {
        Some(length) => length.get(),
        None => {
            let mut total = 0;
            while let Ok(Some(p)) = o.format.next_packet() {
                if p.track_id == o.track {
                    total += p.dur.get();
                }
            }
            total
        }
    };
    found.duration = o.time_base.calc_duration_saturating(Duration::new(length)).as_secs_f64();
    Ok(found)
}

fn text<'a>(mut tags: impl Iterator<Item = &'a Tag>, wanted: impl Fn(&StandardTag) -> bool) -> String {
    tags.find_map(|t| match &t.std {
        Some(s) if wanted(s) => match s {
            StandardTag::TrackTitle(v) | StandardTag::Album(v) | StandardTag::ChapterTitle(v) => Some(v.trim().to_string()),
            _ => None,
        },
        _ => None,
    })
    .unwrap_or_default()
}

fn list_chapters(group: &ChapterGroup, out: &mut Vec<(String, f64)>) {
    for item in &group.items {
        match item {
            ChapterGroupItem::Group(g) => list_chapters(g, out),
            ChapterGroupItem::Chapter(c) => {
                let title = text(c.tags.iter(), |t| matches!(t, StandardTag::ChapterTitle(_) | StandardTag::TrackTitle(_)));
                out.push((title, c.start_time.as_secs_f64()));
            }
        }
    }
}

/// Decoded audio: samples for each channel in turn, over and over.
pub struct Chunk<'a> {
    pub samples: &'a [f32],
    pub channels: usize,
    pub rate: u32,
    /// Seconds from the start of the file.
    pub time: f64,
}

/// Decodes from `start` to `end` and returns the length of audio that came out, in seconds.
/// Damaged stretches are skipped. MP3s need their index.
pub fn decode(
    path: &Path,
    index: Option<&Index>,
    (start, end): (f64, f64),
    stop: &(dyn Fn() -> bool + Sync),
    each: &mut dyn FnMut(Chunk) -> Res<()>,
) -> Res<f64> {
    let mut file = File::open(path).map_err(|e| format!("Couldn't open {}: {e}", path.display()))?;
    let mut base = 0.0;
    let mut o = match index {
        Some(index) => {
            let (at, time) = index.lead_in(start);
            base = time;
            file.seek(SeekFrom::Start(at)).map_err(|e| e.to_string())?;
            open(Box::new(Window { file, start: at, len: index.end() - at, at: 0 }), "mp3")?
        }
        None => open(Box::new(file), &ext(path))?,
    };
    if index.is_none() && start > 0.5 {
        // A little early, because each AAC frame overlaps the one before. Extended HE-AAC has
        // to wait for a frame that stands on its own, which can be several seconds.
        let early = if matches!(&o.decoder, Decoder::Aac(a) if a.extended) { 10.0 } else { 0.2 };
        let time = Time::try_from_secs_f64((start - early).max(0.0)).ok_or("That position isn't in the file")?;
        o.format
            .seek(SeekMode::Accurate, SeekTo::Time { time, track_id: Some(o.track) })
            .map_err(|e| format!("Couldn't find {start:.0}s in {}: {e}", path.display()))?;
    }
    let mut samples: Vec<f32> = Vec::new();
    let mut total = 0.0;
    let mut problem = None;
    loop {
        if stop() {
            return Err(CANCELLED.into());
        }
        // An error here is a file that ends early. Callers find out from the length.
        let Ok(Some(packet)) = o.format.next_packet() else { break };
        if packet.track_id != o.track {
            continue;
        }
        let time = base + o.time_base.calc_time_saturating(Timestamp::new(packet.pts.get())).as_secs_f64();
        if time >= end {
            break;
        }
        let (rate, channels) = match o.decoder.decode(&packet, &mut samples) {
            Ok(got) => got,
            Err(e) => {
                problem.get_or_insert(e);
                continue;
            }
        };
        if channels == 0 || rate == 0 {
            continue;
        }
        let frames = samples.len() / channels;
        let frame_at = |t: f64| ((t - time) * f64::from(rate)).round().clamp(0.0, frames as f64) as usize;
        let (from, to) = (frame_at(start), frame_at(end));
        if from >= to {
            continue;
        }
        total += (to - from) as f64 / f64::from(rate);
        each(Chunk {
            samples: &samples[from * channels..to * channels],
            channels,
            rate,
            time: time + from as f64 / f64::from(rate),
        })?;
    }
    match problem {
        Some(problem) if total == 0.0 => Err(format!("None of the audio could be decoded. {}", problem.trim())),
        _ => Ok(total),
    }
}

/// Decodes a mono MP3 that's in memory, and returns its samples and sample rate.
pub fn decode_mp3(mp3: Vec<u8>) -> Res<(Vec<f32>, u32)> {
    let mut o = open(Box::new(Cursor::new(mp3)), "mp3")?;
    let (mut all, mut samples, mut rate) = (Vec::new(), Vec::new(), 0);
    while let Ok(Some(packet)) = o.format.next_packet() {
        (rate, _) = o.decoder.decode(&packet, &mut samples)?;
        all.extend_from_slice(&samples);
    }
    if all.is_empty() { Err("There's no audio in this recording".into()) } else { Ok((all, rate)) }
}

/// Encodes mono audio as bare MP3 frames that can go in front of ones from another MP3.
pub fn mp3_frames(sound: &[f32], rate: u32, mono: bool, kbps: u32) -> Res<Vec<u8>> {
    use Bitrate::*;
    let choices = [
        Kbps8, Kbps16, Kbps24, Kbps32, Kbps40, Kbps48, Kbps64, Kbps80, Kbps96, Kbps112, Kbps128, Kbps160, Kbps192,
        Kbps224, Kbps256, Kbps320,
    ];
    let bitrate = choices.into_iter().rev().find(|b| *b as u32 <= kbps).unwrap_or(Kbps8);
    let mut encoder = build(rate, rate, mono, bitrate, false).ok_or("Couldn't set up the MP3 encoder")?;
    let mut out = Vec::with_capacity(max_required_buffer_size(sound.len() * 2) + 7200);
    if mono {
        encoder.encode_to_vec(MonoPcm(sound), &mut out)
    } else {
        let both: Vec<f32> = sound.iter().flat_map(|s| [*s, *s]).collect();
        encoder.encode_to_vec(InterleavedPcm(&both[..]), &mut out)
    }
    .map_err(|e| format!("Couldn't make the MP3: {e}"))?;
    encoder.flush_to_vec::<FlushNoGap>(&mut out).map_err(|e| format!("Couldn't finish the MP3: {e}"))?;
    Ok(out)
}

/// Encodes one MP3, writing it out as it goes.
pub struct Mp3Writer<'a, W: Write + Seek> {
    out: W,
    options: &'a Options,
    /// Made when the first audio arrives, because that's when the sample rate is known.
    encoder: Option<(Encoder, u32)>,
    start: u64,
    mixed: Vec<f32>,
    encoded: Vec<u8>,
}

impl<'a, W: Write + Seek> Mp3Writer<'a, W> {
    pub fn new(mut out: W, options: &'a Options) -> Res<Self> {
        let start = out.stream_position().map_err(|e| e.to_string())?;
        Ok(Self { out, options, encoder: None, start, mixed: Vec::new(), encoded: Vec::new() })
    }

    pub fn write(&mut self, chunk: &Chunk) -> Res<()> {
        if self.encoder.is_none() {
            self.encoder = Some((encoder(self.options, chunk.rate)?, chunk.rate));
        }
        let (encoder, rate) = self.encoder.as_mut().unwrap();
        if *rate != chunk.rate {
            return Err("The sample rate changes partway through this file, which isn't supported".into());
        }
        mix(chunk, self.options.mono, &mut self.mixed);
        self.encoded.clear();
        self.encoded.reserve(max_required_buffer_size(self.mixed.len()));
        if self.options.mono {
            encoder.encode_to_vec(MonoPcm(&self.mixed[..]), &mut self.encoded)
        } else {
            encoder.encode_to_vec(InterleavedPcm(&self.mixed[..]), &mut self.encoded)
        }
        .map_err(|e| format!("Couldn't make the MP3: {e}"))?;
        self.out.write_all(&self.encoded).map_err(|e| e.to_string())
    }

    pub fn finish(mut self) -> Res<()> {
        let Some((mut encoder, _)) = self.encoder else { return Err("There was no audio to convert".into()) };
        let io = |e: std::io::Error| e.to_string();
        self.encoded.clear();
        self.encoded.reserve(7200);
        encoder.flush_to_vec::<FlushNoGap>(&mut self.encoded).map_err(|e| format!("Couldn't finish the MP3: {e}"))?;
        self.out.write_all(&self.encoded).map_err(io)?;
        // LAME leaves room at the start for a frame with the length, which is only known now.
        self.encoded.clear();
        self.encoded.reserve(encoder.lame_tag_size());
        if encoder.lame_tag_encode_to_vec(&mut self.encoded).is_some() {
            self.out.seek(SeekFrom::Start(self.start)).map_err(io)?;
            self.out.write_all(&self.encoded).map_err(io)?;
        }
        self.out.flush().map_err(io)
    }
}

fn encoder(o: &Options, rate: u32) -> Res<Encoder> {
    let bitrate = match o.bitrate_kbps {
        64 => Bitrate::Kbps64,
        96 => Bitrate::Kbps96,
        128 => Bitrate::Kbps128,
        192 => Bitrate::Kbps192,
        other => return Err(format!("{other} kbps isn't one of the choices")),
    };
    build(rate, 44100, o.mono, bitrate, true).ok_or_else(|| "Couldn't set up the MP3 encoder".into())
}

fn build(rate: u32, out_rate: u32, mono: bool, bitrate: Bitrate, length_tag: bool) -> Option<Encoder> {
    Builder::new()?
        .with_sample_rate(rate).ok()?
        .with_output_sample_rate(NonZeroU32::new(out_rate)).ok()?
        .with_num_channels(if mono { 1 } else { 2 }).ok()?
        .with_brate(bitrate).ok()?
        .with_quality(Quality::Good).ok()?
        .with_to_write_vbr_tag(length_tag).ok()?
        .build().ok()
}

/// Turns any number of channels into one or two.
fn mix(chunk: &Chunk, mono: bool, out: &mut Vec<f32>) {
    out.clear();
    let frames = chunk.samples.chunks_exact(chunk.channels);
    match (chunk.channels, mono) {
        (n, true) => out.extend(frames.map(|f| f.iter().sum::<f32>() / n as f32)),
        (1, false) => out.extend(frames.flat_map(|f| [f[0], f[0]])),
        (2, false) => out.extend_from_slice(chunk.samples),
        // Left and right come first. Share the rest, which include any centre channel, between them.
        (n, false) => out.extend(frames.flat_map(|f| {
            let rest = f[2..].iter().sum::<f32>() * 0.5;
            [(f[0] + rest) / (n as f32 * 0.5), (f[1] + rest) / (n as f32 * 0.5)]
        })),
    }
}
