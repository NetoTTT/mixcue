mod elevate;
mod vbcable;

use crate::{devices, InstallError, InstallStep, Vendor, VirtualMic};

const SINK: &str = "CABLE Input";
const SOURCE: &str = "CABLE Output";

fn detect() -> Option<VirtualMic> {
    let sink = devices::output_names().into_iter().find(|n| n.starts_with(SINK))?;
    let source = devices::input_names().into_iter().find(|n| n.starts_with(SOURCE))?;
    Some(VirtualMic::Ready { sink, source })
}

pub fn ensure_virtual_mic() -> VirtualMic {
    detect().unwrap_or(VirtualMic::Missing { installable: true })
}

pub fn install_virtual_mic(progress: &dyn Fn(InstallStep)) -> Result<VirtualMic, InstallError> {
    vbcable::install(progress)?;
    progress(InstallStep::Detecting);
    for _ in 0..20 {
        if let Some(mic) = detect() {
            return Ok(mic);
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    Err(InstallError::NotDetected)
}

pub fn release_virtual_mic() {}

pub fn vendor() -> Option<Vendor> {
    Some(vbcable::VENDOR)
}

pub fn system_language() -> String {
    use windows::Win32::Globalization::GetUserDefaultLocaleName;
    let mut buf = [0u16; 85];
    let n = unsafe { GetUserDefaultLocaleName(&mut buf) };
    String::from_utf16_lossy(&buf[..(n.max(1) - 1) as usize])
}
