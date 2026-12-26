mod elevate;
mod endpoints;
mod vbcable;

use crate::{InstallError, InstallStep, Vendor, VirtualMic};
use endpoints::{Endpoint, Flow};

/// Name the virtual mic gets in every app's device list ("MixCue (VB-Audio Virtual Cable)").
const MIC_NAME: &str = "MixCue";
const DRIVER: &str = "VB-Audio Virtual Cable";

fn cable(flow: Flow) -> Option<Endpoint> {
    let mut found: Vec<Endpoint> = endpoints::list(flow).into_iter().filter(|e| e.driver == DRIVER && !e.name.contains("16")).collect();
    found.sort_by_key(|e| e.name.is_empty());
    found.into_iter().next()
}

fn detect() -> Option<VirtualMic> {
    let sink = cable(Flow::Render)?;
    let mut source = cable(Flow::Capture)?;
    if !source.name.starts_with(MIC_NAME) && endpoints::rename(&source.id, MIC_NAME) {
        source = cable(Flow::Capture).unwrap_or(source);
    }
    Some(VirtualMic::Ready { exclude_inputs: vec![source.name.clone()], source: source.name, output: Some(sink.name) })
}

pub fn ensure_virtual_mic() -> VirtualMic {
    detect().unwrap_or(VirtualMic::Missing { installable: true })
}

pub fn install_virtual_mic(progress: &dyn Fn(InstallStep)) -> Result<VirtualMic, InstallError> {
    let (out_console, out_comm) = endpoints::defaults(Flow::Render);
    let (in_console, in_comm) = endpoints::defaults(Flow::Capture);
    vbcable::install(progress)?;
    progress(InstallStep::Detecting);
    for _ in 0..20 {
        if cable(Flow::Render).is_some() && cable(Flow::Capture).is_some() {
            // The VB-Cable setup makes the cable the system default; give the user's devices back.
            endpoints::set_defaults(out_console.as_deref(), out_comm.as_deref());
            endpoints::set_defaults(in_console.as_deref(), in_comm.as_deref());
            return detect().ok_or(InstallError::NotDetected);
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
