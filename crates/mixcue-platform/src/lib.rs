#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as imp;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as imp;

mod devices;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VirtualMic {
    /// `source` is what the user picks as microphone in other apps. `output` is the audio device
    /// name prefix MixCue writes to (None: the default output, already routed by the platform).
    /// `exclude_inputs` must never be captured as the real mic, or the signal would loop.
    Ready { source: String, output: Option<String>, exclude_inputs: Vec<String> },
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

pub fn release_virtual_mic() {
    imp::release_virtual_mic()
}

/// System UI language as a locale string, e.g. "pt-BR" or "en_US.UTF-8".
pub fn system_language() -> String {
    imp::system_language()
}
