//! Waveform overview of a sound: min/max peaks per bucket, cached on disk per file version.

use crate::decode::{DecodeError, Source};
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

/// Min/max of each of `n` equal slices of `items[from..to]`.
fn reduce<T: Copy>(
    items: &[T],
    from: f64,
    to: f64,
    n: usize,
    pair: impl Fn(T) -> (f32, f32),
) -> Vec<(f32, f32)> {
    let len = items.len();
    (0..n)
        .map(|i| {
            let a = from + (to - from) * i as f64 / n as f64;
            let b = from + (to - from) * (i + 1) as f64 / n as f64;
            let a = (a.floor().max(0.0) as usize).min(len);
            let b = (b.ceil().max(0.0) as usize).clamp(a, len);
            let b = if b == a { (a + 1).min(len) } else { b };
            items[a..b].iter().fold((0.0f32, 0.0f32), |(lo, hi), x| {
                let (l, h) = pair(*x);
                (lo.min(l), hi.max(h))
            })
        })
        .collect()
}

/// Min/max per column of `n` columns over `from_ms..to_ms` of `samples` at `rate`.
pub fn columns(samples: &[f32], rate: u32, from_ms: f64, to_ms: f64, n: usize) -> Vec<(f32, f32)> {
    let k = rate as f64 / 1000.0;
    reduce(samples, from_ms * k, to_ms * k, n, |s| (s, s))
}

/// Gain that brings `peak` near full height without blowing up near-silent files.
pub fn display_gain(peak: f32) -> f32 {
    if peak <= 0.0 {
        return 1.0;
    }
    (0.92 / peak).clamp(1.0, 8.0)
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

    pub fn peak(&self) -> f32 {
        self.peaks
            .iter()
            .fold(0.0f32, |m, (lo, hi)| m.max(-lo).max(*hi))
    }

    /// Min/max per column of `n` columns over `from_ms..to_ms`, from the overview buckets.
    pub fn columns(&self, from_ms: f64, to_ms: f64, n: usize) -> Vec<(f32, f32)> {
        let k = self.peaks.len() as f64 / self.duration_ms.max(1) as f64;
        reduce(&self.peaks, from_ms * k, to_ms * k, n, |p| p)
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

/// Running min/max of fixed-size groups of frames, so a long file is summarised without
/// keeping its samples.
pub struct Summary {
    group: usize,
    filled: usize,
    current: (f32, f32),
    pub peaks: Vec<(f32, f32)>,
    pub frames: u64,
}

impl Summary {
    pub fn new(group: usize) -> Self {
        Self {
            group: group.max(1),
            filled: 0,
            current: (0.0, 0.0),
            peaks: Vec::new(),
            frames: 0,
        }
    }

    pub fn push(&mut self, samples: &[f32]) {
        for s in samples {
            self.current = (self.current.0.min(*s), self.current.1.max(*s));
            self.filled += 1;
            if self.filled == self.group {
                self.peaks.push(self.current);
                self.current = (0.0, 0.0);
                self.filled = 0;
            }
        }
        self.frames += samples.len() as u64;
    }

    pub fn finish(mut self, rate: u32, buckets: usize) -> Wave {
        if self.filled > 0 {
            self.peaks.push(self.current);
        }
        let duration_ms = (self.frames * 1000 / rate.max(1) as u64) as u32;
        let n = buckets.min(self.peaks.len());
        let len = self.peaks.len() as f64;
        let peaks = reduce(&self.peaks, 0.0, len, n, |p| p);
        Wave { duration_ms, peaks }
    }
}

/// Waveform of `path` decoded piece by piece; `progress` gets 0..1 when the length is known.
pub fn analyze(path: &Path, mut progress: impl FnMut(f32)) -> Result<Wave, DecodeError> {
    let mut src = Source::open(path)?;
    src.check_length()?;
    let total = src.frames;
    let mut sum = None::<Summary>;
    let mut buf = Vec::new();
    let mut last = -1i32;
    while src.read(&mut buf)? {
        let sum = sum.get_or_insert_with(|| Summary::new(src.rate as usize / 100));
        sum.push(&buf);
        buf.clear();
        if sum.frames > src.rate as u64 * crate::decode::MAX_SECONDS as u64 {
            return Err(DecodeError::TooLong);
        }
        if let Some(t) = total {
            let pct = (sum.frames * 100 / t.max(1)).min(99) as i32;
            if pct != last {
                last = pct;
                progress(pct as f32 / 100.0);
            }
        }
    }
    let sum = sum.ok_or_else(|| DecodeError::Corrupt("no audio".into()))?;
    Ok(sum.finish(src.rate, BUCKETS))
}

/// Mono samples of `from_ms..to_ms` of `path` at the file's own rate.
pub fn window(path: &Path, from_ms: u32, to_ms: u32) -> Result<(u32, Vec<f32>), DecodeError> {
    let mut src = Source::open(path)?;
    src.seek_ms(from_ms as u64);
    let mut out = Vec::new();
    loop {
        let want = (to_ms.saturating_sub(from_ms) as u64 * src.rate as u64 / 1000) as usize;
        if src.rate > 0 && out.len() >= want {
            out.truncate(want);
            break;
        }
        if !src.read(&mut out)? {
            break;
        }
    }
    Ok((src.rate, out))
}

/// Cached waveform of `path`, computed and stored in `dir` when missing or stale.
pub fn load(
    path: &Path,
    dir: Option<&Path>,
    progress: impl FnMut(f32),
) -> Result<Wave, DecodeError> {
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
    let wave = analyze(path, progress)?;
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
    fn summary_matches_full_compute() {
        let samples: Vec<f32> = (0..20_000)
            .map(|i| ((i * 7919) % 2001) as f32 / 1000.0 - 1.0)
            .collect();
        let mut sum = Summary::new(10);
        for c in samples.chunks(777) {
            sum.push(c);
        }
        let w = sum.finish(1000, 100);
        assert_eq!(w.duration_ms, 20_000);
        assert_eq!(w, compute(&samples, 1000, 100));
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
    fn columns_cover_the_window() {
        let samples: Vec<f32> = (0..1000)
            .map(|i| if i < 500 { 0.1 } else { -0.8 })
            .collect();
        let c = columns(&samples, 1000, 0.0, 1000.0, 2);
        assert_eq!(c, vec![(0.0, 0.1), (-0.8, 0.0)]);
        let zoomed = columns(&samples, 1000, 490.0, 510.0, 20);
        assert_eq!(zoomed.len(), 20);
        assert_eq!(zoomed[0], (0.0, 0.1));
        assert_eq!(zoomed[19], (-0.8, 0.0));
        let w = compute(&samples, 1000, 10);
        assert_eq!(w.peak(), 0.8);
        assert_eq!(w.columns(0.0, 1000.0, 2), c);
        assert_eq!(
            columns(&samples, 1000, 2000.0, 3000.0, 3),
            vec![(0.0, 0.0); 3]
        );
        assert_eq!(display_gain(0.46), 2.0);
        assert_eq!(display_gain(1.0), 1.0);
        assert_eq!(display_gain(0.0001), 8.0);
    }
}
