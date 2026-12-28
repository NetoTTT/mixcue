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

pub struct Voice {
    pub id: usize,
    pub samples: Arc<[f32]>,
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

    pub fn play(&mut self, id: usize, samples: Arc<[f32]>, volume: f32) {
        self.stop(id);
        if self.voices.len() >= MAX_VOICES {
            self.voices.remove(0);
        }
        self.voices.push(Voice {
            id,
            samples,
            pos: 0,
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
                let p = (v.pos as u64 * 1_000_000) / v.samples.len().max(1) as u64;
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
            let n = out.len().min(v.samples.len() - v.pos);
            for (o, s) in out[..n].iter_mut().zip(&v.samples[v.pos..v.pos + n]) {
                *o += s * v.volume;
            }
            v.pos += n;
        }
        self.voices.retain(|v| v.pos < v.samples.len());
        for o in out {
            *o = soft_limit(*o);
        }
    }
}

#[inline]
fn soft_limit(x: f32) -> f32 {
    const KNEE: f32 = std::f32::consts::FRAC_1_SQRT_2;
    let a = x.abs();
    if a <= KNEE {
        x
    } else {
        let over = (a - KNEE) / (1.0 - KNEE);
        (KNEE + (1.0 - KNEE) * over / (1.0 + over)).copysign(x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixes_and_finishes() {
        let mut m = Mixer::default();
        m.play(1, Arc::from(vec![0.25f32; 4]), 1.0);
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
        m.play(3, Arc::from(vec![0.0f32; 10]), 1.0);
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
        m.play(7, Arc::from(vec![0.5f32; 100]), 1.0);
        m.stop(7);
        let mut buf = [0.0f32; 4];
        m.mix_into(&mut buf);
        assert_eq!(buf, [0.0; 4]);
    }

    #[test]
    fn clamps_output() {
        let mut m = Mixer::default();
        m.play(1, Arc::from(vec![0.9f32; 2]), 1.0);
        let mut buf = [0.9f32; 2];
        m.mix_into(&mut buf);
        assert!(buf.iter().all(|s| *s < 1.0 && *s > 0.9));
        let mut small = [0.5f32; 2];
        m.mix_into(&mut small);
        assert_eq!(small, [0.5; 2]);
    }
}
