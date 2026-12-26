#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

slint::include_modules!();

use mixcue_platform::VirtualMic;

fn main() -> Result<(), slint::PlatformError> {
    let ui = AppWindow::new()?;
    let status = match mixcue_platform::ensure_virtual_mic() {
        VirtualMic::Ready { source, .. } => format!("ready ({source})"),
        VirtualMic::Missing { hint } => format!("missing: {hint}"),
    };
    ui.set_mic_status(status.into());
    ui.run()?;
    mixcue_platform::release_virtual_mic();
    Ok(())
}
