#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as imp;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as imp;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VirtualMic {
    Ready { sink: String, source: String },
    Missing { hint: String },
}

pub fn ensure_virtual_mic() -> VirtualMic {
    imp::ensure_virtual_mic()
}

pub fn release_virtual_mic() {
    imp::release_virtual_mic()
}

/// System UI language as a locale string, e.g. "pt-BR" or "en_US.UTF-8".
pub fn system_language() -> String {
    imp::system_language()
}
