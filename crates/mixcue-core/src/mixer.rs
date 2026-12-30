use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub const MAX_VOICES: usize = 32;

/// Lock-free snapshot of what is playing, written by the audio thread after every block.
/// Each slot packs `id + 1` in the high half and progress in millionths in the low half.
pub struct Playback {
    pub blocks: AtomicU64,
    slots: [AtomicU64; MAX_VOICES],
}

impl Default for Playback {
    fn default() -> Self {
        Self {
            blocks: AtomicU64::new(0),
            slots: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }
}

impl Playback {
    /// `(id, progress 0..1)` for every playing voice.
    pub fn voices(&self) -> impl Iterator<Item = (usize, f32)> + '_ {
        self.slots.iter().filter_map(|s| {
            let v = s.load(Ordering::Acquire);
            (v != 0).then(|| (((v >> 32) - 1) as usize, (v & 0xffff_ffff) as f32 / 1e6))
        })
    }
}

/// Frame range of a decoded buffer to play, with fade lengths in frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub fade_in: usize,
    pub fade_out: usize,
}

impl Span {
    pub fn full(len: usize) -> Self {
        Self {
            start: 0,
            end: len,
            fade_in: 0,
            fade_out: 0,
        }
    }

    /// Converts millisecond bounds to frames at `rate`, clamped to a buffer of `len` frames.
    /// `end_ms` of None means the end of the buffer.
    pub fn from_ms(
        len: usize,
        rate: u32,
        start_ms: u32,
        end_ms: Option<u32>,
        fade_in_ms: u32,
        fade_out_ms: u32,
    ) -> Self {
        let frames = |ms: u32| (ms as u64 * rate as u64 / 1000) as usize;
        Self {
            start: frames(start_ms),
            end: end_ms.map_or(len, frames),
            fade_in: frames(fade_in_ms),
            fade_out: frames(fade_out_ms),
        }
        .clamp(len)
    }

    pub fn clamp(self, len: usize) -> Self {
        let end = self.end.min(len);
        let start = self.start.min(end);
        let n = end - start;
        Self {
            start,
            end,
            fade_in: self.fade_in.min(n),
            fade_out: self.fade_out.min(n),
        }
    }

    pub fn len(&self) -> usize {
        self.end - self.start
    }

    pub fn is_empty(&self) -> bool {
        self.end <= self.start
    }

    /// Equal-power fade gain at frame `pos`.
    pub fn gain(&self, pos: usize) -> f32 {
        let mut g = 1.0f32;
        if self.fade_in > 0 && pos < self.start + self.fade_in {
            let t = (pos.saturating_sub(self.start)) as f32 / self.fade_in as f32;
            g = g.min((t * std::f32::consts::FRAC_PI_2).sin());
        }
        if self.fade_out > 0 && pos + self.fade_out >= self.end {
            let t = (self.end.saturating_sub(pos + 1)) as f32 / self.fade_out as f32;
            g = g.min((t * std::f32::consts::FRAC_PI_2).sin());
        }
        g
    }
}

pub struct Voice {
    pub id: usize,
    pub samples: Arc<[f32]>,
    pub span: Span,
    pub pos: usize,
    pub volume: f32,
}

#[derive(Default)]
pub struct Mixer {
    voices: Vec<Voice>,
}

impl Mixer {
    pub fn with_capacity(n: usize) -> Self {
        Self {
            voices: Vec::with_capacity(n),
        }
    }

    pub fn play(&mut self, id: usize, samples: Arc<[f32]>, span: Span, volume: f32) {
        self.stop(id);
        let span = span.clamp(samples.len());
        if span.is_empty() {
            return;
        }
        if self.voices.len() >= MAX_VOICES {
            self.voices.remove(0);
        }
        self.voices.push(Voice {
            id,
            samples,
            span,
            pos: span.start,
            volume,
        });
    }

    pub fn stop_all(&mut self) {
        self.voices.clear();
    }

    pub fn set_volume(&mut self, id: usize, volume: f32) {
        for v in self.voices.iter_mut().filter(|v| v.id == id) {
            v.volume = volume;
        }
    }

    pub fn report(&self, playback: &Playback) {
        for (i, slot) in playback.slots.iter().enumerate() {
            let v = self.voices.get(i).map_or(0, |v| {
                let done = (v.pos - v.span.start) as u64;
                let p = (done * 1_000_000) / v.span.len().max(1) as u64;
                ((v.id as u64 + 1) << 32) | p
            });
            slot.store(v, Ordering::Release);
        }
        playback.blocks.fetch_add(1, Ordering::Release);
    }

    pub fn stop(&mut self, id: usize) {
        self.voices.retain(|v| v.id != id);
    }

    pub fn is_playing(&self, id: usize) -> bool {
        self.voices.iter().any(|v| v.id == id)
    }

    /// Adds every playing voice on top of `out` (which already holds the mic signal) and limits
    /// peaks softly above -3 dBFS so mixed sounds do not hard-clip.
    pub fn mix_into(&mut self, out: &mut [f32]) {
        for v in &mut self.voices {
            let n = out.len().min(v.span.end - v.pos);
            let fades =
                v.pos < v.span.start + v.span.fade_in || v.pos + n + v.span.fade_out > v.span.end;
            let src = &v.samples[v.pos..v.pos + n];
            if fades {
                for (k, (o, s)) in out[..n].iter_mut().zip(src).enumerate() {
                    *o += s * v.volume * v.span.gain(v.pos + k);
                }
            } else {
                for (o, s) in out[..n].iter_mut().zip(src) {
                    *o += s * v.volume;
                }
            }
            v.pos += n;
        }
        self.voices.retain(|v| v.pos < v.span.end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixes_and_finishes() {
        let mut m = Mixer::default();
        m.play(1, Arc::from(vec![0.25f32; 4]), Span::full(4), 1.0);
        let mut buf = [0.25f32; 3];
        m.mix_into(&mut buf);
        assert_eq!(buf, [0.5; 3]);
        assert!(m.is_playing(1));
        let mut buf = [0.0f32; 3];
        m.mix_into(&mut buf);
        assert_eq!(buf, [0.25, 0.0, 0.0]);
        assert!(!m.is_playing(1));
    }

    #[test]
    fn reports_progress() {
        let mut m = Mixer::default();
        let p = Playback::default();
        m.play(3, Arc::from(vec![0.0f32; 10]), Span::full(10), 1.0);
        let mut buf = [0.0f32; 5];
        m.mix_into(&mut buf);
        m.report(&p);
        assert_eq!(p.voices().collect::<Vec<_>>(), [(3, 0.5)]);
        m.stop_all();
        m.report(&p);
        assert_eq!(p.voices().count(), 0);
    }

    #[test]
    fn stop_is_immediate() {
        let mut m = Mixer::default();
        m.play(7, Arc::from(vec![0.5f32; 100]), Span::full(100), 1.0);
        m.stop(7);
        let mut buf = [0.0f32; 4];
        m.mix_into(&mut buf);
        assert_eq!(buf, [0.0; 4]);
    }

    #[test]
    fn span_clamps_to_buffer() {
        let s = Span::from_ms(48_000, 48_000, 500, Some(9_000), 10, 2_000);
        assert_eq!(s.start, 24_000);
        assert_eq!(s.end, 48_000);
        assert_eq!(s.fade_in, 480);
        assert_eq!(s.fade_out, 24_000);
        let s = Span::from_ms(100, 1000, 500, Some(200), 0, 0);
        assert!(s.is_empty());
        assert_eq!(Span::from_ms(10, 1000, 0, None, 0, 0), Span::full(10));
    }

    #[test]
    fn fade_is_equal_power_at_edges() {
        let s = Span {
            start: 10,
            end: 30,
            fade_in: 4,
            fade_out: 4,
        };
        assert_eq!(s.gain(10), 0.0);
        assert!((s.gain(12) - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
        assert_eq!(s.gain(14), 1.0);
        assert_eq!(s.gain(20), 1.0);
        assert_eq!(s.gain(29), 0.0);
        assert!(s.gain(27) > s.gain(28));
        assert_eq!(Span::full(5).gain(0), 1.0);
    }

    #[test]
    fn plays_only_the_span() {
        let mut m = Mixer::default();
        let samples: Arc<[f32]> = (0..10).map(|i| i as f32).collect();
        let span = Span {
            start: 3,
            end: 6,
            fade_in: 0,
            fade_out: 0,
        };
        m.play(1, samples, span, 1.0);
        let mut buf = [0.0f32; 5];
        m.mix_into(&mut buf);
        assert_eq!(buf, [3.0, 4.0, 5.0, 0.0, 0.0]);
        assert!(!m.is_playing(1));
    }
}
