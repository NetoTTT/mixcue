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
pub const MAX_SECONDS: u32 = 10 * 60;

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
    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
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
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or(DecodeError::Unsupported)?;
    let mut decoder = codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .map_err(|_| DecodeError::Unsupported)?;

    let mut mono = Vec::<f32>::new();
    let mut interleaved = Vec::<f32>::new();
    let mut src_rate = params.sample_rate.unwrap_or(rate);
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
            Err(Error::DecodeError(_)) => continue,
            Err(e) => return Err(DecodeError::Corrupt(e.to_string())),
        };
        src_rate = buf.spec().rate();
        let ch = buf.spec().channels().count().max(1);
        interleaved.resize(buf.samples_interleaved(), 0.0);
        buf.copy_to_slice_interleaved(&mut interleaved);
        mono.extend(
            interleaved
                .chunks_exact(ch)
                .map(|f| f.iter().sum::<f32>() / ch as f32),
        );
        if mono.len() as u64 > src_rate as u64 * MAX_SECONDS as u64 {
            return Err(DecodeError::TooLong);
        }
    }
    if mono.is_empty() {
        return Err(DecodeError::Corrupt("no audio".into()));
    }
    Ok(Resampler::convert(&mono, src_rate, rate).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_wav(path: &Path, rate: u32, channels: u16, samples: &[i16]) {
        let data_len = (samples.len() * 2) as u32;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_len).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&channels.to_le_bytes());
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * channels as u32 * 2).to_le_bytes());
        b.extend_from_slice(&(channels * 2).to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            b.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(path, b).unwrap();
    }

    #[test]
    fn decodes_and_resamples_stereo_wav() {
        let dir = std::env::temp_dir().join(format!("mixcue-decode-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tone.wav");
        let samples: Vec<i16> = (0..44100)
            .flat_map(|i| {
                let v = ((i as f32 * 0.05).sin() * 16000.0) as i16;
                [v, v]
            })
            .collect();
        write_wav(&path, 44100, 2, &samples);
        let out = load(&path, 48000).unwrap();
        assert!((out.len() as i64 - 48000).abs() < 4);
        let peak = out.iter().fold(0.0f32, |a, s| a.max(s.abs()));
        assert!((peak - 16000.0 / 32768.0).abs() < 0.02, "{peak}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn rejects_garbage() {
        let dir = std::env::temp_dir().join(format!("mixcue-garbage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x.m4a");
        std::fs::write(&path, b"not audio at all, just text").unwrap();
        assert!(matches!(load(&path, 48000), Err(DecodeError::Unsupported)));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Decodes every file in `MIXCUE_SAMPLES` (a folder of 2 s 440 Hz tones in each format).
    #[test]
    #[ignore]
    fn decodes_sample_folder() {
        let dir = std::env::var("MIXCUE_SAMPLES").unwrap();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let out = load(&path, 48000).unwrap_or_else(|e| panic!("{path:?}: {e}"));
            let secs = out.len() as f32 / 48000.0;
            let peak = out.iter().fold(0.0f32, |a, s| a.max(s.abs()));
            assert!(
                (secs - 2.0).abs() < 0.1 && peak > 0.05,
                "{path:?}: {secs}s peak {peak}"
            );
        }
    }
}
