#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod i18n;

slint::include_modules!();

use mixcue_platform::VirtualMic;

fn main() -> Result<(), slint::PlatformError> {
    i18n::init();
    let ui = AppWindow::new()?;
    i18n::apply(i18n::resolve("auto", &mixcue_platform::system_language()));
    let status = match mixcue_platform::ensure_virtual_mic() {
        VirtualMic::Ready { source, .. } => i18n::trf("ready ({})", &[&source]),
        VirtualMic::Missing { hint } => i18n::trf("missing: {}", &[&hint]),
    };
    ui.set_mic_status(i18n::trf("Virtual mic: {}", &[&status]).into());
    ui.run()?;
    mixcue_platform::release_virtual_mic();
    Ok(())
}
