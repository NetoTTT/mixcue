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
