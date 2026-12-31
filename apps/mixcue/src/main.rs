#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod hotkeys;
mod i18n;
mod library;
mod overlay;
mod updates;

slint::include_modules!();

use i18n::tr;
use mixcue_core::decode::DecodeError;
use mixcue_core::engine::{self, Command, Engine};
use mixcue_core::gain::{self, QuietWatch};
use mixcue_core::library::Trim;
use mixcue_core::mixer::Span;
use mixcue_core::overlay::{
    Monitor, OverlayMode, OverlayScreen, OverlaySettings, MAX_OPACITY, MAX_SIZE, MIN_OPACITY,
    MIN_SIZE,
};
use mixcue_core::stream::{self, Opened};
use mixcue_core::Settings;
use mixcue_platform::{InstallError, InstallStep, VirtualMic};
use slint::{Model, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

type Clip = (u32, Arc<[f32]>);
type PreviewPcm = (String, u32, Arc<[f32]>);

thread_local! {
    static ENGINE: RefCell<Option<Engine>> = const { RefCell::new(None) };
    static MIC: RefCell<Option<VirtualMic>> = const { RefCell::new(None) };
    static SETTINGS: RefCell<Settings> = RefCell::new(Settings::load());
    static PATHS: RefCell<HashMap<i32, PathBuf>> = RefCell::new(HashMap::new());
    static CLIPS: RefCell<HashMap<i32, Clip>> = RefCell::new(HashMap::new());
    static RETIRED: RefCell<Vec<Arc<[f32]>>> = const { RefCell::new(Vec::new()) };
    static STARTED: RefCell<HashMap<i32, u64>> = RefCell::new(HashMap::new());
    static POLL: slint::Timer = slint::Timer::default();
    static PREVIEW: RefCell<Option<engine::Preview>> = const { RefCell::new(None) };
    static PREVIEW_TICK: RefCell<u64> = const { RefCell::new(0) };
    static PREVIEW_PCM: RefCell<Option<PreviewPcm>> = const { RefCell::new(None) };
    static PREVIEW_CLOCK: slint::Timer = slint::Timer::default();
    static LEVELS: RefCell<Option<Levels>> = const { RefCell::new(None) };
    static REBUILDS: RefCell<Rebuilds> = RefCell::new(Rebuilds::default());
}

#[derive(Default)]
struct Rebuilds {
    pending: bool,
    streak: u32,
    last: Option<Instant>,
}

fn save_settings(f: impl FnOnce(&mut Settings)) {
    SETTINGS.with(|s| {
        let mut s = s.borrow_mut();
        f(&mut s);
        let _ = s.save();
    });
}

fn fill_mics(ui: &AppWindow, exclude: &[String]) {
    let names = mixcue_platform::microphone_names(exclude);
    let chosen = SETTINGS.with(|s| s.borrow().microphone.clone());
    let index = chosen
        .and_then(|c| names.iter().position(|n| *n == c))
        .map_or(-1, |i| i as i32);
    let model: Vec<SharedString> = names.into_iter().map(Into::into).collect();
    ui.set_mics(ModelRc::new(VecModel::from(model)));
    ui.set_mic_index(index);
}

thread_local! {
    static SCREENS: RefCell<Vec<Monitor>> = const { RefCell::new(Vec::new()) };
    static OUTPUTS: std::cell::RefCell<Vec<mixcue_platform::OutputDevice>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Fills the output picker and returns the device to monitor on: the saved one if present,
/// else the system default, else the first real device.
fn fill_outputs(ui: &AppWindow) -> Option<mixcue_platform::OutputDevice> {
    let (list, default) = mixcue_platform::monitor_outputs();
    let saved = SETTINGS.with(|s| s.borrow().monitor_output.clone());
    let index = saved
        .and_then(|id| list.iter().position(|d| d.id == id))
        .or_else(|| default.and_then(|id| list.iter().position(|d| d.id == id)))
        .or((!list.is_empty()).then_some(0));
    let model: Vec<SharedString> = list.iter().map(|d| d.name.as_str().into()).collect();
    ui.set_outputs(ModelRc::new(VecModel::from(model)));
    ui.set_output_index(index.map_or(-1, |i| i as i32));
    let device = index.map(|i| list[i].clone());
    OUTPUTS.with(|o| *o.borrow_mut() = list);
    device
}

fn set_monitor(ui: &AppWindow, device: Option<mixcue_platform::OutputDevice>) {
    let (mic, sounds) = SETTINGS.with(|s| {
        let s = s.borrow();
        (s.hear_myself, s.hear_sounds)
    });
    let result = ENGINE.with(|e| {
        let mut e = e.borrow_mut();
        let e = e.as_mut()?;
        if !mic && !sounds {
            e.stop_monitor();
            return None;
        }
        let d = device?;
        let r =
            mixcue_platform::with_monitor_output(&d.id, |dev| e.start_monitor(dev, mic, sounds));
        Some(r.map_err(|err| (d.name, err.to_string())))
    });
    if let Some(Err((name, err))) = result {
        ui.set_hear_myself(false);
        ui.set_hear_sounds(false);
        save_settings(|s| {
            s.hear_myself = false;
            s.hear_sounds = false;
        });
        let text = if mic {
            "Could not play your voice on {}: {}"
        } else {
            "Could not play sounds on {}: {}"
        };
        ui.set_notice(i18n::trf(text, &[&name, &err]).into());
    }
}

fn monitor_wanted() -> bool {
    SETTINGS.with(|s| {
        let s = s.borrow();
        s.hear_myself || s.hear_sounds
    })
}

fn clear_playing(ui: &AppWindow) {
    STARTED.with(|s| s.borrow_mut().clear());
    with_sounds(ui, |model| {
        for i in 0..model.row_count() {
            let mut s = model.row_data(i).unwrap();
            if s.playing {
                s.playing = false;
                s.progress = 0.0;
                model.set_row_data(i, s);
            }
        }
    });
}

/// Rebuilds the audio engine when its streams died (device lost, audio service restarted,
/// sleep) or retries a failed start, reopening the same selected microphone.
fn watchdog(ui: &AppWindow, ticks: u32) {
    let stalled = match ENGINE.with(|e| e.borrow_mut().as_mut().map(Engine::stalled)) {
        Some(s) => s,
        None => ticks.is_multiple_of(8),
    };
    let due = REBUILDS.with(|r| {
        let mut r = r.borrow_mut();
        r.pending |= stalled;
        r.pending
    });
    if due {
        rebuild_engine(ui);
    }
}

/// Restarts the engine on the same devices unless the backoff says to wait; true when it
/// is running again.
fn rebuild_engine(ui: &AppWindow) -> bool {
    if ui.get_renaming() {
        return false;
    }
    let Some(mic) = MIC.with(|m| m.borrow().clone()) else {
        return false;
    };
    if !matches!(mic, VirtualMic::Ready { .. }) {
        return false;
    }
    let Some(level) = LEVELS.with(|l| l.borrow().clone()) else {
        return false;
    };
    let now = Instant::now();
    let allowed = REBUILDS.with(|r| {
        let mut r = r.borrow_mut();
        if let Some(last) = r.last {
            let since = now.duration_since(last);
            if since < engine::rebuild_delay(r.streak) {
                r.pending = true;
                return false;
            }
            r.streak = if since < Duration::from_secs(30) {
                r.streak + 1
            } else {
                0
            };
        }
        r.last = Some(now);
        r.pending = false;
        true
    });
    if !allowed {
        return false;
    }
    let had_engine = ENGINE.with(|e| e.borrow_mut().take()).is_some();
    clear_playing(ui);
    let ok = start_engine(ui, &mic, &level);
    if !ok {
        REBUILDS.with(|r| r.borrow_mut().pending = true);
        if had_engine {
            ui.set_notice(tr("Audio stopped and could not restart. Trying again...").into());
        }
    }
    ok
}

#[derive(Clone, Default)]
struct Levels {
    out: engine::Level,
    mic: engine::Level,
}

fn start_engine(ui: &AppWindow, mic: &VirtualMic, level: &Levels) -> bool {
    LEVELS.with(|l| *l.borrow_mut() = Some(level.clone()));
    let VirtualMic::Ready {
        output,
        exclude_inputs,
        ..
    } = mic
    else {
        return false;
    };
    let exclude: Vec<&str> = exclude_inputs.iter().map(String::as_str).collect();
    let (input, gain_db, auto_gain) = SETTINGS.with(|s| {
        let s = s.borrow();
        (s.microphone.clone(), s.mic_gain_db, s.auto_gain)
    });
    let opts = engine::Options {
        output: output.as_deref(),
        input: input.as_deref(),
        exclude_inputs: &exclude,
        mic_gain: gain::db_to_lin(gain_db),
        auto_gain,
        level: level.out.clone(),
        mic_level: level.mic.clone(),
    };
    match engine::start(opts) {
        Ok(e) => {
            ui.set_status(SharedString::new());
            ENGINE.with(|s| *s.borrow_mut() = Some(e));
            if monitor_wanted() {
                let device = fill_outputs(ui);
                set_monitor(ui, device);
            }
            true
        }
        Err(e) => {
            ui.set_status(i18n::trf("Audio could not start: {}", &[&e.to_string()]).into());
            false
        }
    }
}

fn show_mic(ui: &AppWindow, mic: &VirtualMic, level: &Levels) {
    MIC.with(|m| *m.borrow_mut() = Some(mic.clone()));
    match mic {
        VirtualMic::Ready {
            source,
            moved_output,
            exclude_inputs,
            ..
        } => {
            ui.set_mic_state(MicState::Ready);
            ui.set_mic_name(source.into());
            let renamable = mixcue_platform::virtual_mic_renamable();
            let (dismissed, done) =
                SETTINGS.with(|s| (s.borrow().rename_mic_dismissed, s.borrow().rename_mic_done));
            if cfg!(windows) && !renamable && !done {
                save_settings(|s| s.rename_mic_done = true);
            }
            ui.set_renamable(renamable);
            ui.set_rename_reverted(done && renamable);
            ui.set_rename_offer(!dismissed && !done && renamable);
            fill_mics(ui, exclude_inputs);
            start_engine(ui, mic, level);
            if let Some(name) = moved_output {
                ui.set_notice(
                    i18n::trf(
                        "Your sound output was set to the virtual cable; it was moved back to {}.",
                        &[name],
                    )
                    .into(),
                );
            }
            let enabled = SETTINGS.with(|s| s.borrow().default_mic);
            ui.set_default_mic(enabled);
            if enabled {
                set_default_mic(ui, true);
            }
        }
        VirtualMic::Missing { installable: true } => ui.set_mic_state(MicState::Missing),
        VirtualMic::Missing { installable: false } => ui.set_mic_state(MicState::Unsupported),
    }
}

fn set_default_mic(ui: &AppWindow, enable: bool) {
    let previous = SETTINGS.with(|s| s.borrow().previous_default_mic.clone());
    match mixcue_platform::set_virtual_mic_default(enable, previous.as_deref()) {
        Ok(prev) => SETTINGS.with(|s| {
            let mut s = s.borrow_mut();
            s.default_mic = enable;
            if enable {
                if prev.is_some() {
                    s.previous_default_mic = prev;
                }
            } else {
                s.previous_default_mic = None;
            }
            let _ = s.save();
        }),
        Err(e) => {
            ui.set_default_mic(!enable);
            ui.set_notice(i18n::trf("Could not change the default microphone: {}", &[&e]).into());
        }
    }
}

fn step_text(step: InstallStep) -> String {
    tr(match step {
        InstallStep::Downloading => "Downloading…",
        InstallStep::Verifying => "Verifying the download…",
        InstallStep::Extracting => "Preparing the installer…",
        InstallStep::WaitingForUser => "Confirm the Windows prompts to install the driver.",
        InstallStep::Detecting => "Looking for the new microphone…",
    })
}

fn error_text(e: &InstallError) -> String {
    match e {
        InstallError::Cancelled => tr("Installation cancelled."),
        InstallError::ChecksumMismatch => tr("The downloaded file did not match the expected one. Install it from the VB-Audio site instead."),
        InstallError::NotDetected => tr("Installed, but Windows has not shown the device yet. Restart the computer and open MixCue again."),
        InstallError::Download(m) => i18n::trf("Download failed: {}", &[m]),
        InstallError::Extract(m) | InstallError::Setup(m) => i18n::trf("Installation failed: {}", &[m]),
        InstallError::Unsupported => tr("Could not create the virtual microphone on this system."),
    }
}

fn install(ui: &AppWindow, level: Levels) {
    ui.set_mic_state(MicState::Installing);
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let progress = |step| {
            let text = step_text(step);
            let w = weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = w.upgrade() {
                    ui.set_status(text.into());
                }
            });
        };
        let result = mixcue_platform::install_virtual_mic(&progress);
        let _ = weak.upgrade_in_event_loop(move |ui| match result {
            Ok(mic) => show_mic(&ui, &mic, &level),
            Err(e) => {
                ui.set_status(error_text(&e).into());
                ui.set_mic_state(MicState::Missing);
            }
        });
    });
}

fn rename_mic(ui: &AppWindow, level: Levels) {
    ui.set_renaming(true);
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let result = mixcue_platform::rename_virtual_mic();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_renaming(false);
            match result {
                Ok(true) => {
                    save_settings(|s| s.rename_mic_done = true);
                    ENGINE.with(|e| *e.borrow_mut() = None);
                    show_mic(&ui, &mixcue_platform::ensure_virtual_mic(), &level);
                    ui.set_rename_offer(false);
                    ui.set_renamable(false);
                    ui.set_rename_reverted(false);
                    ui.set_notice(
                        tr("Renamed. Restart Discord or other apps to see the new name.").into(),
                    );
                }
                Ok(false) => ui.set_notice(tr("Windows did not accept the new name.").into()),
                Err(InstallError::Cancelled) => ui.set_notice(tr("Rename cancelled.").into()),
                Err(e) => ui.set_notice(error_text(&e).into()),
            }
        });
    });
}

fn decode_error_text(e: &DecodeError) -> String {
    match e {
        DecodeError::Open(m) => i18n::trf("could not open the file ({})", &[m]),
        DecodeError::TooLarge => tr("the file is too large"),
        DecodeError::TooLong => tr("sounds can be at most 1 hour long"),
        DecodeError::Unsupported => tr("this format is not supported"),
        DecodeError::Corrupt(m) => i18n::trf("the file is damaged ({})", &[m]),
    }
}

fn send(cmd: Command) -> bool {
    ENGINE.with(|e| e.borrow_mut().as_mut().is_some_and(|e| e.send(cmd)))
}

fn try_send(cmd: Command) -> Result<(), Command> {
    ENGINE.with(|e| match e.borrow_mut().as_mut() {
        Some(e) => e.try_send(cmd),
        None => Err(cmd),
    })
}

fn engine_rate() -> Option<u32> {
    ENGINE.with(|e| e.borrow().as_ref().map(|e| e.output_rate))
}

fn playback_blocks() -> u64 {
    ENGINE.with(|e| {
        e.borrow().as_ref().map_or(0, |e| {
            e.playback.blocks.load(std::sync::atomic::Ordering::Acquire)
        })
    })
}

fn any_playing() -> bool {
    ENGINE.with(|e| {
        e.borrow()
            .as_ref()
            .is_some_and(|e| e.playback.any_playing())
    })
}

fn to_slider(v: u32, min: u32, max: u32) -> f32 {
    (v.clamp(min, max) - min) as f32 / (max - min) as f32
}

fn from_slider(v: f32, min: u32, max: u32) -> u32 {
    min + (v.clamp(0.0, 1.0) * (max - min) as f32).round() as u32
}

fn show_overlay_settings(ui: &AppWindow, o: &OverlaySettings) {
    ui.set_overlay_enabled(o.enabled);
    ui.set_overlay_mode(match o.mode {
        OverlayMode::Always => 0,
        OverlayMode::WhilePlaying => 1,
    });
    ui.set_overlay_size(to_slider(o.size(), MIN_SIZE, MAX_SIZE));
    ui.set_overlay_size_text(format!("{} px", o.size()).into());
    ui.set_overlay_opacity(to_slider(o.opacity(), MIN_OPACITY, MAX_OPACITY));
    ui.set_overlay_opacity_text(format!("{}%", o.opacity()).into());
    let mut labels: Vec<SharedString> = vec![tr("Follow active window").into()];
    let current = SCREENS.with(|m| {
        let mons = m.borrow();
        for (i, m) in mons.iter().enumerate() {
            let (n, w, h) = (
                (i + 1).to_string(),
                m.area.w.to_string(),
                m.area.h.to_string(),
            );
            let label = if m.primary {
                i18n::trf("Screen {} ({} x {}, main)", &[&n, &w, &h])
            } else {
                i18n::trf("Screen {} ({} x {})", &[&n, &w, &h])
            };
            labels.push(label.into());
        }
        match &o.screen {
            OverlayScreen::Follow => 0,
            OverlayScreen::Fixed(id) => match mons.iter().position(|m| &m.id == id) {
                Some(i) => i + 1,
                None => {
                    labels.push(tr("Disconnected screen").into());
                    labels.len() - 1
                }
            },
        }
    });
    ui.set_overlay_screens(ModelRc::new(VecModel::from(labels)));
    ui.set_overlay_screen(current as i32);
}

fn change_overlay(ui: &AppWindow, save: bool, f: impl FnOnce(&mut OverlaySettings)) {
    let o = SETTINGS.with(|s| {
        let mut s = s.borrow_mut();
        f(&mut s.overlay);
        if save {
            let _ = s.save();
        }
        s.overlay.clone()
    });
    show_overlay_settings(ui, &o);
    overlay::set_settings(o);
}

fn set_row(model: &VecModel<SoundItem>, id: i32, f: impl FnOnce(&mut SoundItem)) {
    if let Some(i) = model.iter().position(|s| s.id == id) {
        let mut s = model.row_data(i).unwrap();
        f(&mut s);
        model.set_row_data(i, s);
    }
}

fn with_sounds(ui: &AppWindow, f: impl FnOnce(&VecModel<SoundItem>)) {
    let sounds = ui.get_sounds();
    if let Some(m) = sounds.as_any().downcast_ref::<VecModel<SoundItem>>() {
        f(m);
    }
}

fn span_for(len: usize, rate: u32, t: mixcue_core::library::Trim) -> Span {
    Span::from_ms(len, rate, t.start_ms, t.end_ms, t.fade_in_ms, t.fade_out_ms)
}

fn stop_preview() {
    PREVIEW_TICK.with(|t| *t.borrow_mut() += 1);
    PREVIEW.with(|p| p.borrow_mut().take());
    PREVIEW_CLOCK.with(|t| t.stop());
}

fn forget_preview_audio() {
    PREVIEW_PCM.with(|p| p.borrow_mut().take());
}

fn preview_ended(ui: &AppWindow) {
    ui.set_trim_playing(false);
    ui.set_trim_playhead(-1);
}

fn with_preview_device<R>(open: impl FnOnce(Option<&str>) -> R) -> R {
    match SETTINGS.with(|s| s.borrow().monitor_output.clone()) {
        Some(id) => mixcue_platform::with_monitor_output(&id, open),
        None => open(None),
    }
}

fn preview(ui: &AppWindow, trim: Trim, from_ms: i32) {
    stop_preview();
    let Some(file) = library::trim_source() else {
        return;
    };
    let mut trim = trim;
    let end = trim.end_ms.unwrap_or(u32::MAX);
    if from_ms > trim.start_ms as i32 && (from_ms as u32) < end {
        trim.start_ms = from_ms as u32;
    }
    let rate = match with_preview_device(engine::preview_rate) {
        Ok(r) => r,
        Err(e) => {
            preview_ended(ui);
            ui.set_notice(i18n::trf("Could not preview the sound: {}", &[&e.to_string()]).into());
            return;
        }
    };
    ui.set_trim_playing(true);
    let cached = PREVIEW_PCM.with(|p| {
        p.borrow()
            .as_ref()
            .filter(|(f, r, _)| *f == file && *r == rate)
            .map(|(_, _, s)| s.clone())
    });
    if let Some(samples) = cached {
        start_preview(ui, Opened::Memory(samples), rate, trim);
        return;
    }
    let tick = PREVIEW_TICK.with(|t| *t.borrow());
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let result = stream::open(
            std::path::Path::new(&file),
            rate,
            trim.start_ms,
            trim.end_ms,
        );
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if PREVIEW_TICK.with(|t| *t.borrow()) != tick || !ui.get_trim_open() {
                return;
            }
            match result {
                Ok(opened) => {
                    if let Opened::Memory(samples) = &opened {
                        PREVIEW_PCM.with(|p| *p.borrow_mut() = Some((file, rate, samples.clone())));
                    }
                    start_preview(&ui, opened, rate, trim);
                }
                Err(e) => {
                    preview_ended(&ui);
                    ui.set_trim_error(decode_error_text(&e).into());
                }
            }
        });
    });
}

fn start_preview(ui: &AppWindow, opened: Opened, rate: u32, trim: Trim) {
    let frames = |ms: u32| (ms as u64 * rate as u64 / 1000) as usize;
    let result = match opened {
        Opened::Memory(samples) => with_preview_device(|dev| {
            let span = span_for(samples.len(), rate, trim);
            engine::preview(dev, engine::PreviewSource::Memory(&samples, rate, span))
        }),
        Opened::Stream(s) => with_preview_device(|dev| {
            let fades = (frames(trim.fade_in_ms), frames(trim.fade_out_ms));
            engine::preview(dev, engine::PreviewSource::Stream(s, fades.0, fades.1))
        }),
    };
    match result {
        Ok(p) => {
            PREVIEW.with(|s| *s.borrow_mut() = Some(p));
            let origin = trim.start_ms as i32;
            ui.set_trim_playhead(origin);
            let weak = ui.as_weak();
            PREVIEW_CLOCK.with(|t| {
                t.start(
                    slint::TimerMode::Repeated,
                    Duration::from_millis(33),
                    move || {
                        let Some(ui) = weak.upgrade() else {
                            return;
                        };
                        let state = PREVIEW
                            .with(|p| p.borrow().as_ref().map(|p| (p.position_ms(), p.finished())));
                        match state {
                            Some((pos, false)) => ui.set_trim_playhead(origin + pos as i32),
                            _ => {
                                stop_preview();
                                preview_ended(&ui);
                            }
                        }
                    },
                )
            });
        }
        Err(e) => {
            preview_ended(ui);
            ui.set_notice(i18n::trf("Could not preview the sound: {}", &[&e.to_string()]).into());
        }
    }
}

fn start_clip(ui: &AppWindow, id: i32, clip: Arc<[f32]>, rate: u32) {
    let span = span_for(clip.len(), rate, library::trim_of(id));
    start_voice(ui, id, |volume| Command::Play {
        id: id as usize,
        samples: clip,
        span,
        volume,
    });
}

fn start_stream(ui: &AppWindow, id: i32, stream: stream::Stream, trim: Trim) {
    let frames = |ms: u32| (ms as u64 * stream.rate as u64 / 1000) as usize;
    let span = Span::stream(
        stream.frames,
        frames(trim.fade_in_ms),
        frames(trim.fade_out_ms),
    );
    start_voice(ui, id, |volume| Command::PlayStream {
        id: id as usize,
        stream,
        span,
        volume,
    });
}

fn start_voice(ui: &AppWindow, id: i32, command: impl FnOnce(f32) -> Command) {
    let Some((_, _, volume)) = library::sound_info(id) else {
        return;
    };
    let mut blocks = playback_blocks();
    if let Err(cmd) = try_send(command(volume)) {
        if !rebuild_engine(ui) {
            return;
        }
        blocks = playback_blocks();
        if try_send(cmd).is_err() {
            return;
        }
    }
    STARTED.with(|s| s.borrow_mut().insert(id, blocks));
    overlay::poke(true);
    with_sounds(ui, |model| {
        set_row(model, id, |s| {
            s.playing = true;
            s.progress = 0.0;
        });
    });
    ensure_poll(ui);
}

fn play(ui: &AppWindow, id: i32, hold: bool) {
    let Some(rate) = engine_rate() else {
        ui.set_notice(tr("Sounds can only play while the audio is running.").into());
        return;
    };
    let cached = CLIPS.with(|c| {
        c.borrow()
            .get(&id)
            .filter(|(r, _)| *r == rate)
            .map(|(_, clip)| clip.clone())
    });
    if let Some(clip) = cached {
        start_clip(ui, id, clip, rate);
        return;
    }
    let Some(path) = PATHS.with(|p| p.borrow().get(&id).cloned()) else {
        return;
    };
    let name = library::sound_info(id).map(|i| i.0).unwrap_or_default();
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let trim = library::trim_of(id);
        let result = stream::open(&path, rate, trim.start_ms, trim.end_ms);
        let _ = weak.upgrade_in_event_loop(move |ui| match result {
            Ok(Opened::Stream(s)) => {
                if !hold || hotkeys::still_held(id) {
                    start_stream(&ui, id, s, trim);
                }
            }
            Ok(Opened::Memory(clip)) => {
                if let Some((_, old)) =
                    CLIPS.with(|c| c.borrow_mut().insert(id, (rate, clip.clone())))
                {
                    RETIRED.with(|r| r.borrow_mut().push(old));
                }
                if !hold || hotkeys::still_held(id) {
                    start_clip(&ui, id, clip, rate);
                }
            }
            Err(e) => ui.set_notice(
                i18n::trf("Could not play {}: {}", &[&name, &decode_error_text(&e)]).into(),
            ),
        });
    });
}

fn stop_all(ui: &AppWindow) {
    send(Command::StopAll);
    overlay::poke(false);
    with_sounds(ui, |model| {
        for i in 0..model.row_count() {
            let mut s = model.row_data(i).unwrap();
            if s.playing {
                s.playing = false;
                s.progress = 0.0;
                model.set_row_data(i, s);
            }
        }
    });
}

fn set_hear_myself(ui: &AppWindow, on: bool) {
    save_settings(|s| s.hear_myself = on);
    let device = if monitor_wanted() {
        fill_outputs(ui)
    } else {
        None
    };
    set_monitor(ui, device);
}

fn toggle_hear_myself(ui: &AppWindow) {
    let on = !SETTINGS.with(|s| s.borrow().hear_myself);
    ui.set_hear_myself(on);
    set_hear_myself(ui, on);
}

fn ensure_poll(ui: &AppWindow) {
    POLL.with(|poll| {
        if !poll.running() {
            let weak = ui.as_weak();
            poll.start(
                slint::TimerMode::Repeated,
                Duration::from_millis(50),
                move || {
                    if let Some(ui) = weak.upgrade() {
                        with_sounds(&ui, poll_playback);
                    }
                    overlay::poke(false);
                },
            );
        }
    });
}

fn playing_ids() -> Vec<i32> {
    ENGINE.with(|e| {
        e.borrow()
            .as_ref()
            .map(|e| e.playback.voices().map(|(id, _)| id as i32).collect())
            .unwrap_or_default()
    })
}

fn stop_sound(ui: &AppWindow, id: i32) {
    send(Command::Stop(id as usize));
    overlay::poke(false);
    with_sounds(ui, |m| {
        set_row(m, id, |s| {
            s.playing = false;
            s.progress = 0.0;
        })
    });
}

/// Mirrors the engine's playback snapshot into the list; stops itself when nothing plays.
fn poll_playback(model: &VecModel<SoundItem>) {
    let (blocks, voices): (u64, HashMap<i32, f32>) = ENGINE.with(|e| {
        e.borrow().as_ref().map_or((u64::MAX, HashMap::new()), |e| {
            (
                e.playback.blocks.load(std::sync::atomic::Ordering::Acquire),
                e.playback.voices().map(|(id, p)| (id as i32, p)).collect(),
            )
        })
    });
    let mut any = false;
    for i in 0..model.row_count() {
        let mut s = model.row_data(i).unwrap();
        if !s.playing {
            continue;
        }
        if let Some(p) = voices.get(&s.id) {
            any = true;
            if (s.progress - p).abs() > 0.002 {
                s.progress = *p;
                model.set_row_data(i, s);
            }
            continue;
        }
        let started = STARTED.with(|m| m.borrow().get(&s.id).copied().unwrap_or(0));
        if blocks > started.saturating_add(1) {
            s.playing = false;
            s.progress = 0.0;
            model.set_row_data(i, s);
        } else {
            any = true;
        }
    }
    if !any {
        RETIRED.with(|r| r.borrow_mut().clear());
        POLL.with(|p| p.stop());
    }
}

fn open_url(url: &str) {
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(url).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

const LANGUAGES: [&str; 3] = ["auto", i18n::LANGS[0], i18n::LANGS[1]];

fn apply_language(setting: &str) {
    i18n::apply(i18n::resolve(setting, &mixcue_platform::system_language()));
}

fn main() -> Result<(), slint::PlatformError> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = mixcue_platform::run_elevated_task(&args) {
        std::process::exit(code);
    }
    mixcue_platform::update::wait_for_previous(&args);
    i18n::init();
    let ui = AppWindow::new()?;
    let language = SETTINGS.with(|s| s.borrow().language.clone());
    apply_language(&language);
    ui.set_language_index(LANGUAGES.iter().position(|l| *l == language).unwrap_or(0) as i32);

    let level = Levels::default();
    let quiet = Rc::new(RefCell::new(QuietWatch::default()));
    let vendor = mixcue_platform::virtual_mic_vendor();
    if let Some(v) = vendor {
        ui.set_vendor_name(v.name.into());
    }
    SETTINGS.with(|s| {
        let s = s.borrow();
        ui.set_mic_volume(gain::db_to_slider(s.mic_gain_db));
        ui.set_mic_gain_text(gain::db_label(s.mic_gain_db).into());
        ui.set_auto_gain(s.auto_gain);
        ui.set_hear_myself(s.hear_myself);
        ui.set_hear_sounds(s.hear_sounds);
    });
    show_mic(&ui, &mixcue_platform::ensure_virtual_mic(), &level);
    ui.set_overlay_available(overlay::available());
    let overlay_settings = SETTINGS.with(|s| s.borrow().overlay.clone());
    if let Some(o) = overlay::init(overlay_settings, ui.window().scale_factor(), any_playing) {
        save_settings(|s| s.overlay = o);
    }
    let weak = ui.as_weak();
    overlay::on_monitors(move |mons| {
        SCREENS.with(|m| *m.borrow_mut() = mons);
        if let Some(ui) = weak.upgrade() {
            show_overlay_settings(&ui, &SETTINGS.with(|s| s.borrow().overlay.clone()));
        }
    });
    let weak = ui.as_weak();
    ui.on_overlay_screen_selected(move |i| {
        let Some(ui) = weak.upgrade() else { return };
        let Some(i) = usize::try_from(i).ok() else {
            return;
        };
        let screen = match i.checked_sub(1) {
            None => OverlayScreen::Follow,
            Some(i) => match SCREENS.with(|m| m.borrow().get(i).map(|m| m.id.clone())) {
                Some(id) => OverlayScreen::Fixed(id),
                None => return,
            },
        };
        change_overlay(&ui, true, |o| o.screen = screen);
    });
    let overlay_save = Rc::new(slint::Timer::default());
    let weak = ui.as_weak();
    ui.on_overlay_enabled_toggled(move |on| {
        let Some(ui) = weak.upgrade() else { return };
        if !on {
            overlay::set_adjusting(false);
            ui.set_overlay_adjusting(false);
        }
        change_overlay(&ui, true, |o| o.enabled = on);
    });
    let weak = ui.as_weak();
    ui.on_overlay_mode_selected(move |i| {
        let Some(ui) = weak.upgrade() else { return };
        change_overlay(&ui, true, |o| {
            o.mode = if i == 0 {
                OverlayMode::Always
            } else {
                OverlayMode::WhilePlaying
            }
        });
    });
    let weak = ui.as_weak();
    let t = overlay_save.clone();
    ui.on_overlay_size_changed(move |v| {
        let Some(ui) = weak.upgrade() else { return };
        change_overlay(&ui, false, |o| o.size = from_slider(v, MIN_SIZE, MAX_SIZE));
        t.start(
            slint::TimerMode::SingleShot,
            Duration::from_millis(500),
            || save_settings(|_| {}),
        );
    });
    let weak = ui.as_weak();
    let t = overlay_save.clone();
    ui.on_overlay_opacity_changed(move |v| {
        let Some(ui) = weak.upgrade() else { return };
        change_overlay(&ui, false, |o| {
            o.opacity = from_slider(v, MIN_OPACITY, MAX_OPACITY)
        });
        t.start(
            slint::TimerMode::SingleShot,
            Duration::from_millis(500),
            || save_settings(|_| {}),
        );
    });
    let weak = ui.as_weak();
    ui.on_overlay_adjust(move |on| {
        let Some(ui) = weak.upgrade() else { return };
        ui.set_overlay_adjusting(on);
        if let Some(p) = overlay::set_adjusting(on) {
            change_overlay(&ui, true, |o| {
                o.anchor = p.anchor;
                o.screen = p.screen;
            });
        }
    });
    let weak = ui.as_weak();
    ui.on_overlay_corner(move |i| {
        let Some(ui) = weak.upgrade() else { return };
        overlay::set_adjusting(false);
        ui.set_overlay_adjusting(false);
        if let Some(anchor) = overlay::corner_anchor(i) {
            change_overlay(&ui, true, |o| o.anchor = anchor);
        }
    });

    let weak = ui.as_weak();
    let l = level.clone();
    ui.on_install_mic(move || {
        if let Some(ui) = weak.upgrade() {
            install(&ui, l.clone());
        }
    });
    let weak = ui.as_weak();
    let l = level.clone();
    ui.on_rename_mic(move || {
        if let Some(ui) = weak.upgrade() {
            rename_mic(&ui, l.clone());
        }
    });
    let weak = ui.as_weak();
    ui.on_rename_dismissed(move || {
        if let Some(ui) = weak.upgrade() {
            ui.set_rename_offer(false);
        }
        save_settings(|s| s.rename_mic_dismissed = true);
    });
    let weak = ui.as_weak();
    let l = level.clone();
    ui.on_mic_selected(move |i| {
        let Some(ui) = weak.upgrade() else { return };
        let Some(name) = ui.get_mics().row_data(i as usize) else {
            return;
        };
        save_settings(|s| s.microphone = Some(name.to_string()));
        ui.set_mic_index(i);
        if let Some(mic) = MIC.with(|m| m.borrow().clone()) {
            start_engine(&ui, &mic, &l);
        }
    });
    let volume_save = Rc::new(slint::Timer::default());
    let weak = ui.as_weak();
    let q = quiet.clone();
    ui.on_mic_volume_changed(move |v| {
        let db = gain::slider_to_db(v);
        send(Command::MicGain(gain::db_to_lin(db)));
        if let Some(ui) = weak.upgrade() {
            ui.set_mic_gain_text(gain::db_label(db).into());
        }
        q.borrow_mut().reset();
        SETTINGS.with(|s| s.borrow_mut().mic_gain_db = db);
        volume_save.start(
            slint::TimerMode::SingleShot,
            Duration::from_millis(500),
            || save_settings(|_| {}),
        );
    });
    let weak = ui.as_weak();
    ui.on_hear_myself_toggled(move |on| {
        if let Some(ui) = weak.upgrade() {
            set_hear_myself(&ui, on);
        }
    });
    let weak = ui.as_weak();
    ui.on_hear_sounds_toggled(move |on| {
        let Some(ui) = weak.upgrade() else { return };
        save_settings(|s| s.hear_sounds = on);
        let device = if monitor_wanted() {
            fill_outputs(&ui)
        } else {
            None
        };
        set_monitor(&ui, device);
    });
    let weak = ui.as_weak();
    ui.on_output_selected(move |i| {
        let Some(ui) = weak.upgrade() else { return };
        let Some(device) = OUTPUTS.with(|o| o.borrow().get(i as usize).cloned()) else {
            return;
        };
        save_settings(|s| s.monitor_output = Some(device.id.clone()));
        ui.set_output_index(i);
        set_monitor(&ui, Some(device));
    });
    let q = quiet.clone();
    ui.on_auto_gain_toggled(move |on| {
        send(Command::AutoGain(on));
        q.borrow_mut().reset();
        save_settings(|s| s.auto_gain = on);
    });

    library::setup(&ui);
    let weak = ui.as_weak();
    ui.on_play(move |id| {
        if let Some(ui) = weak.upgrade() {
            play(&ui, id, false);
        }
    });
    let weak = ui.as_weak();
    ui.on_stop(move |id| {
        if let Some(ui) = weak.upgrade() {
            stop_sound(&ui, id);
        }
    });
    let weak = ui.as_weak();
    ui.on_stop_all(move || {
        if let Some(ui) = weak.upgrade() {
            stop_all(&ui);
        }
    });
    let weak = ui.as_weak();
    ui.on_set_volume(move |id, v| {
        send(Command::SoundVolume {
            id: id as usize,
            volume: v,
        });
        if let Some(ui) = weak.upgrade() {
            library::set_volume(&ui, id, v);
        }
    });
    let weak = ui.as_weak();
    ui.on_set_mode(move |id, m| {
        if let Some(ui) = weak.upgrade() {
            library::set_mode(&ui, id, m);
        }
    });
    hotkeys::setup(&ui);
    updates::setup(&ui, &args);

    let fast = Rc::new(slint::Timer::default());
    let fast_weak = Rc::downgrade(&fast);
    let weak = ui.as_weak();
    let l = level.clone();
    let meter_tick = move || {
        let Some(ui) = weak.upgrade() else { return };
        let peak = meter_position(l.out.take());
        let shown = ui.get_mic_level();
        let next = if peak >= shown {
            peak
        } else {
            (shown - 0.03).max(peak)
        };
        let next = if next < 0.01 { 0.0 } else { next };
        if next != shown {
            ui.set_mic_level(next);
        }
        if next == 0.0 {
            if let Some(t) = fast_weak.upgrade() {
                t.stop();
            }
        }
    };
    let idle = slint::Timer::default();
    let weak = ui.as_weak();
    let f = fast.clone();
    let mut ticks = 0u32;
    idle.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(250),
        move || {
            let Some(ui) = weak.upgrade() else { return };
            ticks = ticks.wrapping_add(1);
            watchdog(&ui, ticks);
            let watching = ENGINE.with(|e| e.borrow().is_some())
                && SETTINGS.with(|s| {
                    let s = s.borrow();
                    !s.auto_gain && s.mic_gain_db > gain::MIN_DB
                });
            if quiet.borrow_mut().update(level.mic.take(), 0.25, watching) {
                ui.set_notice(
                    tr("Your microphone is very quiet. Raise the gain or turn on Auto gain.")
                        .into(),
                );
            }
            if f.running() || !ui.window().is_visible() || ui.window().is_minimized() {
                return;
            }
            if level.out.take() >= 0.01 {
                let tick = meter_tick.clone();
                f.start(slint::TimerMode::Repeated, Duration::from_millis(50), tick);
            }
        },
    );
    let weak = ui.as_weak();
    ui.on_language_selected(move |i| {
        let Some(code) = LANGUAGES.get(i as usize) else {
            return;
        };
        apply_language(code);
        save_settings(|s| s.language = code.to_string());
        if let Some(ui) = weak.upgrade() {
            ui.set_language_index(i);
        }
    });
    let weak = ui.as_weak();
    ui.on_default_mic_toggled(move |on| {
        if let Some(ui) = weak.upgrade() {
            set_default_mic(&ui, on);
        }
    });
    ui.on_open_vendor(move || {
        if let Some(v) = vendor {
            open_url(v.url);
        }
    });

    ui.run()?;
    hotkeys::shutdown();
    library::save_now();
    SETTINGS.with(|s| {
        let _ = s.borrow().save();
    });
    ENGINE.with(|s| s.borrow_mut().take());
    mixcue_platform::release_virtual_mic();
    Ok(())
}

/// Maps a linear peak to the meter's 0..1 scale on a -60..0 dBFS range.
fn meter_position(peak: f32) -> f32 {
    if peak <= 0.001 {
        return 0.0;
    }
    ((20.0 * peak.log10() + 60.0) / 60.0).clamp(0.0, 1.0)
}
