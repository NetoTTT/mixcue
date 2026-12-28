mod elevate;
mod endpoints;
mod vbcable;

use crate::{InstallError, InstallStep, Vendor, VirtualMic};
use endpoints::{Endpoint, Flow};

/// Name the virtual mic gets in every app's device list ("MixCue (VB-Audio Virtual Cable)").
const MIC_NAME: &str = "MixCue";
const DRIVER: &str = "VB-Audio Virtual Cable";
const VENDOR_DRIVER: &str = "VB-Audio";

fn is_virtual(e: &Endpoint) -> bool {
    e.driver.contains(VENDOR_DRIVER)
}

fn first_real(flow: Flow) -> Option<Endpoint> {
    endpoints::list(flow).into_iter().find(|e| !is_virtual(e))
}

/// If the default output is the cable, nothing the user plays would be heard; move it to a real device.
fn protect_output() -> Option<String> {
    let all = endpoints::list(Flow::Render);
    let on_cable = |id: &Option<String>| {
        id.as_ref()
            .is_some_and(|id| all.iter().any(|e| &e.id == id && is_virtual(e)))
    };
    let (console, comm) = endpoints::defaults(Flow::Render);
    let (fix_console, fix_comm) = (on_cable(&console), on_cable(&comm));
    if !fix_console && !fix_comm {
        return None;
    }
    let real = all.iter().find(|e| !is_virtual(e))?;
    endpoints::set_defaults(
        fix_console.then_some(real.id.as_str()),
        fix_comm.then_some(real.id.as_str()),
    )
    .ok()?;
    Some(real.name.clone())
}

fn cable(flow: Flow) -> Option<Endpoint> {
    let mut found: Vec<Endpoint> = endpoints::list(flow)
        .into_iter()
        .filter(|e| e.driver == DRIVER && !e.name.contains("16"))
        .collect();
    found.sort_by_key(|e| e.name.is_empty());
    found.into_iter().next()
}

fn detect() -> Option<VirtualMic> {
    let sink = cable(Flow::Render)?;
    let mut source = cable(Flow::Capture)?;
    if !source.name.starts_with(MIC_NAME) && endpoints::rename(&source.id, MIC_NAME) {
        source = cable(Flow::Capture).unwrap_or(source);
    }
    let mut exclude_inputs: Vec<String> = endpoints::list(Flow::Capture)
        .into_iter()
        .filter(is_virtual)
        .map(|e| e.name)
        .collect();
    if !exclude_inputs.contains(&source.name) {
        exclude_inputs.push(source.name.clone());
    }
    Some(VirtualMic::Ready {
        exclude_inputs,
        source: source.name,
        output: Some(sink.name),
        moved_output: None,
    })
}

pub fn ensure_virtual_mic() -> VirtualMic {
    match detect() {
        Some(VirtualMic::Ready {
            source,
            output,
            exclude_inputs,
            ..
        }) => VirtualMic::Ready {
            source,
            output,
            exclude_inputs,
            moved_output: protect_output(),
        },
        _ => VirtualMic::Missing { installable: true },
    }
}

pub fn set_virtual_mic_default(
    enable: bool,
    previous: Option<&str>,
) -> Result<Option<String>, String> {
    let mics = endpoints::list(Flow::Capture);
    if enable {
        let cable = cable(Flow::Capture).ok_or("virtual microphone not found")?;
        let (current, _) = endpoints::defaults(Flow::Capture);
        let previous = current.filter(|id| mics.iter().any(|e| &e.id == id && !is_virtual(e)));
        endpoints::set_defaults(Some(&cable.id), Some(&cable.id)).map_err(|e| e.message())?;
        Ok(previous)
    } else {
        let target = previous
            .and_then(|p| mics.iter().find(|e| e.id == p && !is_virtual(e)).cloned())
            .or_else(|| first_real(Flow::Capture))
            .ok_or("no other microphone found")?;
        endpoints::set_defaults(Some(&target.id), Some(&target.id)).map_err(|e| e.message())?;
        Ok(None)
    }
}

pub fn install_virtual_mic(progress: &dyn Fn(InstallStep)) -> Result<VirtualMic, InstallError> {
    let (out_console, out_comm) = endpoints::defaults(Flow::Render);
    let (in_console, in_comm) = endpoints::defaults(Flow::Capture);
    vbcable::install(progress)?;
    progress(InstallStep::Detecting);
    for _ in 0..20 {
        if cable(Flow::Render).is_some() && cable(Flow::Capture).is_some() {
            // The VB-Cable setup makes the cable the system default; give the user's devices back.
            let _ = endpoints::set_defaults(out_console.as_deref(), out_comm.as_deref());
            let _ = endpoints::set_defaults(in_console.as_deref(), in_comm.as_deref());
            return detect().ok_or(InstallError::NotDetected);
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    Err(InstallError::NotDetected)
}

pub fn release_virtual_mic() {}

pub fn monitor_outputs() -> (Vec<crate::OutputDevice>, Option<String>) {
    let real: Vec<Endpoint> = endpoints::list(Flow::Render)
        .into_iter()
        .filter(|e| !is_virtual(e))
        .collect();
    let (console, _) = endpoints::defaults(Flow::Render);
    let default = console.and_then(|id| real.iter().find(|e| e.id == id).map(|e| e.name.clone()));
    let list = real
        .into_iter()
        .map(|e| crate::OutputDevice {
            id: e.name.clone(),
            name: e.name,
        })
        .collect();
    (list, default)
}

pub fn with_monitor_output<R>(id: &str, open: impl FnOnce(Option<&str>) -> R) -> R {
    open(Some(id))
}

pub fn vendor() -> Option<Vendor> {
    Some(vbcable::VENDOR)
}

pub fn system_language() -> String {
    use windows::Win32::Globalization::GetUserDefaultLocaleName;
    let mut buf = [0u16; 85];
    let n = unsafe { GetUserDefaultLocaleName(&mut buf) };
    String::from_utf16_lossy(&buf[..(n.max(1) - 1) as usize])
}
