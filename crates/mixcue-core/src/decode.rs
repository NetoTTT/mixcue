//! Decodes sound files to mono f32: whole into memory for short sounds, piece by piece for long ones.

use crate::dsp::Resampler;
use std::fs::File;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Time, TimeBase};

pub const EXTENSIONS: &[&str] = &[
    "wav", "mp3", "ogg", "oga", "flac", "m4a", "aac", "mp4", "opus", "webm", "mka", "mkv",
];
pub const MAX_FILE_BYTES: u64 = 4 << 30;
pub const MAX_SECONDS: u32 = 60 * 60;
pub const MEMORY_SECONDS: u32 = 60;

#[derive(Debug)]
pub enum DecodeError {
    Open(String),
    TooLarge,
    TooLong,
    Unsupported,
    Corrupt(String),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Open(e) => write!(f, "could not open the file: {e}"),
            Self::TooLarge => write!(f, "file too large"),
            Self::TooLong => write!(f, "sound longer than {} hour", MAX_SECONDS / 3600),
            Self::Unsupported => write!(f, "unsupported format"),
            Self::Corrupt(e) => write!(f, "could not decode: {e}"),
        }
    }
}

fn codecs() -> &'static CodecRegistry {
    static REGISTRY: OnceLock<CodecRegistry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let mut r = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut r);
        r.register_audio_decoder::<symphonia_adapter_libopus::OpusDecoder>();
        r
    })
}

pub struct Source {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    pub rate: u32,
    pub frames: Option<u64>,
    interleaved: Vec<f32>,
    seek_to: Option<f64>,
    discard: u64,
    good: u32,
    bad: u32,
}

impl Source {
    pub fn open(path: &Path) -> Result<Self, DecodeError> {
        let file = File::open(path).map_err(|e| DecodeError::Open(e.to_string()))?;
        let size = file
            .metadata()
            .map_err(|e| DecodeError::Open(e.to_string()))?
            .len();
        if size > MAX_FILE_BYTES {
            return Err(DecodeError::TooLarge);
        }
        let mss = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let format = symphonia::default::get_probe()
            .probe(
                &hint,
                mss,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|_| DecodeError::Unsupported)?;
        let track = format
            .default_track(TrackType::Audio)
            .ok_or(DecodeError::Unsupported)?;
        let track_id = track.id;
        let frames = track.num_frames;
        let time_base = track.time_base;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or(DecodeError::Unsupported)?;
        let rate = params.sample_rate.unwrap_or(0);
        let decoder = codecs()
            .make_audio_decoder(params, &AudioDecoderOptions::default())
            .map_err(|_| DecodeError::Unsupported)?;
        Ok(Self {
            format,
            decoder,
            track_id,
            time_base,
            rate,
            frames: frames.filter(|_| rate > 0),
            interleaved: Vec::new(),
            seek_to: None,
            discard: 0,
            good: 0,
            bad: 0,
        })
    }

    pub fn duration_ms(&self) -> Option<u64> {
        Some(self.frames? * 1000 / self.rate.max(1) as u64)
    }

    pub fn check_length(&self) -> Result<(), DecodeError> {
        match self.duration_ms() {
            Some(ms) if ms > MAX_SECONDS as u64 * 1000 => Err(DecodeError::TooLong),
            _ => Ok(()),
        }
    }

    /// Positions the next `read` at `ms`, seeking when the container allows it and decoding
    /// past the skipped audio otherwise.
    pub fn seek_ms(&mut self, ms: u64) {
        if ms == 0 {
            return;
        }
        let to = SeekTo::Time {
            time: Time::from_millis_u64(ms),
            track_id: Some(self.track_id),
        };
        match self.format.seek(SeekMode::Accurate, to) {
            Ok(_) if self.time_base.is_some() => {
                self.decoder.reset();
                self.seek_to = Some(ms as f64 / 1000.0);
            }
            _ => self.discard = ms * self.rate as u64 / 1000,
        }
    }

    /// Appends the next decoded mono samples to `out`. Returns false at the end of the file.
    pub fn read(&mut self, out: &mut Vec<f32>) -> Result<bool, DecodeError> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => return self.finish(),
                Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return self.finish()
                }
                Err(Error::ResetRequired) => return self.finish(),
                Err(e) => return Err(DecodeError::Corrupt(e.to_string())),
            };
            if packet.track_id != self.track_id {
                continue;
            }
            let pts = packet.pts;
            let buf = match self.decoder.decode(&packet) {
                Ok(b) => b,
                Err(Error::DecodeError(e)) => {
                    self.bad += 1;
                    if self.bad > 16 && self.bad > self.good {
                        return Err(DecodeError::Corrupt(e.to_string()));
                    }
                    continue;
                }
                Err(e) => return Err(DecodeError::Corrupt(e.to_string())),
            };
            self.good += 1;
            let r = buf.spec().rate();
            if self.rate == 0 {
                self.rate = r;
            } else if self.rate != r {
                return Err(DecodeError::Corrupt(
                    "sample rate changes mid-stream".into(),
                ));
            }
            let ch = buf.spec().channels().count().max(1);
            self.interleaved.resize(buf.samples_interleaved(), 0.0);
            buf.copy_to_slice_interleaved(&mut self.interleaved);
            let frames = self.interleaved.len() / ch;
            if let Some(target) = self.seek_to.take() {
                let at = self
                    .time_base
                    .and_then(|tb| tb.calc_time(pts))
                    .map_or(target, |t| t.as_secs_f64());
                self.discard = frames_between(at, target, r);
            }
            let skip = (self.discard.min(frames as u64)) as usize;
            self.discard -= skip as u64;
            if skip == frames {
                continue;
            }
            out.extend(self.interleaved[skip * ch..].chunks_exact(ch).map(|f| {
                f.iter()
                    .enumerate()
                    .map(|(i, s)| s * downmix_weight(ch, i))
                    .sum::<f32>()
            }));
            return Ok(true);
        }
    }

    fn finish(&self) -> Result<bool, DecodeError> {
        if self.bad > self.good {
            return Err(DecodeError::Corrupt("too many damaged packets".into()));
        }
        Ok(false)
    }
}

/// Frames at `rate` from `at` up to `target` seconds, zero when `at` is already past it.
pub fn frames_between(at: f64, target: f64, rate: u32) -> u64 {
    ((target - at) * rate as f64).round().max(0.0) as u64
}

/// Whether a sound of `duration_ms` (None when unknown) is played from disk instead of memory.
pub fn streams(duration_ms: Option<u64>) -> bool {
    duration_ms.is_none_or(|ms| ms > MEMORY_SECONDS as u64 * 1000)
}

/// Decodes `path` to mono samples at `rate`.
pub fn load(path: &Path, rate: u32) -> Result<Arc<[f32]>, DecodeError> {
    load_source(Source::open(path)?, rate)
}

pub fn load_source(mut src: Source, rate: u32) -> Result<Arc<[f32]>, DecodeError> {
    src.check_length()?;
    let mut mono = Vec::<f32>::new();
    if let Some(n) = src.frames {
        mono.reserve_exact(n.min(MAX_SECONDS as u64 * 192_000) as usize);
    }
    while src.read(&mut mono)? {
        if mono.len() as u64 > src.rate as u64 * MAX_SECONDS as u64 {
            return Err(DecodeError::TooLong);
        }
    }
    let src_rate = if src.rate == 0 { rate } else { src.rate };
    if mono.is_empty() {
        return Err(DecodeError::Corrupt("no audio".into()));
    }
    let peak = mono.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if peak > 1.0 {
        let g = 1.0 / peak;
        mono.iter_mut().for_each(|s| *s *= g);
    }
    if src_rate == rate {
        return Ok(mono.into());
    }
    let out = Resampler::convert(&mono, src_rate, rate);
    drop(mono);
    Ok(out.into())
}

const M3: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Mono weight of channel `i` out of `ch`, assuming the usual WAV/SMPTE order
/// (FL FR FC LFE ...): center and surrounds at -3 dB, LFE dropped.
fn downmix_weight(ch: usize, i: usize) -> f32 {
    match (ch, i) {
        (6 | 8, 0 | 1) => 0.5,
        (6 | 8, 2) => M3,
        (6 | 8, 3) => 0.0,
        (6 | 8, _) => 0.5 * M3,
        _ => 1.0 / ch as f32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seek_skips_only_what_precedes_the_target() {
        assert_eq!(frames_between(9.5, 10.0, 48_000), 24_000);
        assert_eq!(frames_between(10.0, 10.0, 48_000), 0);
        assert_eq!(frames_between(10.2, 10.0, 48_000), 0);
    }

    #[test]
    fn long_or_unknown_sounds_stream() {
        assert!(!streams(Some(MEMORY_SECONDS as u64 * 1000)));
        assert!(streams(Some(MEMORY_SECONDS as u64 * 1000 + 1)));
        assert!(streams(None));
    }
}
