#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod i18n;

slint::include_modules!();

use i18n::tr;
use mixcue_core::engine::{self, Engine};
use mixcue_core::Settings;
use mixcue_platform::{InstallError, InstallStep, VirtualMic};
use std::cell::RefCell;

thread_local! {
    static ENGINE: RefCell<Option<Engine>> = const { RefCell::new(None) };
    static SETTINGS: RefCell<Settings> = RefCell::new(Settings::load());
}

fn start_engine(ui: &AppWindow, mic: &VirtualMic) {
    let VirtualMic::Ready { output, exclude_inputs, .. } = mic else { return };
    let exclude: Vec<&str> = exclude_inputs.iter().map(String::as_str).collect();
    match engine::start(output.as_deref(), &exclude) {
        Ok(e) => {
            ui.set_status(i18n::trf("Your microphone ({}) is being sent through MixCue.", &[&e.input_name]).into());
            ENGINE.with(|s| *s.borrow_mut() = Some(e));
        }
        Err(e) => ui.set_status(i18n::trf("Audio could not start: {}", &[&e.to_string()]).into()),
    }
}

fn show_mic(ui: &AppWindow, mic: &VirtualMic) {
    match mic {
        VirtualMic::Ready { source, moved_output, .. } => {
            ui.set_mic_state(MicState::Ready);
            ui.set_mic_name(source.into());
            start_engine(ui, mic);
            if let Some(name) = moved_output {
                ui.set_notice(i18n::trf("Your sound output was set to the virtual cable; it was moved back to {}.", &[name]).into());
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

fn install(ui: &AppWindow) {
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
            Ok(mic) => show_mic(&ui, &mic),
            Err(e) => {
                ui.set_status(error_text(&e).into());
                ui.set_mic_state(MicState::Missing);
            }
        });
    });
}

fn open_url(url: &str) {
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(url).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

fn main() -> Result<(), slint::PlatformError> {
    i18n::init();
    let ui = AppWindow::new()?;
    i18n::apply(i18n::resolve("auto", &mixcue_platform::system_language()));

    let vendor = mixcue_platform::virtual_mic_vendor();
    if let Some(v) = vendor {
        ui.set_vendor_name(v.name.into());
    }
    show_mic(&ui, &mixcue_platform::ensure_virtual_mic());

    let weak = ui.as_weak();
    ui.on_install_mic(move || {
        if let Some(ui) = weak.upgrade() {
            install(&ui);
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
    ENGINE.with(|s| s.borrow_mut().take());
    mixcue_platform::release_virtual_mic();
    Ok(())
}
