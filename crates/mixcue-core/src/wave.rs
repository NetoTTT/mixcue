//! Waveform overview of a sound: min/max peaks per bucket, cached on disk per file version.

use crate::decode::{self, DecodeError};
use std::path::{Path, PathBuf};

pub const BUCKETS: usize = 1000;
pub const RATE: u32 = 8000;
const MAGIC: &[u8; 4] = b"MCW1";

#[derive(Debug, Clone, PartialEq)]
pub struct Wave {
    pub duration_ms: u32,
    pub peaks: Vec<(f32, f32)>,
}

/// Min/max of each of `buckets` equal slices of `samples`.
pub fn compute(samples: &[f32], rate: u32, buckets: usize) -> Wave {
    let duration_ms = (samples.len() as u64 * 1000 / rate.max(1) as u64) as u32;
    let n = buckets.min(samples.len());
    let peaks = (0..n)
        .map(|i| {
            let a = i * samples.len() / n;
            let b = ((i + 1) * samples.len() / n).max(a + 1);
            samples[a..b]
                .iter()
                .fold((0.0f32, 0.0f32), |(lo, hi), s| (lo.min(*s), hi.max(*s)))
        })
        .collect();
    Wave { duration_ms, peaks }
}

fn quantize(v: f32) -> u8 {
    (v.clamp(-1.0, 1.0) * 127.0).round() as i8 as u8
}

fn unquantize(b: u8) -> f32 {
    b as i8 as f32 / 127.0
}

impl Wave {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(10 + self.peaks.len() * 2);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&self.duration_ms.to_le_bytes());
        out.extend_from_slice(&(self.peaks.len() as u16).to_le_bytes());
        for (lo, hi) in &self.peaks {
            out.push(quantize(*lo));
            out.push(quantize(*hi));
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Wave> {
        let rest = bytes.strip_prefix(MAGIC)?;
        let duration_ms = u32::from_le_bytes(rest.get(..4)?.try_into().ok()?);
        let n = u16::from_le_bytes(rest.get(4..6)?.try_into().ok()?) as usize;
        let body = rest.get(6..)?;
        if body.len() != n * 2 {
            return None;
        }
        let peaks = body
            .as_chunks::<2>()
            .0
            .iter()
            .map(|[lo, hi]| (unquantize(*lo), unquantize(*hi)))
            .collect();
        Some(Wave { duration_ms, peaks })
    }

    /// SVG path of the filled envelope in a `width` x 2 box, y = 1 being silence.
    pub fn path(&self, width: f32) -> String {
        use std::fmt::Write;
        let n = self.peaks.len();
        if n == 0 {
            return String::new();
        }
        let x = |i: usize| i as f32 * width / n as f32;
        let mut s = String::with_capacity(n * 24);
        for (i, (_, hi)) in self.peaks.iter().enumerate() {
            let cmd = if i == 0 { 'M' } else { 'L' };
            let _ = write!(s, "{cmd}{:.1} {:.3} ", x(i), 1.0 - hi.max(0.004));
        }
        for (i, (lo, _)) in self.peaks.iter().enumerate().rev() {
            let _ = write!(s, "L{:.1} {:.3} ", x(i), 1.0 - lo.min(-0.004));
        }
        s.push('Z');
        s
    }
}

fn fnv(bytes: &[u8], mut h: u64) -> u64 {
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

pub fn cache_key(path: &str, mtime_ns: u128, size: u64) -> String {
    let mut h = fnv(path.as_bytes(), 0xcbf2_9ce4_8422_2325);
    h = fnv(&mtime_ns.to_le_bytes(), h);
    h = fnv(&size.to_le_bytes(), h);
    format!("{h:016x}")
}

pub fn cache_dir() -> Option<PathBuf> {
    crate::settings::dir().map(|d| d.join("waves"))
}

fn key_for(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some(cache_key(&path.to_string_lossy(), mtime, meta.len()))
}

/// Cached waveform of `path`, computed and stored in `dir` when missing or stale.
pub fn load(path: &Path, dir: Option<&Path>) -> Result<Wave, DecodeError> {
    let file = dir
        .zip(key_for(path))
        .map(|(d, k)| d.join(format!("{k}.bin")));
    if let Some(w) = file
        .as_ref()
        .and_then(|f| std::fs::read(f).ok())
        .and_then(|b| Wave::decode(&b))
    {
        return Ok(w);
    }
    let samples = decode::load(path, RATE)?;
    let wave = compute(&samples, RATE, BUCKETS);
    if let Some(f) = file {
        if let Some(d) = f.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(f, wave.encode());
    }
    Ok(wave)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_hold_min_and_max() {
        let samples: Vec<f32> = (0..100)
            .map(|i| if i % 2 == 0 { 0.5 } else { -0.25 })
            .collect();
        let w = compute(&samples, 1000, 10);
        assert_eq!(w.duration_ms, 100);
        assert_eq!(w.peaks.len(), 10);
        assert!(w.peaks.iter().all(|p| *p == (-0.25, 0.5)));
        let ramp: Vec<f32> = (0..4).map(|i| i as f32 / 4.0).collect();
        let w = compute(&ramp, 1000, 10);
        assert_eq!(w.peaks.len(), 4);
        assert_eq!(w.peaks[3], (0.0, 0.75));
        assert!(compute(&[], 1000, 10).peaks.is_empty());
    }

    #[test]
    fn encodes_small_and_round_trips() {
        let samples: Vec<f32> = (0..8000).map(|i| (i as f32 * 0.01).sin()).collect();
        let w = compute(&samples, RATE, BUCKETS);
        let bytes = w.encode();
        assert!(bytes.len() <= 2048 + 16);
        let back = Wave::decode(&bytes).unwrap();
        assert_eq!(back.duration_ms, w.duration_ms);
        for (a, b) in back.peaks.iter().zip(&w.peaks) {
            assert!((a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01);
        }
        assert!(Wave::decode(&bytes[..bytes.len() - 1]).is_none());
        assert!(Wave::decode(b"nope").is_none());
    }

    #[test]
    fn cache_key_changes_with_file_version() {
        let k = cache_key("/a.wav", 1, 10);
        assert_eq!(k, cache_key("/a.wav", 1, 10));
        assert_ne!(k, cache_key("/a.wav", 2, 10));
        assert_ne!(k, cache_key("/a.wav", 1, 11));
        assert_ne!(k, cache_key("/b.wav", 1, 10));
    }

    #[test]
    fn path_closes_the_envelope() {
        let w = compute(&[0.5, -0.5], 1000, 2);
        let p = w.path(100.0);
        assert!(p.starts_with("M0.0 0.500"));
        assert!(p.ends_with('Z'));
        assert_eq!(
            Wave {
                duration_ms: 0,
                peaks: vec![]
            }
            .path(1.0),
            ""
        );
    }
}
