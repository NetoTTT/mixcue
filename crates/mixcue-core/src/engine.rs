//! Audio graph: real mic -> mono ring buffer -> (drift-compensated resample, gain and AGC, mix
//! sounds, limit, upmix) -> virtual mic sink. Both callbacks are allocation-free; the UI talks to the output callback
//! through a command queue and reads levels, glitch counters and playback state from atomics.

use crate::dsp::{Downmix, MicPath, Stats};
use crate::gain::{Agc, Limiter};
use crate::mixer::{Mixer, Playback, Span, MAX_VOICES};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, StreamConfig, SupportedStreamConfig};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub enum Command {
    Play {
        id: usize,
        samples: Arc<[f32]>,
        span: Span,
        volume: f32,
    },
    PlayStream {
        id: usize,
        stream: crate::stream::Stream,
        span: Span,
        volume: f32,
    },
    Stop(usize),
    StopAll,
    SoundVolume {
        id: usize,
        volume: f32,
    },
    MicGain(f32),
    AutoGain(bool),
    Monitor(Option<rtrb::Producer<f32>>),
    MonitorMix {
        mic: bool,
        sounds: bool,
    },
}

#[derive(Debug)]
pub enum EngineError {
    NoInput,
    NoOutput(String),
    Stream(String),
    Decode(crate::decode::DecodeError),
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::NoInput => write!(f, "no microphone found"),
            Self::NoOutput(n) => write!(f, "output device not found: {n}"),
            Self::Stream(e) => write!(f, "{e}"),
            Self::Decode(e) => write!(f, "{e}"),
        }
    }
}

macro_rules! by_format {
    ($fmt:expr, $build:ident, $($args:expr),*) => {
        match $fmt {
            SampleFormat::F32 => $build::<f32>($($args),*),
            SampleFormat::F64 => $build::<f64>($($args),*),
            SampleFormat::I16 => $build::<i16>($($args),*),
            SampleFormat::I32 => $build::<i32>($($args),*),
            SampleFormat::I8 => $build::<i8>($($args),*),
            SampleFormat::U16 => $build::<u16>($($args),*),
            SampleFormat::U8 => $build::<u8>($($args),*),
            f => Err(EngineError::Stream(format!("unsupported sample format {f}"))),
        }
    };
}

pub struct Engine {
    _input: cpal::Stream,
    _output: cpal::Stream,
    commands: rtrb::Producer<Command>,
    retired: rtrb::Consumer<rtrb::Producer<f32>>,
    monitor: Option<cpal::Stream>,
    pub input_name: String,
    pub input_rate: u32,
    pub output_rate: u32,
    pub stats: Arc<Stats>,
    pub playback: Arc<Playback>,
    heartbeat: Arc<AtomicU64>,
    errors_seen: u32,
    mic_watch: Progress,
    out_watch: Progress,
    jammed: bool,
}

const STALL: Duration = Duration::from_secs(2);
const OUTPUT_STALL: Duration = Duration::from_millis(1500);

/// Wait before the next rebuild after `n` rebuilds in a row.
pub fn rebuild_delay(n: u32) -> Duration {
    Duration::from_secs(1u64 << n.min(5)).min(Duration::from_secs(30))
}

/// Tracks a counter that should keep moving and reports when it has stood still too long.
#[derive(Clone, Copy, Debug)]
pub struct Progress {
    last: u64,
    since: Instant,
}

impl Progress {
    pub fn new(now: Instant) -> Self {
        Self {
            last: 0,
            since: now,
        }
    }

    pub fn stale(&mut self, value: u64, now: Instant, limit: Duration) -> bool {
        if value != self.last {
            self.last = value;
            self.since = now;
        }
        now.duration_since(self.since) >= limit
    }
}

impl Engine {
    /// True when a stream reported an error, the mic or the output stopped running for a
    /// while, or the command queue jammed, meaning the engine has to be rebuilt.
    pub fn stalled(&mut self) -> bool {
        let errors = self.stats.stream_errors.load(Ordering::Relaxed);
        let beat = self.heartbeat.load(Ordering::Relaxed);
        let blocks = self.playback.blocks.load(Ordering::Acquire);
        let now = Instant::now();
        let mic = self.mic_watch.stale(beat, now, STALL);
        let out = self.out_watch.stale(blocks, now, OUTPUT_STALL);
        if errors != self.errors_seen {
            self.errors_seen = errors;
            return true;
        }
        self.jammed || mic || out
    }

    pub fn set_monitor_mix(&mut self, mic: bool, sounds: bool) {
        self.send(Command::MonitorMix { mic, sounds });
    }

    /// False when the audio thread is not taking commands; the engine then reports stalled.
    pub fn send(&mut self, cmd: Command) -> bool {
        self.try_send(cmd).is_ok()
    }

    pub fn try_send(&mut self, cmd: Command) -> Result<(), Command> {
        let r = self
            .commands
            .push(cmd)
            .map_err(|rtrb::PushError::Full(c)| c);
        self.jammed |= r.is_err();
        r
    }

    /// Plays the mic, the sounds, or both on `device` (name prefix, None for the default output).
    pub fn start_monitor(
        &mut self,
        device: Option<&str>,
        mic: bool,
        sounds: bool,
    ) -> Result<(), EngineError> {
        self.stop_monitor();
        let host = cpal::default_host();
        let dev = match device {
            Some(p) => find_output(&host, p).ok_or_else(|| EngineError::NoOutput(p.into()))?,
            None => host
                .default_output_device()
                .ok_or_else(|| EngineError::NoOutput("default".into()))?,
        };
        let def = dev.default_output_config().map_err(stream_err)?;
        let sup = choose_config(&dev, def, Some(self.output_rate), false);
        let cfg = stream_config(&sup);
        let (tx, rx) = rtrb::RingBuffer::<f32>::new(MicPath::ring_capacity(self.output_rate));
        let ctx = MonitorCtx::new(rx, self.output_rate, cfg.sample_rate, cfg.channels as usize);
        let stream = by_format!(
            sup.sample_format(),
            build_monitor,
            &dev,
            cfg,
            ctx,
            self.stats.clone()
        )?;
        self.set_monitor_mix(mic, sounds);
        if !self.send(Command::Monitor(Some(tx))) {
            return Err(EngineError::Stream("audio engine is not responding".into()));
        }
        stream.play().map_err(stream_err)?;
        self.monitor = Some(stream);
        Ok(())
    }

    pub fn stop_monitor(&mut self) {
        if self.monitor.take().is_some() {
            self.send(Command::Monitor(None));
        }
        while self.retired.pop().is_ok() {}
    }

    pub fn monitoring(&self) -> bool {
        self.monitor.is_some()
    }
}

fn name(d: &cpal::Device) -> String {
    d.description()
        .map(|x| x.name().to_string())
        .unwrap_or_default()
}

/// `preferred` mic by name if present, else the default mic unless it is one of `exclude`
/// (the virtual mic itself would loop), then the first other mic.
fn pick_input(
    host: &cpal::Host,
    preferred: Option<&str>,
    exclude: &[&str],
) -> Option<cpal::Device> {
    let ok = |d: &cpal::Device| {
        let n = name(d);
        !exclude.iter().any(|e| n.starts_with(e))
    };
    if let Some(p) = preferred {
        if let Some(d) = host
            .input_devices()
            .ok()
            .and_then(|mut it| it.find(|d| ok(d) && name(d) == p))
        {
            return Some(d);
        }
    }
    host.default_input_device()
        .filter(ok)
        .or_else(|| host.input_devices().ok()?.find(ok))
}

fn find_output(host: &cpal::Host, wanted: &str) -> Option<cpal::Device> {
    let devices: Vec<(String, cpal::Device)> =
        host.output_devices().ok()?.map(|d| (name(&d), d)).collect();
    let score = |n: &str| {
        if n == wanted {
            Some(usize::MAX)
        } else if n.starts_with(wanted)
            || wanted.starts_with(n)
            || n.contains(wanted)
            || wanted.contains(n)
        {
            (!n.is_empty()).then(|| usize::MAX - n.len().abs_diff(wanted.len()) - 1)
        } else {
            None
        }
    };
    devices
        .into_iter()
        .filter_map(|(n, d)| score(&n).map(|s| (s, d)))
        .max_by_key(|(s, _)| *s)
        .map(|(_, d)| d)
}

/// Peak level shared with the UI as f32 bits. The audio thread raises it, the UI takes and
/// clears it, so peaks between polls are not lost.
#[derive(Clone, Default)]
pub struct Level(Arc<AtomicU32>);

impl Level {
    pub fn take(&self) -> f32 {
        f32::from_bits(self.0.swap(0, Ordering::Relaxed))
    }

    fn raise(&self, v: f32) {
        self.0.fetch_max(v.max(0.0).to_bits(), Ordering::Relaxed);
    }
}

pub struct Options<'a> {
    /// Name prefix of the sink, or None for the default output.
    pub output: Option<&'a str>,
    pub input: Option<&'a str>,
    pub exclude_inputs: &'a [&'a str],
    /// Linear manual mic gain.
    pub mic_gain: f32,
    pub auto_gain: bool,
    /// Peak of the final output, what friends hear.
    pub level: Level,
    /// Peak of the mic after gain and AGC, before sounds are mixed in.
    pub mic_level: Level,
}

const BLOCK: usize = 4096;

fn stream_err(e: impl std::fmt::Display) -> EngineError {
    EngineError::Stream(e.to_string())
}

/// The device's shared-mode format, or on hosts where the rate is a real hardware choice
/// (ALSA/JACK), `rate` when the device supports it so no resampling is needed.
fn choose_config(
    dev: &cpal::Device,
    default: SupportedStreamConfig,
    rate: Option<u32>,
    input: bool,
) -> SupportedStreamConfig {
    let Some(rate) = rate.filter(|r| *r != default.sample_rate() && !cfg!(windows)) else {
        return default;
    };
    let ranges: Vec<_> = if input {
        dev.supported_input_configs()
            .map(|c| c.collect())
            .unwrap_or_default()
    } else {
        dev.supported_output_configs()
            .map(|c| c.collect())
            .unwrap_or_default()
    };
    ranges
        .into_iter()
        .filter(|r| {
            r.channels() == default.channels() && r.sample_format() == default.sample_format()
        })
        .find_map(|r| r.try_with_sample_rate(rate))
        .unwrap_or(default)
}

fn stream_config(cfg: &SupportedStreamConfig) -> StreamConfig {
    let mut c = cfg.config();
    if !cfg!(windows) {
        let want = cfg.sample_rate() / 100;
        if let cpal::SupportedBufferSize::Range { min, max } = cfg.buffer_size() {
            if (*min..=*max).contains(&want) {
                c.buffer_size = cpal::BufferSize::Fixed(want);
            }
        }
    }
    c
}

/// Replaces NaN and infinities with silence and bounds runaway values, so one bad sample from a
/// driver cannot poison filter state for good.
#[inline]
pub(crate) fn sanitize(s: f32) -> f32 {
    if s.is_finite() {
        s.clamp(-4.0, 4.0)
    } else {
        0.0
    }
}

struct InputCtx {
    tx: rtrb::Producer<f32>,
    heartbeat: Arc<AtomicU64>,
    stats: Arc<Stats>,
    downmix: Downmix,
    scratch: Box<[f32]>,
    channels: usize,
}

impl InputCtx {
    fn run<T>(&mut self, data: &[T])
    where
        T: SizedSample,
        f32: FromSample<T>,
    {
        self.heartbeat.fetch_add(1, Ordering::Relaxed);
        let ch = self.channels;
        let per = self.scratch.len() / ch * ch;
        for block in data.chunks(per) {
            let buf = &mut self.scratch[..block.len()];
            for (d, s) in buf.iter_mut().zip(block) {
                *d = (*s).to_sample::<f32>();
            }
            self.downmix.update(buf, ch);
            for d in buf.iter_mut() {
                *d = sanitize(*d);
            }
            for frame in buf.chunks_exact(ch) {
                let s = self.downmix.frame(frame);
                if self.tx.push(s).is_err() {
                    self.stats.dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }
}

struct OutputCtx {
    rx: rtrb::Consumer<f32>,
    commands: rtrb::Consumer<Command>,
    mic: MicPath,
    mixer: Mixer,
    playback: Arc<Playback>,
    mono: Box<[f32]>,
    mic_copy: Box<[f32]>,
    sounds: Box<[f32]>,
    monitor_mic: bool,
    monitor_sounds: bool,
    monitor_limiter: Limiter,
    mic_gain: f32,
    agc: Agc,
    auto_gain: bool,
    limiter: Limiter,
    level: Level,
    mic_level: Level,
    monitor: Option<rtrb::Producer<f32>>,
    retired: rtrb::Producer<rtrb::Producer<f32>>,
    channels: usize,
}

impl OutputCtx {
    fn run<T>(&mut self, data: &mut [T])
    where
        T: SizedSample + FromSample<f32>,
    {
        while let Ok(cmd) = self.commands.pop() {
            match cmd {
                Command::Play {
                    id,
                    samples,
                    span,
                    volume,
                } => self.mixer.play(id, samples, span, volume),
                Command::PlayStream {
                    id,
                    stream,
                    span,
                    volume,
                } => self.mixer.play_stream(id, stream, span, volume),
                Command::Stop(id) => self.mixer.stop(id),
                Command::StopAll => self.mixer.stop_all(),
                Command::SoundVolume { id, volume } => self.mixer.set_volume(id, volume),
                Command::MicGain(v) => self.mic_gain = v,
                Command::AutoGain(on) => {
                    if on && !self.auto_gain {
                        self.agc.reset();
                    }
                    self.auto_gain = on;
                }
                Command::MonitorMix { mic, sounds } => {
                    self.monitor_mic = mic;
                    self.monitor_sounds = sounds;
                }
                Command::Monitor(tx) => {
                    if let Some(old) = std::mem::replace(&mut self.monitor, tx) {
                        let _ = self.retired.push(old);
                    }
                }
            }
        }
        let ch = self.channels;
        for block in data.chunks_mut(self.mono.len() * ch) {
            let mono = &mut self.mono[..block.len() / ch];
            let n = mono.len();
            self.mic.process(&mut self.rx, mono, self.mic_gain);
            if self.auto_gain {
                self.agc.process(mono);
            }
            for s in mono.iter_mut() {
                *s = sanitize(*s);
            }
            self.mic_level.raise(peak(mono));
            let sounds = &mut self.sounds[..n];
            sounds.fill(0.0);
            self.mixer.mix_into(sounds);
            if let Some(tx) = &mut self.monitor {
                let copy = &mut self.mic_copy[..n];
                for ((c, m), x) in copy.iter_mut().zip(mono.iter()).zip(sounds.iter()) {
                    let mic = if self.monitor_mic { *m } else { 0.0 };
                    let snd = if self.monitor_sounds { *x } else { 0.0 };
                    *c = sanitize(mic + snd);
                }
                self.monitor_limiter.process(copy);
                feed(tx, copy);
            }
            for (m, x) in mono.iter_mut().zip(sounds.iter()) {
                *m = sanitize(*m + *x);
            }
            self.limiter.process(mono);
            self.level.raise(peak(mono));
            for (frame, s) in block.chunks_exact_mut(ch).zip(mono.iter()) {
                frame.fill((*s).to_sample::<T>());
            }
        }
        self.mixer.report(&self.playback);
    }
}

/// Copies the final mix into the monitor ring; whatever does not fit is dropped.
fn feed(tx: &mut rtrb::Producer<f32>, buf: &[f32]) {
    let n = buf.len().min(tx.slots());
    if let Ok(mut chunk) = tx.write_chunk(n) {
        let (a, b) = chunk.as_mut_slices();
        let (x, y) = buf[..n].split_at(a.len());
        a.copy_from_slice(x);
        b.copy_from_slice(y);
        chunk.commit_all();
    }
}

/// Consumer side of the monitor ring, resampled and drift-compensated to the monitor device.
struct MonitorCtx {
    rx: rtrb::Consumer<f32>,
    path: MicPath,
    mono: Box<[f32]>,
    channels: usize,
}

impl MonitorCtx {
    fn new(rx: rtrb::Consumer<f32>, in_rate: u32, out_rate: u32, channels: usize) -> Self {
        Self {
            rx,
            path: MicPath::new(in_rate, out_rate, Arc::new(Stats::default())),
            mono: vec![0.0; BLOCK].into(),
            channels,
        }
    }

    fn run<T>(&mut self, data: &mut [T])
    where
        T: SizedSample + FromSample<f32>,
    {
        let ch = self.channels;
        for block in data.chunks_mut(self.mono.len() * ch) {
            let mono = &mut self.mono[..block.len() / ch];
            self.path.process(&mut self.rx, mono, 1.0);
            for (frame, s) in block.chunks_exact_mut(ch).zip(mono.iter()) {
                frame.fill((*s).to_sample::<T>());
            }
        }
    }
}

fn build_monitor<T>(
    dev: &cpal::Device,
    cfg: StreamConfig,
    mut ctx: MonitorCtx,
    stats: Arc<Stats>,
) -> Result<cpal::Stream, EngineError>
where
    T: SizedSample + FromSample<f32>,
{
    dev.build_output_stream::<T, _, _>(
        cfg,
        move |data, _| ctx.run(data),
        move |_| {
            stats.stream_errors.fetch_add(1, Ordering::Relaxed);
        },
        None,
    )
    .map_err(stream_err)
}

struct PreviewCtx {
    mixer: Mixer,
    played: Arc<AtomicUsize>,
    mono: Box<[f32]>,
    channels: usize,
}

impl PreviewCtx {
    fn run<T>(&mut self, data: &mut [T])
    where
        T: SizedSample + FromSample<f32>,
    {
        let ch = self.channels;
        for block in data.chunks_mut(self.mono.len() * ch) {
            let mono = &mut self.mono[..block.len() / ch];
            mono.fill(0.0);
            self.mixer.mix_into(mono);
            for (frame, s) in block.chunks_exact_mut(ch).zip(mono.iter()) {
                frame.fill((*s).to_sample::<T>());
            }
        }
        let p = self.mixer.position(0).unwrap_or(usize::MAX);
        self.played.store(p, Ordering::Relaxed);
    }
}

fn build_preview<T>(
    dev: &cpal::Device,
    cfg: StreamConfig,
    mut ctx: PreviewCtx,
) -> Result<cpal::Stream, EngineError>
where
    T: SizedSample + FromSample<f32>,
{
    dev.build_output_stream::<T, _, _>(cfg, move |data, _| ctx.run(data), |_| {}, None)
        .map_err(stream_err)
}

fn preview_device(device: Option<&str>) -> Result<cpal::Device, EngineError> {
    let host = cpal::default_host();
    match device {
        Some(p) => find_output(&host, p).ok_or_else(|| EngineError::NoOutput(p.into())),
        None => host
            .default_output_device()
            .ok_or_else(|| EngineError::NoOutput("default".into())),
    }
}

/// Sample rate previews on `device` play at, so a stream can be opened at it beforehand.
pub fn preview_rate(device: Option<&str>) -> Result<u32, EngineError> {
    let dev = preview_device(device)?;
    let sup = dev.default_output_config().map_err(stream_err)?;
    Ok(stream_config(&sup).sample_rate)
}

pub enum PreviewSource<'a> {
    /// Mono samples at a rate, with the span to play.
    Memory(&'a [f32], u32, Span),
    /// A disk stream opened at [`preview_rate`], with fade lengths in frames.
    Stream(crate::stream::Stream, usize, usize),
}

/// Plays a sound on `device` only, never on the virtual mic.
/// Playback lasts while the returned value is alive.
pub fn preview(device: Option<&str>, source: PreviewSource) -> Result<Preview, EngineError> {
    let dev = preview_device(device)?;
    let sup = dev.default_output_config().map_err(stream_err)?;
    let cfg = stream_config(&sup);
    let out_rate = cfg.sample_rate;
    let mut mixer = Mixer::with_capacity(1);
    match source {
        PreviewSource::Memory(samples, rate, span) => {
            let span = span.clamp(samples.len());
            let slice = &samples[span.start..span.end];
            let clip: Arc<[f32]> = crate::dsp::Resampler::convert(slice, rate, out_rate).into();
            let scale = |n: usize| (n as u64 * out_rate as u64 / rate.max(1) as u64) as usize;
            let span = Span {
                start: 0,
                end: clip.len(),
                fade_in: scale(span.fade_in),
                fade_out: scale(span.fade_out),
            };
            mixer.play(0, clip, span, 1.0);
        }
        PreviewSource::Stream(stream, fade_in, fade_out) => {
            let span = Span::stream(stream.frames, fade_in, fade_out);
            mixer.play_stream(0, stream, span, 1.0);
        }
    }
    let played = Arc::new(AtomicUsize::new(0));
    let ctx = PreviewCtx {
        mixer,
        played: played.clone(),
        mono: vec![0.0; BLOCK].into(),
        channels: cfg.channels as usize,
    };
    let stream = by_format!(sup.sample_format(), build_preview, &dev, cfg, ctx)?;
    stream.play().map_err(stream_err)?;
    Ok(Preview {
        _stream: stream,
        played,
        rate: out_rate,
    })
}

pub struct Preview {
    _stream: cpal::Stream,
    played: Arc<AtomicUsize>,
    rate: u32,
}

impl Preview {
    /// Milliseconds of the previewed span already played.
    pub fn position_ms(&self) -> u32 {
        let n = self.played.load(Ordering::Relaxed);
        (n.min(u32::MAX as usize) as u64 * 1000 / self.rate.max(1) as u64) as u32
    }

    pub fn finished(&self) -> bool {
        self.played.load(Ordering::Relaxed) == usize::MAX
    }
}

fn peak(buf: &[f32]) -> f32 {
    buf.iter().fold(0.0f32, |m, s| m.max(s.abs()))
}

fn build_input<T>(
    dev: &cpal::Device,
    cfg: StreamConfig,
    mut ctx: InputCtx,
) -> Result<cpal::Stream, EngineError>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let stats = ctx.stats.clone();
    dev.build_input_stream::<T, _, _>(
        cfg,
        move |data, _| ctx.run(data),
        move |_| {
            stats.stream_errors.fetch_add(1, Ordering::Relaxed);
        },
        None,
    )
    .map_err(stream_err)
}

fn build_output<T>(
    dev: &cpal::Device,
    cfg: StreamConfig,
    mut ctx: OutputCtx,
    stats: Arc<Stats>,
) -> Result<cpal::Stream, EngineError>
where
    T: SizedSample + FromSample<f32>,
{
    dev.build_output_stream::<T, _, _>(
        cfg,
        move |data, _| ctx.run(data),
        move |_| {
            stats.stream_errors.fetch_add(1, Ordering::Relaxed);
        },
        None,
    )
    .map_err(stream_err)
}

pub fn start(opts: Options) -> Result<Engine, EngineError> {
    let Options {
        output,
        input,
        exclude_inputs,
        mic_gain,
        auto_gain,
        level,
        mic_level,
    } = opts;
    let host = cpal::default_host();
    let input = pick_input(&host, input, exclude_inputs).ok_or(EngineError::NoInput)?;
    let out = match output {
        Some(p) => find_output(&host, p).ok_or_else(|| EngineError::NoOutput(p.into()))?,
        None => host
            .default_output_device()
            .ok_or_else(|| EngineError::NoOutput("default".into()))?,
    };

    let out_def = out.default_output_config().map_err(stream_err)?;
    let in_def = input.default_input_config().map_err(stream_err)?;
    let out_sup = choose_config(&out, out_def, Some(48000), false);
    let in_sup = choose_config(&input, in_def, Some(out_sup.sample_rate()), true);
    let (in_cfg, out_cfg) = (stream_config(&in_sup), stream_config(&out_sup));
    let (in_rate, out_rate) = (in_cfg.sample_rate, out_cfg.sample_rate);

    let stats = Arc::new(Stats::default());
    let playback = Arc::new(Playback::default());
    let (mic_tx, mic_rx) = rtrb::RingBuffer::<f32>::new(MicPath::ring_capacity(in_rate));
    let (cmd_tx, cmd_rx) = rtrb::RingBuffer::<Command>::new(256);
    let (retired_tx, retired_rx) = rtrb::RingBuffer::<rtrb::Producer<f32>>::new(16);

    let heartbeat = Arc::new(AtomicU64::new(0));
    let in_ctx = InputCtx {
        tx: mic_tx,
        heartbeat: heartbeat.clone(),
        stats: stats.clone(),
        downmix: {
            let mut d = Downmix::default();
            d.set_rate(in_rate);
            d
        },
        scratch: vec![0.0; BLOCK * in_cfg.channels as usize].into(),
        channels: in_cfg.channels as usize,
    };
    let out_ctx = OutputCtx {
        rx: mic_rx,
        commands: cmd_rx,
        mic: MicPath::new(in_rate, out_rate, stats.clone()),
        mixer: Mixer::with_capacity(MAX_VOICES),
        playback: playback.clone(),
        mono: vec![0.0; BLOCK].into(),
        mic_copy: vec![0.0; BLOCK].into(),
        sounds: vec![0.0; BLOCK].into(),
        monitor_mic: false,
        monitor_sounds: false,
        monitor_limiter: Limiter::new(out_rate),
        mic_gain,
        agc: Agc::new(out_rate),
        auto_gain,
        limiter: Limiter::new(out_rate),
        level,
        mic_level,
        monitor: None,
        retired: retired_tx,
        channels: out_cfg.channels as usize,
    };

    let input_stream = by_format!(in_sup.sample_format(), build_input, &input, in_cfg, in_ctx)?;
    let output_stream = by_format!(
        out_sup.sample_format(),
        build_output,
        &out,
        out_cfg,
        out_ctx,
        stats.clone()
    )?;

    input_stream.play().map_err(stream_err)?;
    output_stream.play().map_err(stream_err)?;
    Ok(Engine {
        input_name: name(&input),
        _input: input_stream,
        _output: output_stream,
        commands: cmd_tx,
        retired: retired_rx,
        monitor: None,
        input_rate: in_rate,
        output_rate: out_rate,
        stats,
        playback,
        heartbeat,
        errors_seen: 0,
        mic_watch: Progress::new(Instant::now()),
        out_watch: Progress::new(Instant::now()),
        jammed: false,
    })
}

#[cfg(test)]
mod tests {
    use super::{feed, rebuild_delay, MonitorCtx, Progress};
    use cpal::Sample;
    use std::time::{Duration, Instant};

    #[test]
    fn rebuild_delay_backs_off_to_a_cap() {
        assert_eq!(rebuild_delay(0), Duration::from_secs(1));
        assert_eq!(rebuild_delay(3), Duration::from_secs(8));
        assert_eq!(rebuild_delay(5), Duration::from_secs(30));
        assert_eq!(rebuild_delay(40), Duration::from_secs(30));
    }

    #[test]
    fn progress_goes_stale_only_when_the_counter_stops() {
        let t0 = Instant::now();
        let limit = Duration::from_millis(1500);
        let mut p = Progress::new(t0);
        assert!(!p.stale(0, t0 + Duration::from_millis(1000), limit));
        assert!(!p.stale(5, t0 + Duration::from_millis(1600), limit));
        assert!(!p.stale(5, t0 + Duration::from_millis(3000), limit));
        assert!(p.stale(5, t0 + Duration::from_millis(3200), limit));
        assert!(!p.stale(6, t0 + Duration::from_millis(3300), limit));
    }

    #[test]
    fn monitor_follows_the_mix_across_rates() {
        let (mut tx, rx) = rtrb::RingBuffer::<f32>::new(48000);
        let mut mon = MonitorCtx::new(rx, 48000, 44100, 2);
        let mut out = vec![0.0f32; 882];
        let mut last = 0.0f32;
        for i in 0..200 {
            feed(&mut tx, &[0.25; 480]);
            mon.run(&mut out);
            if i > 50 {
                assert!(out.as_chunks::<2>().0.iter().all(|[a, b]| a == b));
                last = out[out.len() - 1];
            }
        }
        assert!((last - 0.25).abs() < 0.01, "level {last}");
    }

    #[test]
    fn feed_drops_what_does_not_fit() {
        let (mut tx, mut rx) = rtrb::RingBuffer::<f32>::new(4);
        feed(&mut tx, &[1.0, 2.0, 3.0]);
        let _ = rx.pop();
        feed(&mut tx, &[4.0, 5.0, 6.0]);
        let got: Vec<f32> = std::iter::from_fn(|| rx.pop().ok()).collect();
        assert_eq!(got, vec![2.0, 3.0, 4.0, 5.0]);
    }

    #[test]
    fn converts_integer_formats_to_full_scale() {
        assert_eq!((i16::MIN).to_sample::<f32>(), -1.0);
        assert!(((i16::MAX).to_sample::<f32>() - 1.0).abs() < 1e-4);
        assert_eq!((i32::MIN).to_sample::<f32>(), -1.0);
        assert_eq!((u16::MIN).to_sample::<f32>(), -1.0);
        assert!((u16::MAX / 2 + 1).to_sample::<f32>().abs() < 1e-4);
        assert_eq!((-1.0f32).to_sample::<i16>(), i16::MIN);
        assert_eq!((0.0f32).to_sample::<u8>(), 128);
    }
}
