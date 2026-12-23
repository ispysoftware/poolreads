//! Decoding the kinds of AAC that Symphonia can't, with Fraunhofer's FDK library. Audible's books
//! aren't all the plain kind.

use fdk_aac::dec::{Decoder, Transport};

const RATES: [u32; 13] = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];
/// Room for the longest frame there is, with eight channels.
const LONGEST: usize = 4096 * 8;

pub struct Aac {
    decoder: Decoder,
    pcm: Vec<i16>,
    /// Extended HE-AAC, where decoding can only begin at certain frames.
    pub extended: bool,
}

impl Aac {
    /// `config` is the few bytes a file keeps to describe its AAC.
    pub fn new(config: &[u8]) -> Result<Aac, String> {
        let mut decoder = Decoder::new(Transport::Raw);
        decoder
            .config_raw(config)
            .map_err(|e| format!("The app can't read this kind of AAC ({}). {}", describe(config), e.message().trim()))?;
        Ok(Aac { decoder, pcm: vec![0; LONGEST], extended: Bits(config, 0).object_type() == Some(42) })
    }

    /// Decodes one frame into `out`, and returns its sample rate and number of channels.
    pub fn decode(&mut self, frame: &[u8], out: &mut Vec<f32>) -> Result<(u32, usize), String> {
        self.decoder.fill(frame).map_err(|e| e.message().to_string())?;
        self.decoder.decode_frame(&mut self.pcm).map_err(|e| e.message().to_string())?;
        let info = self.decoder.stream_info();
        let (rate, channels) = (info.sampleRate as u32, info.numChannels as usize);
        let samples = self.pcm.get(..self.decoder.decoded_frame_size()).filter(|s| !s.is_empty() && rate > 0);
        out.clear();
        out.extend(samples.ok_or("The frame was empty")?.iter().map(|s| f32::from(*s) / 32768.0));
        Ok((rate, channels))
    }
}

/// The description for plain AAC, for files that don't carry one.
pub fn plain_config(rate: u32, channels: usize) -> Option<[u8; 2]> {
    let rate = RATES.iter().position(|r| *r == rate)? as u8;
    let channels = match channels { n @ 1..=6 => n as u8, 8 => 7, _ => return None };
    Some([2 << 3 | rate >> 1, rate << 7 | channels << 3])
}

/// Reads bits from the front of some bytes.
struct Bits<'a>(&'a [u8], usize);

impl Bits<'_> {
    fn take(&mut self, n: usize) -> Option<u32> {
        (0..n).try_fold(0, |value, _| {
            let bit = self.0.get(self.1 / 8)? >> (7 - self.1 % 8) & 1;
            self.1 += 1;
            Some(value << 1 | u32::from(bit))
        })
    }

    fn object_type(&mut self) -> Option<u32> {
        match self.take(5)? { 31 => Some(32 + self.take(6)?), n => Some(n) }
    }
}

/// What kind of AAC a description is for, in words that help track down a problem.
pub fn describe(config: &[u8]) -> String {
    let mut bits = Bits(config, 0);
    let kind = match bits.object_type() {
        Some(2) => "AAC-LC".to_string(),
        Some(5) => "HE-AAC".into(),
        Some(29) => "HE-AAC v2".into(),
        Some(42) => "xHE-AAC".into(),
        Some(n) => format!("type {n}"),
        None => "no type given".into(),
    };
    let rate = match bits.take(4) {
        Some(15) => bits.take(24),
        Some(n) => RATES.get(n as usize).copied(),
        None => None,
    };
    let bytes: String = config.iter().take(16).map(|b| format!("{b:02x}")).collect();
    format!("{kind}, {} Hz, channel layout {}, {bytes}", rate.unwrap_or(0), bits.take(4).unwrap_or(0))
}
