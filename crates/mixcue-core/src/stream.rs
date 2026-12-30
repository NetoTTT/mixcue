//! Plays long sounds from disk: a decoder thread per voice keeps a short ring filled ahead of
//! the audio callback, which only reads from it.

use crate::decode::{self, DecodeError, Source};
use crate::dsp::StreamResampler;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub const RING_SECONDS: usize = 2;
pub const PREFILL_MS: usize = 150;

#[derive(Default)]
pub struct Shared {
    pub eof: AtomicBool,
    pub failed: AtomicBool,
}

pub struct Stream {
    pub rx: rtrb::Consumer<f32>,
    pub shared: Arc<Shared>,
    /// Frames the stream will produce, when the file length is known.
    pub frames: Option<usize>,
    pub rate: u32,
}

pub enum Opened {
    Memory(Arc<[f32]>),
    Stream(Stream),
}

/// Output frames for `start_ms..end_ms` of a file lasting `duration_ms`, capped at the
/// longest sound allowed. None when neither the end nor the length is known.
pub fn frames_for(
    start_ms: u32,
    end_ms: Option<u32>,
    duration_ms: Option<u64>,
    rate: u32,
) -> Option<usize> {
    let cap = decode::MAX_SECONDS as u64 * 1000;
    let end = match (end_ms, duration_ms) {
        (Some(e), Some(d)) => (e as u64).min(d),
        (Some(e), None) => e as u64,
        (None, Some(d)) => d,
        (None, None) => return None,
    }
    .min(cap);
    Some((end.saturating_sub(start_ms as u64) * rate as u64 / 1000) as usize)
}

/// Opens `path` for playback at `rate`: short sounds are decoded whole, long ones stream
/// `start_ms..end_ms` from disk.
pub fn open(
    path: &Path,
    rate: u32,
    start_ms: u32,
    end_ms: Option<u32>,
) -> Result<Opened, DecodeError> {
    let src = Source::open(path)?;
    src.check_length()?;
    if decode::streams(src.duration_ms()) {
        Ok(Opened::Stream(spawn(src, rate, start_ms, end_ms)))
    } else {
        decode::load_source(src, rate).map(Opened::Memory)
    }
}

/// Streams `start_ms..end_ms` of `path` at `rate`, whatever its length.
pub fn start(
    path: &Path,
    rate: u32,
    start_ms: u32,
    end_ms: Option<u32>,
) -> Result<Stream, DecodeError> {
    let src = Source::open(path)?;
    src.check_length()?;
    Ok(spawn(src, rate, start_ms, end_ms))
}

fn spawn(mut src: Source, rate: u32, start_ms: u32, end_ms: Option<u32>) -> Stream {
    let limit = frames_for(start_ms, end_ms, src.duration_ms(), rate)
        .unwrap_or(frames_for(start_ms, Some(decode::MAX_SECONDS * 1000), None, rate).unwrap_or(0));
    let frames = (end_ms.is_some() || src.duration_ms().is_some()).then_some(limit);
    src.seek_ms(start_ms as u64);
    let (tx, rx) = rtrb::RingBuffer::<f32>::new(rate as usize * RING_SECONDS);
    let shared = Arc::new(Shared::default());
    let s = shared.clone();
    std::thread::spawn(move || run(src, tx, rate, limit, &s));
    Stream {
        rx,
        shared,
        frames,
        rate,
    }
}

fn run(mut src: Source, mut tx: rtrb::Producer<f32>, rate: u32, limit: usize, shared: &Shared) {
    let mut rs = (src.rate != 0 && src.rate != rate).then(|| StreamResampler::new(src.rate, rate));
    let (mut mono, mut out) = (Vec::new(), Vec::new());
    let mut produced = 0usize;
    let mut done = false;
    loop {
        if !write_all(&mut tx, &out) {
            return;
        }
        out.clear();
        if done {
            break;
        }
        mono.clear();
        match src.read(&mut mono) {
            Ok(true) => {
                if rs.is_none() && src.rate != rate {
                    rs = Some(StreamResampler::new(src.rate, rate));
                }
                match rs.as_mut() {
                    Some(r) => r.push(&mono, &mut out),
                    None => out.extend_from_slice(&mono),
                }
            }
            Ok(false) => {
                if let Some(r) = rs.as_mut() {
                    r.finish(&mut out);
                }
                done = true;
            }
            Err(_) => {
                shared.failed.store(true, Ordering::Release);
                done = true;
            }
        }
        if produced + out.len() >= limit {
            out.truncate(limit - produced);
            done = true;
        }
        produced += out.len();
        out.iter_mut().for_each(|s| *s = s.clamp(-1.0, 1.0));
    }
    shared.eof.store(true, Ordering::Release);
    while !tx.is_abandoned() {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Blocks until `buf` is in the ring; false when the reader is gone.
fn write_all(tx: &mut rtrb::Producer<f32>, mut buf: &[f32]) -> bool {
    while !buf.is_empty() {
        if tx.is_abandoned() {
            return false;
        }
        let n = buf.len().min(tx.slots());
        if n == 0 {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        if let Ok(mut chunk) = tx.write_chunk(n) {
            let (a, b) = chunk.as_mut_slices();
            let (x, y) = buf[..n].split_at(a.len());
            a.copy_from_slice(x);
            b.copy_from_slice(y);
            chunk.commit_all();
        }
        buf = &buf[n..];
    }
    !tx.is_abandoned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_math() {
        assert_eq!(
            frames_for(1000, Some(3000), Some(10_000), 48_000),
            Some(96_000)
        );
        assert_eq!(frames_for(1000, None, Some(3000), 1000), Some(2000));
        assert_eq!(frames_for(0, Some(9000), Some(3000), 1000), Some(3000));
        assert_eq!(frames_for(5000, Some(3000), None, 1000), Some(0));
        assert_eq!(frames_for(0, None, None, 1000), None);
        let hour = decode::MAX_SECONDS * 1000;
        assert_eq!(
            frames_for(0, None, Some(hour as u64 * 2), 10),
            Some(hour as usize / 100)
        );
    }

    fn ramp_wav(rate: u32, frames: u32) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("mixcue-ramp-{}.wav", std::process::id()));
        let mut b = Vec::new();
        let data = frames * 2;
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * 2).to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data.to_le_bytes());
        for i in 0..frames {
            b.extend_from_slice(&((i * 32000 / frames) as i16).to_le_bytes());
        }
        std::fs::write(&path, b).unwrap();
        path
    }

    #[test]
    fn streams_the_requested_range_from_a_file() {
        let path = ramp_wav(8000, 24_000);
        let mut s = start(&path, 8000, 1000, Some(2000)).unwrap();
        assert_eq!(s.frames, Some(8000));
        let mut got = Vec::new();
        while !(s.shared.eof.load(Ordering::Acquire) && s.rx.is_empty()) {
            match s.rx.pop() {
                Ok(v) => got.push(v),
                Err(_) => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        let _ = std::fs::remove_file(&path);
        assert_eq!(got.len(), 8000);
        let expect = |i: u32| (i * 32000 / 24_000) as f32 / 32768.0;
        assert!((got[0] - expect(8000)).abs() < 1e-3, "{}", got[0]);
        assert!((got[7999] - expect(15_999)).abs() < 1e-3);
    }

    #[test]
    fn writer_stops_when_reader_leaves() {
        let (mut tx, rx) = rtrb::RingBuffer::<f32>::new(4);
        assert!(write_all(&mut tx, &[1.0, 2.0]));
        drop(rx);
        assert!(!write_all(&mut tx, &[0.0; 8]));
    }
}
