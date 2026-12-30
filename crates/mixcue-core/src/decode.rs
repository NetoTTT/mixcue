//! Loads a sound file once into mono f32 at the engine rate, so playback only reads memory.

use crate::dsp::Resampler;
use std::fs::File;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

pub const EXTENSIONS: &[&str] = &[
    "wav", "mp3", "ogg", "oga", "flac", "m4a", "aac", "mp4", "opus", "webm", "mka", "mkv",
];
pub const MAX_FILE_BYTES: u64 = 200 * 1024 * 1024;
pub const MAX_SECONDS: u32 = 5 * 60;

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
            Self::TooLong => write!(f, "sound longer than {} minutes", MAX_SECONDS / 60),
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

/// Decodes `path` to mono samples at `rate`.
pub fn load(path: &Path, rate: u32) -> Result<Arc<[f32]>, DecodeError> {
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
    let mut format = symphonia::default::get_probe()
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
    let num_frames = track.num_frames;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or(DecodeError::Unsupported)?;
    let mut decoder = codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .map_err(|_| DecodeError::Unsupported)?;

    let declared_rate = params.sample_rate;
    if declared_too_long(num_frames, declared_rate) {
        return Err(DecodeError::TooLong);
    }
    let mut mono = Vec::<f32>::with_capacity(reserve_for(num_frames, declared_rate));
    let mut interleaved = Vec::<f32>::new();
    let mut src_rate = None::<u32>;
    let (mut good, mut bad) = (0u32, 0u32);
    loop {
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(Error::ResetRequired) => break,
            Err(e) => return Err(DecodeError::Corrupt(e.to_string())),
        };
        if packet.track_id != track_id {
            continue;
        }
        let buf = match decoder.decode(&packet) {
            Ok(b) => b,
            Err(Error::DecodeError(e)) => {
                bad += 1;
                if bad > 16 && bad > good {
                    return Err(DecodeError::Corrupt(e.to_string()));
                }
                continue;
            }
            Err(e) => return Err(DecodeError::Corrupt(e.to_string())),
        };
        good += 1;
        let r = buf.spec().rate();
        if *src_rate.get_or_insert(r) != r {
            return Err(DecodeError::Corrupt(
                "sample rate changes mid-stream".into(),
            ));
        }
        let ch = buf.spec().channels().count().max(1);
        interleaved.resize(buf.samples_interleaved(), 0.0);
        buf.copy_to_slice_interleaved(&mut interleaved);
        mono.extend(interleaved.chunks_exact(ch).map(|f| {
            f.iter()
                .enumerate()
                .map(|(i, s)| s * downmix_weight(ch, i))
                .sum::<f32>()
        }));
        if mono.len() as u64 > r as u64 * MAX_SECONDS as u64 {
            return Err(DecodeError::TooLong);
        }
    }
    if bad > good {
        return Err(DecodeError::Corrupt("too many damaged packets".into()));
    }
    let src_rate = src_rate.unwrap_or(rate);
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

fn declared_too_long(frames: Option<u64>, rate: Option<u32>) -> bool {
    match (frames, rate) {
        (Some(n), Some(r)) if r > 0 => n > r as u64 * MAX_SECONDS as u64,
        _ => false,
    }
}

fn reserve_for(frames: Option<u64>, rate: Option<u32>) -> usize {
    match (frames, rate) {
        (Some(n), Some(r)) if r > 0 => n.min(r as u64 * MAX_SECONDS as u64) as usize,
        _ => 0,
    }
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
    use super::{declared_too_long, reserve_for, MAX_SECONDS};

    #[test]
    fn rejects_long_files_from_the_declared_length() {
        let max = 48_000 * MAX_SECONDS as u64;
        assert!(!declared_too_long(Some(max), Some(48_000)));
        assert!(declared_too_long(Some(max + 1), Some(48_000)));
        assert!(!declared_too_long(None, Some(48_000)));
        assert!(!declared_too_long(Some(u64::MAX), None));
    }

    #[test]
    fn reserves_only_the_declared_length() {
        assert_eq!(reserve_for(Some(44_100), Some(44_100)), 44_100);
        assert_eq!(reserve_for(Some(u64::MAX), Some(8_000)), 8_000 * MAX_SECONDS as usize);
        assert_eq!(reserve_for(Some(1_000), None), 0);
        assert_eq!(reserve_for(None, Some(48_000)), 0);
    }
}
