//! Realtime signal path for the microphone: downmix, windowed-sinc resampling and clock-drift
//! compensation. Nothing here allocates after construction.

use std::f64::consts::PI;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

const TAPS: usize = 64;
const HALF: usize = TAPS / 2;
const PHASES: usize = 256;

/// Band-limited fractional resampler (Blackman-Harris windowed sinc, interpolated polyphase table).
/// The ratio can change on every sample without clicks.
pub struct Resampler {
    table: Box<[f32]>,
    hist: [f32; 2 * TAPS],
    write: usize,
    frac: f64,
    step: f64,
}

fn blackman_harris(x: f64) -> f64 {
    let t = 2.0 * PI * x;
    0.35875 - 0.48829 * t.cos() + 0.14128 * (2.0 * t).cos() - 0.01168 * (3.0 * t).cos()
}

impl Resampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        let cutoff = 0.9 * (out_rate as f64 / in_rate as f64).min(1.0);
        let mut table = vec![0.0f32; (PHASES + 1) * TAPS];
        for p in 0..=PHASES {
            let frac = p as f64 / PHASES as f64;
            let row = &mut table[p * TAPS..(p + 1) * TAPS];
            let mut sum = 0.0;
            let mut coefs = [0.0f64; TAPS];
            for (k, c) in coefs.iter_mut().enumerate() {
                let x = k as f64 - (HALF as f64 - 1.0) - frac;
                let w = blackman_harris((x + HALF as f64) / (2.0 * HALF as f64));
                let a = PI * cutoff * x;
                let sinc = if a.abs() < 1e-12 { 1.0 } else { a.sin() / a };
                *c = cutoff * sinc * w;
                sum += *c;
            }
            for (r, c) in row.iter_mut().zip(coefs) {
                *r = (c / sum) as f32;
            }
        }
        Self {
            table: table.into(),
            hist: [0.0; 2 * TAPS],
            write: 0,
            frac: 0.0,
            step: in_rate as f64 / out_rate as f64,
        }
    }

    pub fn reset(&mut self) {
        self.hist = [0.0; 2 * TAPS];
        self.frac = 0.0;
    }

    pub fn base_step(&self) -> f64 {
        self.step
    }

    fn push(&mut self, s: f32) {
        self.hist[self.write] = s;
        self.hist[self.write + TAPS] = s;
        self.write = (self.write + 1) % TAPS;
    }

    fn value(&self) -> f32 {
        let pos = self.frac * PHASES as f64;
        let p = (pos as usize).min(PHASES - 1);
        let t = (pos - p as f64) as f32;
        let a = &self.table[p * TAPS..(p + 1) * TAPS];
        let b = &self.table[(p + 1) * TAPS..(p + 2) * TAPS];
        let window = &self.hist[self.write..self.write + TAPS];
        let mut acc = 0.0f32;
        for ((x, ca), cb) in window.iter().zip(a).zip(b) {
            acc += x * (ca + (cb - ca) * t);
        }
        acc
    }

    /// Produces one output sample, pulling as many input samples as `step` requires.
    #[inline]
    pub fn next(&mut self, step: f64, mut pull: impl FnMut() -> f32) -> f32 {
        self.frac += step;
        while self.frac >= 1.0 {
            self.frac -= 1.0;
            let s = pull();
            self.push(s);
        }
        self.value()
    }

    /// Offline conversion of a whole clip, used when loading sounds.
    pub fn convert(input: &[f32], in_rate: u32, out_rate: u32) -> Vec<f32> {
        if in_rate == out_rate {
            return input.to_vec();
        }
        let mut rs = Self::new(in_rate, out_rate);
        let step = rs.step;
        let frames = (input.len() as f64 / step).ceil() as usize;
        let mut it = input.iter().copied().chain(std::iter::repeat(0.0));
        for _ in 0..=HALF {
            rs.push(it.next().unwrap_or(0.0));
        }
        rs.frac = 0.0;
        let mut out = Vec::with_capacity(frames);
        for _ in 0..frames {
            out.push(rs.value());
            rs.frac += step;
            while rs.frac >= 1.0 {
                rs.frac -= 1.0;
                rs.push(it.next().unwrap_or(0.0));
            }
        }
        out
    }
}

/// Incremental form of [`Resampler::convert`]: feeding a clip in pieces yields the same samples.
pub struct StreamResampler {
    rs: Resampler,
    primed: usize,
}

impl StreamResampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        Self {
            rs: Resampler::new(in_rate, out_rate),
            primed: 0,
        }
    }

    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        let step = self.rs.step;
        for &s in input {
            if self.primed <= HALF {
                self.rs.push(s);
                self.primed += 1;
                self.rs.frac = 0.0;
                continue;
            }
            while self.rs.frac < 1.0 {
                out.push(self.rs.value());
                self.rs.frac += step;
            }
            self.rs.frac -= 1.0;
            self.rs.push(s);
        }
    }

    pub fn finish(&mut self, out: &mut Vec<f32>) {
        self.push(&[0.0; TAPS], out);
    }
}

/// Folds an interleaved frame to mono. With two or more channels it tracks the level of the
/// first two and uses only the louder one when the other is more than 20 dB below it
/// (common on USB mics that only feed one side), otherwise it averages them.
pub struct Downmix {
    energy: [f32; 2],
    single: Option<usize>,
    weights: [f32; 2],
    ramp: f32,
}

impl Default for Downmix {
    fn default() -> Self {
        Self {
            energy: [0.0; 2],
            single: None,
            weights: [0.5, 0.5],
            ramp: 1.0 / 480.0,
        }
    }
}

const ENTER_SINGLE: f32 = 0.0025;
const LEAVE_SINGLE: f32 = 0.04;

impl Downmix {
    pub fn set_rate(&mut self, rate: u32) {
        self.ramp = 1.0 / (rate as f32 * 0.01).max(1.0);
    }

    pub fn update(&mut self, data: &[f32], channels: usize) {
        if channels < 2 {
            return;
        }
        let mut e = [0.0f32; 2];
        for frame in data.chunks_exact(channels) {
            e[0] += frame[0] * frame[0];
            e[1] += frame[1] * frame[1];
        }
        for (s, v) in self.energy.iter_mut().zip(e) {
            *s += 0.2 * (v - *s);
        }
        let (lo, hi, loud) = if self.energy[0] >= self.energy[1] {
            (self.energy[1], self.energy[0], 0)
        } else {
            (self.energy[0], self.energy[1], 1)
        };
        self.single = match self.single {
            _ if hi <= 1e-9 => self.single,
            Some(_) if lo > hi * LEAVE_SINGLE => None,
            Some(_) => Some(loud),
            None if lo < hi * ENTER_SINGLE => Some(loud),
            None => None,
        };
    }

    /// Mono sample of one frame. With more than two channels the extra ones are
    /// averaged into the pair at the current pair weights.
    #[inline]
    pub fn frame(&mut self, frame: &[f32]) -> f32 {
        if frame.len() < 2 {
            return frame.first().copied().unwrap_or(0.0);
        }
        let want = match self.single {
            Some(0) => [1.0, 0.0],
            Some(_) => [0.0, 1.0],
            None => [0.5, 0.5],
        };
        for (w, t) in self.weights.iter_mut().zip(want) {
            *w += (t - *w).clamp(-self.ramp, self.ramp);
        }
        let pair = frame[0] * self.weights[0] + frame[1] * self.weights[1];
        if frame.len() == 2 {
            return pair;
        }
        let rest = frame[2..].iter().sum::<f32>() / (frame.len() - 2) as f32;
        (pair * 2.0 + rest * (frame.len() - 2) as f32) / frame.len() as f32
    }
}

/// Glitch counters shared with the UI.
#[derive(Default)]
pub struct Stats {
    pub underruns: AtomicU32,
    pub overflows: AtomicU32,
    pub dropped: AtomicU32,
    pub stream_errors: AtomicU32,
}

impl Stats {
    fn bump(c: &AtomicU32) {
        c.fetch_add(1, Ordering::Relaxed);
    }
}

const KP: f64 = 5e-3;
const KI: f64 = 3e-4;
const MAX_ADJUST: f64 = 5e-3;

/// Consumer side of the mic ring: keeps the ring near a target fill by nudging the resampling
/// ratio (PI control on a smoothed fill level) instead of dropping samples. Underruns and stalls
/// fade out and back in rather than cutting.
pub struct MicPath {
    rs: Resampler,
    out_rate: f64,
    base_target: f64,
    target: f64,
    fill: f64,
    integral: f64,
    adjust: f64,
    primed: bool,
    skip: bool,
    stable: f64,
    gain: f32,
    gain_step: f32,
    volume: f32,
    volume_k: f32,
    last: f32,
    stats: Arc<Stats>,
}

impl MicPath {
    pub fn new(in_rate: u32, out_rate: u32, stats: Arc<Stats>) -> Self {
        let target = in_rate as f64 * 0.02;
        Self {
            rs: Resampler::new(in_rate, out_rate),
            out_rate: out_rate as f64,
            base_target: target,
            target,
            fill: target,
            integral: 0.0,
            adjust: 0.0,
            primed: false,
            skip: false,
            stable: 0.0,
            gain: 0.0,
            gain_step: 1.0 / (out_rate as f32 * 0.005),
            volume: f32::NAN,
            volume_k: 1.0 - (-1.0 / (out_rate as f32 * 0.01)).exp(),
            last: 0.0,
            stats,
        }
    }

    /// Ring capacity that never fills up in normal operation.
    pub fn ring_capacity(in_rate: u32) -> usize {
        in_rate as usize
    }

    pub fn target(&self) -> f64 {
        self.target
    }

    pub fn smoothed_fill(&self) -> f64 {
        self.fill
    }

    pub fn ratio_adjust(&self) -> f64 {
        self.adjust
    }

    fn control(&mut self, fill: f64, frames: usize) {
        let dt = frames as f64 / self.out_rate;
        self.fill += (dt / 1.0).min(1.0) * (fill - self.fill);
        let err = (self.fill - self.target) / self.target;
        self.stable += dt;
        if self.stable > 10.0 && self.target > self.base_target {
            self.target = (self.target * (1.0 - 0.02 * dt)).max(self.base_target);
        }
        self.integral = (self.integral + err * dt).clamp(-MAX_ADJUST / KI, MAX_ADJUST / KI);
        self.adjust = (KP * err + KI * self.integral).clamp(-MAX_ADJUST, MAX_ADJUST);
    }

    pub fn process(&mut self, rx: &mut rtrb::Consumer<f32>, out: &mut [f32], volume: f32) {
        let fill = rx.slots() as f64;
        if !self.primed && fill >= self.target {
            self.primed = true;
            self.fill = fill;
            self.integral = 0.0;
            self.adjust = 0.0;
        }
        if self.primed {
            if fill > self.target * 4.0 && !self.skip {
                self.skip = true;
                Stats::bump(&self.stats.overflows);
            }
            self.control(fill, out.len());
        }
        let volume = if volume.is_finite() { volume } else { 0.0 };
        if !self.volume.is_finite() {
            self.volume = volume;
        }
        if !self.rs.frac.is_finite() {
            self.rs.reset();
        }
        let step = self.rs.base_step() * (1.0 + self.adjust);
        for o in out.iter_mut() {
            self.volume += self.volume_k * (volume - self.volume);
            let want = if self.primed && !self.skip { 1.0 } else { 0.0 };
            if self.gain < want {
                self.gain = (self.gain + self.gain_step).min(1.0);
            } else if self.gain > want {
                self.gain = (self.gain - self.gain_step).max(0.0);
            }
            if self.skip && self.gain == 0.0 {
                let excess = rx.slots().saturating_sub(self.target as usize);
                if let Ok(chunk) = rx.read_chunk(excess) {
                    chunk.commit_all();
                }
                self.stats
                    .dropped
                    .fetch_add(excess as u32, Ordering::Relaxed);
                self.fill = self.target;
                self.integral = 0.0;
                self.adjust = 0.0;
                self.skip = false;
            }
            if !self.primed && self.gain == 0.0 {
                *o = 0.0;
                continue;
            }
            let (primed, last) = (&mut self.primed, &mut self.last);
            let sane = |s: f32| if s.is_finite() { s } else { 0.0 };
            let mut starved = false;
            let s = self.rs.next(step, || {
                if *primed {
                    match rx.pop() {
                        Ok(s) => {
                            let s = sane(s);
                            *last = s;
                            return s;
                        }
                        Err(_) => {
                            *primed = false;
                            starved = true;
                        }
                    }
                }
                *last *= 0.995;
                *last
            });
            if starved {
                Stats::bump(&self.stats.underruns);
                self.target = (self.target * 1.25).min(self.base_target * 4.0);
                self.stable = 0.0;
            }
            let v = s * self.gain * self.volume;
            *o = if v.is_finite() {
                v
            } else {
                self.rs.reset();
                self.last = 0.0;
                0.0
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_resampler_matches_offline_conversion() {
        let input: Vec<f32> = (0..5000).map(|i| (i as f32 * 0.037).sin()).collect();
        for (a, b) in [(44100, 48000), (48000, 8000), (22050, 48000)] {
            let whole = Resampler::convert(&input, a, b);
            let mut rs = StreamResampler::new(a, b);
            let mut out = Vec::new();
            for chunk in input.chunks(333) {
                rs.push(chunk, &mut out);
            }
            rs.finish(&mut out);
            assert!(out.len() >= whole.len(), "{a}->{b}");
            for (x, y) in out.iter().zip(&whole) {
                assert!((x - y).abs() < 1e-6, "{a}->{b}");
            }
        }
    }

    struct Lcg(u64);
    impl Lcg {
        fn range(&mut self, lo: usize, hi: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            lo + ((self.0 >> 33) as usize % (hi - lo + 1))
        }
    }

    struct Run {
        out: Vec<f32>,
        stats: Arc<Stats>,
        fills: Vec<f64>,
        target: f64,
    }

    fn simulate(in_rate: u32, out_rate: u32, ppm: f64, secs: f64, freq: f64) -> Run {
        let stats = Arc::new(Stats::default());
        let mut path = MicPath::new(in_rate, out_rate, stats.clone());
        let (mut tx, mut rx) = rtrb::RingBuffer::<f32>::new(MicPath::ring_capacity(in_rate));
        let mut rng = Lcg(7);
        let in_chunk = (in_rate / 100) as usize;
        let real_in = in_rate as f64 * (1.0 + ppm * 1e-6);
        let (mut produced, mut consumed_time) = (0usize, 0.0f64);
        let total = (secs * out_rate as f64) as usize;
        let mut out = Vec::with_capacity(total);
        let mut fills = Vec::new();
        let mut buf = vec![0.0f32; 2048];
        while out.len() < total {
            let frames = rng.range(out_rate as usize / 120, out_rate as usize / 80);
            consumed_time += frames as f64 / out_rate as f64;
            while (produced + in_chunk) as f64 <= consumed_time * real_in {
                for i in 0..in_chunk {
                    let t = (produced + i) as f64 / in_rate as f64;
                    let _ = tx.push((0.5 * (2.0 * PI * freq * t).sin()) as f32);
                }
                produced += in_chunk;
            }
            path.process(&mut rx, &mut buf[..frames], 1.0);
            out.extend_from_slice(&buf[..frames]);
            fills.push(path.smoothed_fill());
        }
        Run {
            out,
            stats,
            fills,
            target: path.target(),
        }
    }

    fn solve(mut m: [[f64; 6]; 5]) -> [f64; 5] {
        for c in 0..5 {
            let p = (c..5)
                .max_by(|&a, &b| m[a][c].abs().total_cmp(&m[b][c].abs()))
                .unwrap();
            m.swap(c, p);
            for r in 0..5 {
                if r != c {
                    let f = m[r][c] / m[c][c];
                    for k in c..6 {
                        m[r][k] -= f * m[c][k];
                    }
                }
            }
        }
        std::array::from_fn(|i| m[i][5] / m[i][i])
    }

    /// Residual-to-signal ratio in dB after a per-block least-squares sine fit
    /// that allows a small frequency offset.
    fn residual_db(x: &[f32], freq: f64, rate: f64) -> f64 {
        let (mut res, mut sig) = (0.0, 0.0);
        for block in x.as_chunks::<512>().0 {
            let basis = |i: usize| {
                let t = i as f64 - 256.0;
                let w = 2.0 * PI * freq * t / rate;
                [
                    w.sin(),
                    w.cos(),
                    t * w.sin() / 256.0,
                    t * w.cos() / 256.0,
                    1.0,
                ]
            };
            let mut m = [[0.0f64; 6]; 5];
            for (i, &y) in block.iter().enumerate() {
                let b = basis(i);
                for r in 0..5 {
                    for c in 0..5 {
                        m[r][c] += b[r] * b[c];
                    }
                    m[r][5] += b[r] * y as f64;
                }
            }
            let k = solve(m);
            for (i, &y) in block.iter().enumerate() {
                let b = basis(i);
                let fit: f64 = (0..5).map(|j| k[j] * b[j]).sum();
                res += (y as f64 - fit).powi(2);
                sig += fit * fit;
            }
        }
        10.0 * (res / sig).log10()
    }

    fn max_second_diff(x: &[f32]) -> f32 {
        x.windows(3)
            .map(|w| (w[2] - 2.0 * w[1] + w[0]).abs())
            .fold(0.0, f32::max)
    }

    #[test]
    fn resampler_is_clean_44k_to_48k() {
        let r = simulate(44100, 48000, 0.0, 6.0, 1000.0);
        let tail = &r.out[48000..];
        let db = residual_db(tail, 1000.0, 48000.0);
        assert!(db < -70.0, "residual {db} dB");
        let bound = 0.5 * (2.0 * PI * 1000.0 / 48000.0).powi(2) as f32 * 1.2;
        assert!(max_second_diff(tail) < bound);
        assert_eq!(r.stats.underruns.load(Ordering::Relaxed), 0);
        assert_eq!(r.stats.overflows.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn drift_is_absorbed_without_drops() {
        for ppm in [-500.0, 500.0] {
            let r = simulate(48000, 48000, ppm, 60.0, 440.0);
            assert_eq!(r.stats.underruns.load(Ordering::Relaxed), 0, "{ppm}");
            assert_eq!(r.stats.overflows.load(Ordering::Relaxed), 0, "{ppm}");
            let settled = &r.fills[r.fills.len() * 3 / 4..];
            for f in settled {
                assert!((f / r.target - 1.0).abs() < 0.2, "{ppm}: fill {f}");
            }
            let tail = &r.out[r.out.len() / 2..];
            let db = residual_db(tail, 440.0 * (1.0 + ppm * 1e-6), 48000.0);
            assert!(db < -60.0, "{ppm}: residual {db} dB");
            let bound = 0.5 * (2.0 * PI * 440.0 / 48000.0).powi(2) as f32 * 1.2;
            assert!(max_second_diff(tail) < bound, "{ppm}");
        }
    }

    #[test]
    fn rejects_aliasing_when_downsampling() {
        let rate = 48000;
        let input: Vec<f32> = (0..rate)
            .map(|i| (0.5 * (2.0 * PI * 23000.0 * i as f64 / rate as f64).sin()) as f32)
            .collect();
        let out = Resampler::convert(&input, rate, 44100);
        let rms = (out[1000..40000].iter().map(|s| s * s).sum::<f32>() / 39000.0).sqrt();
        let db = 20.0 * (rms / 0.354).log10();
        assert!(db < -60.0, "alias {db} dB");
    }

    #[test]
    fn underrun_fades_instead_of_cutting() {
        let stats = Arc::new(Stats::default());
        let mut path = MicPath::new(48000, 48000, stats.clone());
        let (mut tx, mut rx) = rtrb::RingBuffer::<f32>::new(48000);
        for _ in 0..2000 {
            let _ = tx.push(0.5);
        }
        let mut out = vec![0.0f32; 4000];
        path.process(&mut rx, &mut out, 1.0);
        assert!(stats.underruns.load(Ordering::Relaxed) >= 1);
        let max_jump = out[500..]
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        assert!(max_jump < 0.01, "jump {max_jump}");
        assert_eq!(*out.last().unwrap(), 0.0);
    }

    #[test]
    fn downmix_ignores_dead_channel() {
        let mut d = Downmix::default();
        let data: Vec<f32> = (0..960)
            .map(|i| if i % 2 == 0 { 0.4 } else { 0.0 })
            .collect();
        for _ in 0..20 {
            d.update(&data, 2);
        }
        let mut last = 0.0;
        for _ in 0..1000 {
            last = d.frame(&[0.4, 0.0]);
        }
        assert!((last - 0.4).abs() < 1e-6);
        let mut d = Downmix::default();
        let data = [0.4f32, 0.2].repeat(480);
        d.update(&data, 2);
        assert!((d.frame(&[0.4, 0.2]) - 0.3).abs() < 1e-6);
    }

    #[test]
    fn downmix_switch_is_smooth_and_hysteretic() {
        let mut d = Downmix::default();
        let loud: Vec<f32> = (0..960)
            .map(|i| if i % 2 == 0 { 0.4 } else { 0.0 })
            .collect();
        for _ in 0..20 {
            d.update(&loud, 2);
        }
        for _ in 0..1000 {
            d.frame(&[0.4, 0.0]);
        }
        let edge: Vec<f32> = (0..960)
            .map(|i| if i % 2 == 0 { 0.4 } else { 0.04 })
            .collect();
        let mut prev = d.frame(&[0.4, 0.04]);
        let mut max_jump = 0.0f32;
        for _ in 0..50 {
            d.update(&edge, 2);
            for _ in 0..480 {
                let v = d.frame(&[0.4, 0.04]);
                max_jump = max_jump.max((v - prev).abs());
                prev = v;
            }
        }
        assert!(max_jump < 0.01, "jump {max_jump}");
        assert!(
            (prev - 0.4).abs() < 1e-6,
            "left single mode at -20 dB: {prev}"
        );
    }

    #[test]
    fn mic_path_survives_nan_and_restarts_after_stall() {
        let stats = Arc::new(Stats::default());
        let mut path = MicPath::new(48000, 48000, stats);
        let (mut tx, mut rx) = rtrb::RingBuffer::<f32>::new(48000);
        let mut out = vec![0.0f32; 480];
        for i in 0..400 {
            for k in 0..480 {
                let v = if i == 50 && k < 10 { f32::NAN } else { 0.25 };
                let _ = tx.push(v);
            }
            path.process(&mut rx, &mut out, 1.0);
            assert!(out.iter().all(|s| s.is_finite()));
        }
        assert!((out[479] - 0.25).abs() < 0.01, "level {}", out[479]);
        for _ in 0..300 {
            path.process(&mut rx, &mut out, 1.0);
        }
        assert_eq!(out[479], 0.0);
        for i in 0..300 {
            for _ in 0..480 {
                let _ = tx.push(0.25);
            }
            let volume = if i % 2 == 0 { f32::NAN } else { 1.0 };
            path.process(&mut rx, &mut out, volume);
        }
        assert!(out.iter().all(|s| s.is_finite()));
        assert!(out[479].abs() > 0.1, "level {}", out[479]);
    }

    #[test]
    fn jitter_target_decays_back() {
        let stats = Arc::new(Stats::default());
        let mut path = MicPath::new(48000, 48000, stats);
        let base = path.target();
        path.target = base * 4.0;
        let (mut tx, mut rx) = rtrb::RingBuffer::<f32>::new(48000);
        let mut out = vec![0.0f32; 480];
        for _ in 0..6000 {
            for _ in 0..480 {
                let _ = tx.push(0.1);
            }
            path.process(&mut rx, &mut out, 1.0);
        }
        assert!(path.target() < base * 1.5, "target {}", path.target());
    }
}
