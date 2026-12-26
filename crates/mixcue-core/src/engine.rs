//! Audio graph: real mic -> mono ring buffer -> (resample, mix sounds, upmix) -> virtual mic sink.
//! Both callbacks are allocation-free; the UI talks to the output callback through a command queue.

use crate::mixer::Mixer;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::Arc;

pub enum Command {
    Play { id: usize, samples: Arc<[f32]>, volume: f32 },
    Stop(usize),
    MicVolume(f32),
}

#[derive(Debug)]
pub enum EngineError {
    NoInput,
    NoOutput(String),
    Stream(String),
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::NoInput => write!(f, "no microphone found"),
            Self::NoOutput(n) => write!(f, "output device not found: {n}"),
            Self::Stream(e) => write!(f, "{e}"),
        }
    }
}

pub struct Engine {
    _input: cpal::Stream,
    _output: cpal::Stream,
    commands: rtrb::Producer<Command>,
    pub input_name: String,
    pub output_rate: u32,
}

impl Engine {
    pub fn send(&mut self, cmd: Command) {
        let _ = self.commands.push(cmd);
    }
}

fn name(d: &cpal::Device) -> String {
    d.description().map(|x| x.name().to_string()).unwrap_or_default()
}

/// Default mic unless it is one of `exclude` (the virtual mic itself would loop), then the first other mic.
fn pick_input(host: &cpal::Host, exclude: &[&str]) -> Option<cpal::Device> {
    let ok = |d: &cpal::Device| {
        let n = name(d);
        !exclude.iter().any(|e| n.starts_with(e))
    };
    host.default_input_device()
        .filter(ok)
        .or_else(|| host.input_devices().ok()?.find(ok))
}

fn find_output(host: &cpal::Host, prefix: &str) -> Option<cpal::Device> {
    host.output_devices().ok()?.find(|d| name(d).starts_with(prefix))
}

/// `output`: name prefix of the sink, or None for the default output.
pub fn start(output: Option<&str>, exclude_inputs: &[&str]) -> Result<Engine, EngineError> {
    let host = cpal::default_host();
    let input = pick_input(&host, exclude_inputs).ok_or(EngineError::NoInput)?;
    let out = match output {
        Some(p) => find_output(&host, p).ok_or_else(|| EngineError::NoOutput(p.into()))?,
        None => host.default_output_device().ok_or_else(|| EngineError::NoOutput("default".into()))?,
    };
    let err = |e: cpal::Error| EngineError::Stream(e.to_string());

    let in_cfg = input.default_input_config().map_err(err)?.config();
    let out_cfg = out.default_output_config().map_err(err)?.config();
    let (in_ch, out_ch) = (in_cfg.channels as usize, out_cfg.channels as usize);
    let (in_rate, out_rate) = (in_cfg.sample_rate, out_cfg.sample_rate);

    let (mut mic_tx, mut mic_rx) = rtrb::RingBuffer::<f32>::new(in_rate as usize);
    let (cmd_tx, mut cmd_rx) = rtrb::RingBuffer::<Command>::new(256);

    let input_stream = input
        .build_input_stream::<f32, _, _>(
            in_cfg,
            move |data, _| {
                for frame in data.chunks_exact(in_ch) {
                    let _ = mic_tx.push(frame.iter().sum::<f32>() / in_ch as f32);
                }
            },
            |e| eprintln!("input stream: {e}"),
            None,
        )
        .map_err(err)?;

    let target = (in_rate / 50) as usize;
    let step = in_rate as f64 / out_rate as f64;
    let mut mixer = Mixer::with_capacity(32);
    let mut mono = Vec::<f32>::with_capacity(8192);
    let (mut mic_volume, mut pos, mut prev, mut next, mut primed) = (1.0f32, 0.0f64, 0.0f32, 0.0f32, false);

    let output_stream = out
        .build_output_stream::<f32, _, _>(
            out_cfg,
            move |data: &mut [f32], _| {
                while let Ok(cmd) = cmd_rx.pop() {
                    match cmd {
                        Command::Play { id, samples, volume } => mixer.play(id, samples, volume),
                        Command::Stop(id) => mixer.stop(id),
                        Command::MicVolume(v) => mic_volume = v,
                    }
                }
                if !primed && mic_rx.slots() >= target {
                    primed = true;
                }
                while mic_rx.slots() > target * 4 {
                    let _ = mic_rx.pop();
                }

                let frames = data.len() / out_ch;
                mono.clear();
                mono.resize(frames, 0.0);
                if primed {
                    for m in mono.iter_mut() {
                        while pos >= 1.0 {
                            prev = next;
                            match mic_rx.pop() {
                                Ok(s) => next = s,
                                Err(_) => {
                                    primed = false;
                                    break;
                                }
                            }
                            pos -= 1.0;
                        }
                        *m = (prev + (next - prev) * pos as f32) * mic_volume;
                        pos += step;
                    }
                }
                mixer.mix_into(&mut mono);
                for (frame, s) in data.chunks_exact_mut(out_ch).zip(&mono) {
                    frame.fill(*s);
                }
            },
            |e| eprintln!("output stream: {e}"),
            None,
        )
        .map_err(err)?;

    input_stream.play().map_err(|e| EngineError::Stream(e.to_string()))?;
    output_stream.play().map_err(|e| EngineError::Stream(e.to_string()))?;
    Ok(Engine { input_name: name(&input), _input: input_stream, _output: output_stream, commands: cmd_tx, output_rate: out_rate })
}
