//! Creates the virtual mic with `pactl` (PulseAudio or PipeWire-pulse): a null sink receives
//! MixCue's output and a remap source over its monitor is what apps see as a microphone.

use crate::{InstallError, InstallStep, Vendor, VirtualMic};
use std::process::Command;

const SINK: &str = "mixcue_sink";
const SOURCE: &str = "mixcue_mic";

fn pactl(args: &[&str]) -> Option<String> {
    let out = Command::new("pactl").args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn has(kind: &str, name: &str) -> bool {
    pactl(&["list", "short", kind])
        .is_some_and(|s| s.lines().any(|l| l.split('\t').nth(1) == Some(name)))
}

pub fn ensure_virtual_mic() -> VirtualMic {
    if pactl(&["info"]).is_none() {
        return VirtualMic::Missing { installable: false };
    }
    if !has("sinks", SINK) {
        let props = format!("sink_name={SINK}");
        pactl(&["load-module", "module-null-sink", &props, "sink_properties=device.description=MixCue-Sink"]);
    }
    if !has("sources", SOURCE) {
        let master = format!("master={SINK}.monitor");
        let name = format!("source_name={SOURCE}");
        pactl(&["load-module", "module-remap-source", &master, &name, "source_properties=device.description=MixCue-Mic"]);
    }
    if has("sinks", SINK) && has("sources", SOURCE) {
        // libpulse reads this when cpal opens "default", so MixCue's output lands in the sink.
        std::env::set_var("PULSE_SINK", SINK);
        VirtualMic::Ready { source: "MixCue-Mic".into(), output: None, exclude_inputs: Vec::new() }
    } else {
        VirtualMic::Missing { installable: false }
    }
}

pub fn install_virtual_mic(_: &dyn Fn(InstallStep)) -> Result<VirtualMic, InstallError> {
    Err(InstallError::Unsupported)
}

pub fn vendor() -> Option<Vendor> {
    None
}

pub fn release_virtual_mic() {
    let Some(mods) = pactl(&["list", "short", "modules"]) else { return };
    for l in mods.lines().filter(|l| l.contains(SINK) || l.contains(SOURCE)) {
        if let Some(id) = l.split('\t').next() {
            pactl(&["unload-module", id]);
        }
    }
}

pub fn system_language() -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.is_empty())
        .unwrap_or_default()
}
