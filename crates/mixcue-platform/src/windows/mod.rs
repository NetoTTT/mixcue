mod audiosrv;
mod elevate;
mod endpoints;
pub mod hotkeys;
pub mod overlay;
mod vbcable;

use crate::{InstallError, InstallStep, Vendor, VirtualMic};
use endpoints::{Endpoint, Flow};

/// Name the virtual mic gets in every app's device list ("MixCue (VB-Audio Virtual Cable)").
const MIC_NAME: &str = "MixCue";
const DRIVER: &str = "VB-Audio Virtual Cable";
const VENDOR_DRIVER: &str = "VB-Audio";
/// Driver name the capture endpoint gets after the elevated rename.
const RENAMED_DRIVER: &str = "MixCue Input (VBC)";
pub const INSTALL_ARG: &str = "--install-cable";
const RENAME_ARG: &str = "--rename-mic";

fn is_virtual_driver(driver: &str) -> bool {
    driver.contains(VENDOR_DRIVER) || driver == RENAMED_DRIVER
}

fn is_cable_endpoint(name: &str, driver: &str) -> bool {
    (driver == DRIVER || driver == RENAMED_DRIVER) && !name.contains("16")
}

fn is_virtual(e: &Endpoint) -> bool {
    is_virtual_driver(&e.driver)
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
        .filter(|e| is_cable_endpoint(&e.name, &e.driver))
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

fn rename_capture() -> bool {
    match cable(Flow::Capture) {
        Some(e) if e.driver == RENAMED_DRIVER => true,
        Some(e) => match endpoints::set_interface_name(&e.id, Flow::Capture, RENAMED_DRIVER) {
            Some(true) => {
                audiosrv::restart();
                true
            }
            Some(false) => true,
            None => false,
        },
        None => false,
    }
}

pub fn virtual_mic_renamable() -> bool {
    cable(Flow::Capture).is_some_and(|e| e.driver != RENAMED_DRIVER)
}

pub fn rename_virtual_mic() -> Result<bool, InstallError> {
    let exe = std::env::current_exe().map_err(|e| InstallError::Setup(e.to_string()))?;
    let dir = exe.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let code = elevate::run_and_wait(&exe, RENAME_ARG, &dir)?;
    Ok(code == 0)
}

pub fn run_elevated_task(args: &[String]) -> Option<i32> {
    match args.first().map(String::as_str) {
        Some(RENAME_ARG) => Some(if rename_capture() { 0 } else { 1 }),
        Some(INSTALL_ARG) => {
            let code = vbcable::run_verified_setup();
            if code != 0 {
                return Some(code);
            }
            for _ in 0..20 {
                if cable(Flow::Capture).is_some() {
                    return Some(if rename_capture() { 0 } else { 1 });
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            Some(1)
        }
        _ => None,
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cable_matches_before_and_after_rename() {
        assert!(is_cable_endpoint(
            "CABLE Output (VB-Audio Virtual Cable)",
            DRIVER
        ));
        assert!(is_cable_endpoint(
            "MixCue (MixCue Input (VBC))",
            RENAMED_DRIVER
        ));
        assert!(!is_cable_endpoint(
            "CABLE In 16ch (VB-Audio Virtual Cable)",
            DRIVER
        ));
        assert!(!is_cable_endpoint(
            "Microphone (Realtek)",
            "Realtek High Definition Audio"
        ));
    }

    #[test]
    fn virtual_matches_before_and_after_rename() {
        assert!(is_virtual_driver(DRIVER));
        assert!(is_virtual_driver("VB-Audio Cable A"));
        assert!(is_virtual_driver(RENAMED_DRIVER));
        assert!(!is_virtual_driver("Logitech USB Headset"));
    }
}
