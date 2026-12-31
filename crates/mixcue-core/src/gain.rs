//! Mic gain staging: manual gain in dB, speech AGC, output peak limiter and a quiet-mic detector.
//! The realtime parts do not allocate.

pub const MIN_DB: f32 = -60.0;
pub const MAX_DB: f32 = 24.0;

pub fn db_to_lin(db: f32) -> f32 {
    if db <= MIN_DB {
        0.0
    } else {
        10f32.powf(db / 20.0)
    }
}

pub fn lin_to_db(lin: f32) -> f32 {
    if lin <= 0.0 {
        f32::NEG_INFINITY
    } else {
        20.0 * lin.log10()
    }
}

/// Slider position in 0..=1 to gain in dB; 0 is mute.
pub fn slider_to_db(pos: f32) -> f32 {
    MIN_DB + pos.clamp(0.0, 1.0) * (MAX_DB - MIN_DB)
}

pub fn db_to_slider(db: f32) -> f32 {
    ((db - MIN_DB) / (MAX_DB - MIN_DB)).clamp(0.0, 1.0)
}

pub fn db_label(db: f32) -> String {
    if db <= MIN_DB {
        "-∞ dB".into()
    } else {
        let r = db.round();
        if r > 0.0 {
            format!("+{r} dB")
        } else {
            format!("{} dB", r + 0.0)
        }
    }
}

fn coef(rate: f32, secs: f32) -> f32 {
    1.0 - (-1.0 / (rate * secs)).exp()
}

/// Speech AGC: a fast-rise/slow-fall RMS envelope drives a gain that drops fast when the voice
/// gets loud and rises slowly when it is quiet. Boost only happens while the level is above an
/// absolute gate and well above a tracked noise floor, after a short hold, so silence and steady
/// room noise are not pumped up.
pub struct Agc {
    target_db: f32,
    max_db: f32,
    min_db: f32,
    gate_db: f32,
    floor_db: f32,
    floor_rise: f32,
    floor_margin: f32,
    hold: u32,
    hold_blocks: u32,
    env: f32,
    env_rise: f32,
    env_fall: f32,
    gain_db: f32,
    boost: f32,
    cut: f32,
    gain: f32,
    gain_target: f32,
    smooth: f32,
    count: usize,
    block: usize,
    acc: f32,
}

impl Agc {
    pub fn new(rate: u32) -> Self {
        let block = (rate as usize / 100).max(1);
        let blocks = rate as f32 / block as f32;
        Self {
            target_db: -18.0,
            max_db: 24.0,
            min_db: -12.0,
            gate_db: -65.0,
            floor_db: 0.0,
            floor_rise: 3.0 / blocks,
            floor_margin: 12.0,
            hold: 0,
            hold_blocks: (blocks * 0.08) as u32,
            env: 0.0,
            env_rise: coef(blocks, 0.02),
            env_fall: coef(blocks, 0.3),
            gain_db: 0.0,
            boost: coef(blocks, 1.0),
            cut: coef(blocks, 0.03),
            gain: 1.0,
            gain_target: 1.0,
            smooth: coef(rate as f32, 0.002),
            count: 0,
            block,
            acc: 0.0,
        }
    }

    pub fn gain_db(&self) -> f32 {
        self.gain_db
    }

    pub fn reset(&mut self) {
        self.env = 0.0;
        self.gain_db = 0.0;
        self.gain = 1.0;
        self.gain_target = 1.0;
        self.floor_db = 0.0;
        self.hold = 0;
        self.count = 0;
        self.acc = 0.0;
    }

    fn update(&mut self, ms: f32) {
        let ms = if ms.is_finite() { ms.max(0.0) } else { 0.0 };
        let k = if ms > self.env {
            self.env_rise
        } else {
            self.env_fall
        };
        self.env += k * (ms - self.env);
        if self.env < 1e-15 {
            self.env = 0.0;
        }
        let block_db = 10.0 * ms.max(1e-12).log10();
        if block_db < self.floor_db {
            self.floor_db = block_db.max(-100.0);
        } else {
            self.floor_db = (self.floor_db + self.floor_rise).min(0.0);
        }
        let level = 10.0 * self.env.max(1e-12).log10();
        let speech = block_db >= self.gate_db && block_db >= self.floor_db + self.floor_margin;
        self.hold = if speech { self.hold + 1 } else { 0 };
        let want = (self.target_db - level).clamp(self.min_db, self.max_db);
        if want < self.gain_db {
            self.gain_db += self.cut * (want - self.gain_db);
        } else if self.hold >= self.hold_blocks {
            self.gain_db += self.boost * (want - self.gain_db);
        }
        self.gain_target = 10f32.powf(self.gain_db / 20.0);
        if !(self.env.is_finite() && self.gain_db.is_finite() && self.floor_db.is_finite()) {
            self.reset();
        }
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        for s in buf {
            self.acc += *s * *s;
            self.count += 1;
            if self.count == self.block {
                self.update(self.acc / self.block as f32);
                self.acc = 0.0;
                self.count = 0;
            }
            self.gain += (self.gain_target - self.gain) * self.smooth;
            if !self.gain.is_finite() {
                self.reset();
            }
            *s *= self.gain;
        }
    }
}

/// Peak limiter without lookahead: instant attack, exponential release and a soft knee that
/// reaches the ceiling exactly, so output peaks never exceed it.
pub struct Limiter {
    ceiling_db: f32,
    knee_db: f32,
    knee_start: f32,
    env: f32,
    release: f32,
}

impl Limiter {
    pub fn new(rate: u32) -> Self {
        let ceiling_db = -1.0;
        let knee_db = 6.0;
        Self {
            ceiling_db,
            knee_db,
            knee_start: db_to_lin(ceiling_db - knee_db / 2.0),
            env: 0.0,
            release: coef(rate as f32, 0.1),
        }
    }

    pub fn ceiling(&self) -> f32 {
        db_to_lin(self.ceiling_db)
    }

    fn gain_for(&self, env: f32) -> f32 {
        let l = lin_to_db(env);
        let start = self.ceiling_db - self.knee_db / 2.0;
        let out = if l >= self.ceiling_db + self.knee_db / 2.0 {
            self.ceiling_db
        } else {
            let x = l - start;
            l - x * x / (2.0 * self.knee_db)
        };
        db_to_lin(out - l)
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        for s in buf {
            if !s.is_finite() {
                *s = 0.0;
            }
            if !self.env.is_finite() {
                self.env = 0.0;
            }
            let a = s.abs();
            if a > self.env {
                self.env = a;
            } else {
                self.env += self.release * (a - self.env);
                if self.env < 1e-15 {
                    self.env = 0.0;
                }
            }
            if self.env > self.knee_start {
                *s *= self.gain_for(self.env);
            }
        }
    }
}

const QUIET: f32 = 0.0178;
const ACTIVE: f32 = 0.001;

/// Flags a mic whose peaks stay below about -35 dBFS: after 10 s of activity, or 20 s overall
/// once some activity was seen. Fires at most once.
#[derive(Default)]
pub struct QuietWatch {
    active: f32,
    total: f32,
    fired: bool,
}

impl QuietWatch {
    pub fn reset(&mut self) {
        self.active = 0.0;
        self.total = 0.0;
    }

    pub fn update(&mut self, peak: f32, dt: f32, watching: bool) -> bool {
        if self.fired || !watching || peak >= QUIET {
            self.reset();
            return false;
        }
        self.total += dt;
        if peak > ACTIVE {
            self.active += dt;
        }
        if self.active >= 10.0 || (self.active >= 1.0 && self.total >= 20.0) {
            self.fired = true;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    fn rms_db(x: &[f32]) -> f32 {
        lin_to_db((x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt())
    }

    #[test]
    fn gain_conversion() {
        assert_eq!(db_to_lin(0.0), 1.0);
        assert!((db_to_lin(6.0) - 1.9953).abs() < 1e-3);
        assert!((db_to_lin(-20.0) - 0.1).abs() < 1e-6);
        assert_eq!(db_to_lin(MIN_DB), 0.0);
        assert!((lin_to_db(0.5) + 6.0206).abs() < 1e-3);
        assert_eq!(slider_to_db(0.0), MIN_DB);
        assert_eq!(slider_to_db(1.0), MAX_DB);
        assert!((slider_to_db(db_to_slider(0.0))).abs() < 1e-4);
        assert_eq!(db_label(0.0), "0 dB");
        assert_eq!(db_label(-0.3), "0 dB");
        assert_eq!(db_label(12.0), "+12 dB");
        assert_eq!(db_label(MIN_DB), "-∞ dB");
    }

    #[test]
    fn agc_raises_quiet_sine_to_target() {
        let rate = 48000;
        let mut agc = Agc::new(rate);
        let amp = db_to_lin(-40.0) * std::f32::consts::SQRT_2;
        let mut out = Vec::new();
        let mut buf = [0.0f32; 480];
        let mut n = 0usize;
        for _ in 0..500 {
            let on = (n / 480) % 60 < 45;
            for b in buf.iter_mut() {
                let a = if on { amp } else { amp * 0.003 };
                *b = a * (2.0 * PI * 300.0 * n as f32 / rate as f32).sin();
                n += 1;
            }
            agc.process(&mut buf);
            if on {
                out.extend_from_slice(&buf);
            }
        }
        let tail = rms_db(&out[out.len() - 9600..]);
        assert!((tail + 18.0).abs() < 2.0, "tail {tail} dB");
    }

    #[test]
    fn agc_does_not_boost_noise_floor_or_silence() {
        let rate = 48000;
        let mut agc = Agc::new(rate);
        let mut seed = 1u32;
        let amp = db_to_lin(-65.0) * 1.7;
        let mut buf = [0.0f32; 480];
        for _ in 0..1000 {
            for b in buf.iter_mut() {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                *b = amp * ((seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0);
            }
            agc.process(&mut buf);
        }
        assert!(agc.gain_db().abs() < 0.5, "noise gain {}", agc.gain_db());
        let mut silent = [0.0f32; 480];
        for _ in 0..500 {
            agc.process(&mut silent);
        }
        assert!(agc.gain_db().abs() < 0.5, "silence gain {}", agc.gain_db());
    }

    #[test]
    fn agc_cuts_loud_voice_fast() {
        let rate = 48000;
        let mut agc = Agc::new(rate);
        let mut buf: Vec<f32> = (0..4800)
            .map(|i| 0.9 * (2.0 * PI * 300.0 * i as f32 / rate as f32).sin())
            .collect();
        agc.process(&mut buf);
        assert!(agc.gain_db() < -6.0, "gain {}", agc.gain_db());
    }

    #[test]
    fn limiter_keeps_peaks_under_ceiling() {
        let rate = 48000;
        let mut lim = Limiter::new(rate);
        let ceiling = lim.ceiling();
        let mut buf: Vec<f32> = (0..48000)
            .map(|i| {
                let t = i as f32 / rate as f32;
                let amp = if i % 9000 < 300 { 3.0 } else { 0.7 };
                amp * (2.0 * PI * 220.0 * t).sin()
            })
            .collect();
        lim.process(&mut buf);
        let peak = buf.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak <= ceiling + 1e-5, "peak {peak}");
        let mut quiet = [0.25f32; 64];
        let mut lim = Limiter::new(rate);
        lim.process(&mut quiet);
        assert_eq!(quiet, [0.25; 64]);
    }

    #[test]
    fn quiet_watch_fires_once() {
        let mut w = QuietWatch::default();
        let mut fired = 0;
        for _ in 0..200 {
            if w.update(0.005, 0.25, true) {
                fired += 1;
            }
        }
        assert_eq!(fired, 1);
        let mut w = QuietWatch::default();
        for _ in 0..200 {
            assert!(!w.update(0.005, 0.25, false));
            assert!(!w.update(0.1, 0.25, true));
        }
    }

    #[test]
    fn agc_does_not_pump_room_noise() {
        let rate = 48000;
        let mut agc = Agc::new(rate);
        let mut seed = 7u32;
        let amp = db_to_lin(-48.0) * 1.7;
        let mut buf = [0.0f32; 480];
        for _ in 0..1500 {
            for b in buf.iter_mut() {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                *b = amp * ((seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0);
            }
            agc.process(&mut buf);
        }
        assert!(agc.gain_db() < 6.0, "room noise gain {}", agc.gain_db());
    }

    #[test]
    fn limiter_curve_is_continuous_and_monotonic() {
        let lim = Limiter::new(48000);
        let mut db = -12.0f32;
        let mut prev = db_to_lin(db) * lim.gain_for(db_to_lin(db));
        while db < 6.0 {
            let x = db_to_lin(db);
            let y = x * lim.gain_for(x);
            assert!(y >= prev - 1e-6, "not monotonic at {db}");
            assert!(y <= lim.ceiling() + 1e-5, "over ceiling at {db}");
            assert!(y - prev < 0.01, "jump at {db}");
            prev = y;
            db += 0.01;
        }
    }

    #[test]
    fn agc_recovers_from_non_finite_input() {
        let rate = 48000;
        let mut agc = Agc::new(rate);
        let mut bad = [f32::NAN, f32::INFINITY, 0.1, f32::NEG_INFINITY];
        agc.process(&mut bad);
        let mut buf = [0.0f32; 480];
        for _ in 0..10 {
            agc.process(&mut buf);
        }
        assert!(agc.gain_db().is_finite());
        let mut tone: Vec<f32> = (0..4800)
            .map(|i| 0.1 * (2.0 * PI * 300.0 * i as f32 / rate as f32).sin())
            .collect();
        agc.process(&mut tone);
        assert!(tone.iter().all(|s| s.is_finite()));
        assert!(rms_db(&tone[2400..]) > -40.0);
    }

    #[test]
    fn agc_gate_reopens_after_long_silence() {
        let rate = 48000;
        let mut agc = Agc::new(rate);
        let mut silent = [0.0f32; 480];
        for _ in 0..30000 {
            agc.process(&mut silent);
        }
        assert!(agc.floor_db <= 0.0 && agc.floor_db.is_finite());
        let amp = db_to_lin(-40.0) * std::f32::consts::SQRT_2;
        let mut n = 0usize;
        let mut buf = [0.0f32; 480];
        for _ in 0..600 {
            for b in buf.iter_mut() {
                *b = amp * (2.0 * PI * 300.0 * n as f32 / rate as f32).sin();
                n += 1;
            }
            agc.process(&mut buf);
        }
        assert!(agc.gain_db() > 6.0, "gain {}", agc.gain_db());
        let mut loud = [0.5f32; 4800];
        for _ in 0..200 {
            agc.process(&mut loud);
        }
        for _ in 0..30000 {
            agc.process(&mut silent);
        }
        assert!(agc.floor_db <= 0.0);
    }

    #[test]
    fn limiter_recovers_from_non_finite_input() {
        let mut lim = Limiter::new(48000);
        let mut bad = [f32::NAN, f32::INFINITY, 0.2];
        lim.process(&mut bad);
        assert!(bad.iter().all(|s| s.is_finite()));
        let mut buf = [0.25f32; 48000];
        lim.process(&mut buf);
        assert!(buf.iter().all(|s| s.is_finite()));
        assert!((buf[47999] - 0.25).abs() < 1e-3);
    }

    #[test]
    fn quiet_watch_ignores_silence() {
        let mut w = QuietWatch::default();
        for _ in 0..400 {
            assert!(!w.update(0.0005, 0.25, true));
        }
    }
}
