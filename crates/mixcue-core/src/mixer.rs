use std::sync::Arc;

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
        self.voices.push(Voice {
            id,
            samples,
            pos: 0,
            volume,
        });
    }

    pub fn stop(&mut self, id: usize) {
        self.voices.retain(|v| v.id != id);
    }

    pub fn is_playing(&self, id: usize) -> bool {
        self.voices.iter().any(|v| v.id == id)
    }

    /// Adds every playing voice on top of `out` (which already holds the mic signal) and clamps to [-1, 1].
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
            *o = o.clamp(-1.0, 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixes_and_finishes() {
        let mut m = Mixer::default();
        m.play(1, Arc::from(vec![0.5f32; 4]), 1.0);
        let mut buf = [0.25f32; 3];
        m.mix_into(&mut buf);
        assert_eq!(buf, [0.75; 3]);
        assert!(m.is_playing(1));
        let mut buf = [0.0f32; 3];
        m.mix_into(&mut buf);
        assert_eq!(buf, [0.5, 0.0, 0.0]);
        assert!(!m.is_playing(1));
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
        assert_eq!(buf, [1.0; 2]);
    }
}
