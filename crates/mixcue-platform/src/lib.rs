#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as imp;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as imp;

mod devices;
pub mod hotkeys;
pub mod update;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VirtualMic {
    /// `source` is what the user picks as microphone in other apps. `output` is the audio device
    /// name prefix MixCue writes to (None: the default output, already routed by the platform).
    /// `exclude_inputs` must never be captured as the real mic, or the signal would loop.
    /// `moved_output`: the system output was the virtual cable and was moved to this real device.
    Ready {
        source: String,
        output: Option<String>,
        exclude_inputs: Vec<String>,
        moved_output: Option<String>,
    },
    /// `installable`: `install_virtual_mic` can set it up for the user.
    Missing { installable: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Vendor {
    pub name: &'static str,
    pub url: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallStep {
    Downloading,
    Verifying,
    Extracting,
    /// The OS is showing its own prompts (UAC, driver consent).
    WaitingForUser,
    Detecting,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallError {
    Unsupported,
    Download(String),
    ChecksumMismatch,
    Extract(String),
    Cancelled,
    Setup(String),
    NotDetected,
}

pub fn ensure_virtual_mic() -> VirtualMic {
    imp::ensure_virtual_mic()
}

/// Blocking; run it off the UI thread. `progress` is called on the calling thread.
pub fn install_virtual_mic(progress: &dyn Fn(InstallStep)) -> Result<VirtualMic, InstallError> {
    imp::install_virtual_mic(progress)
}

/// Third-party product that provides the virtual mic, for attribution in the UI.
pub fn virtual_mic_vendor() -> Option<Vendor> {
    imp::vendor()
}

/// Makes the virtual mic the system default microphone, or gives the default back.
/// Enabling returns the previous default to remember (None if it already was the virtual mic);
/// disabling restores `previous` if it still exists, else the first real microphone.
pub fn set_virtual_mic_default(
    enable: bool,
    previous: Option<&str>,
) -> Result<Option<String>, String> {
    imp::set_virtual_mic_default(enable, previous)
}

/// True when the virtual mic still shows the vendor's device name and a rename is possible.
pub fn virtual_mic_renamable() -> bool {
    imp::virtual_mic_renamable()
}

/// Blocking; asks the OS for administrator rights once. Ok(false): it ran but the name did not change.
pub fn rename_virtual_mic() -> Result<bool, InstallError> {
    imp::rename_virtual_mic()
}

/// Handles the hidden command line MixCue relaunches itself with to do privileged work.
/// Returns the exit code when `args` (without the program name) was such a task.
pub fn run_elevated_task(args: &[String]) -> Option<i32> {
    imp::run_elevated_task(args)
}

pub fn release_virtual_mic() {
    imp::release_virtual_mic()
}

/// System UI language as a locale string, e.g. "pt-BR" or "en_US.UTF-8".
pub fn system_language() -> String {
    imp::system_language()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputDevice {
    pub id: String,
    pub name: String,
}

/// Real playback devices for hearing yourself (virtual cables and the MixCue sink left out),
/// and the id of the system default among them.
pub fn monitor_outputs() -> (Vec<OutputDevice>, Option<String>) {
    imp::monitor_outputs()
}

/// Runs `open` with the audio device name prefix to open for `id` (None: the default output),
/// with the process routed so the default output reaches `id` while it runs.
pub fn with_monitor_output<R>(id: &str, open: impl FnOnce(Option<&str>) -> R) -> R {
    imp::with_monitor_output(id, open)
}

/// Real microphones, leaving out any whose name starts with one of `exclude`.
pub fn microphone_names(exclude: &[String]) -> Vec<String> {
    let mut v: Vec<String> = devices::input_names()
        .into_iter()
        .filter(|n| !exclude.iter().any(|e| n.starts_with(e.as_str())))
        .collect();
    v.dedup();
    v
}

/// False where a click-through overlay cannot be shown, such as a Wayland session.
pub fn overlay_available() -> bool {
    imp::overlay::available()
}

#[derive(Debug, Clone, PartialEq)]
pub struct MonitorInfo {
    pub id: String,
    /// Work area as `(x, y, width, height)` in physical pixels.
    pub area: (i32, i32, i32, i32),
    /// None where the platform has no per-monitor scale.
    pub scale: Option<f32>,
    pub primary: bool,
}

/// Always-on-top, click-through, non-activating window showing a premultiplied BGRA square.
pub struct Overlay(imp::overlay::Overlay);

impl Overlay {
    /// `on_screens` runs on the UI thread when monitors, DPI or (while watching) the foreground
    /// window change. It must not call back into this overlay synchronously.
    pub fn new(on_screens: fn()) -> Option<Overlay> {
        imp::overlay::Overlay::new(on_screens).map(Overlay)
    }

    /// Shows `bgra` (`size` x `size`, premultiplied) with its top-left corner at `pos`.
    /// While interactive, the position the user dragged it to is kept.
    pub fn update(&mut self, size: u32, bgra: &[u8], pos: (i32, i32), alpha: u8) {
        self.0.update(size, bgra, pos, alpha)
    }

    pub fn hide(&mut self) {
        self.0.hide()
    }

    /// Interactive: takes the mouse so it can be dragged. Otherwise clicks pass through.
    pub fn set_interactive(&mut self, on: bool) {
        self.0.set_interactive(on)
    }

    pub fn position(&self) -> Option<(i32, i32)> {
        self.0.position()
    }

    pub fn monitors(&self) -> Vec<MonitorInfo> {
        self.0.monitors()
    }

    /// Id of the monitor showing the foreground window.
    pub fn active_monitor(&self) -> Option<String> {
        self.0.active_monitor()
    }

    /// Also calls `on_screens` when the foreground window changes.
    pub fn watch_foreground(&mut self, on: bool) {
        self.0.watch_foreground(on)
    }
}
