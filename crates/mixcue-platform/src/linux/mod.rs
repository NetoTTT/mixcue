//! Creates the virtual mic with `pactl` (PulseAudio or PipeWire-pulse): a null sink receives
//! MixCue's output and a remap source over its monitor is what apps see as a microphone.

pub mod hotkeys;
pub mod overlay;

use crate::{InstallError, InstallStep, Vendor, VirtualMic};
use std::process::Command;

const SINK: &str = "mixcue_sink";
const SOURCE: &str = "mixcue_mic";

fn pactl(args: &[&str]) -> Option<String> {
    let out = Command::new("pactl").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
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
        pactl(&[
            "load-module",
            "module-null-sink",
            &props,
            "sink_properties=device.description=MixCue-Sink",
        ]);
    }
    if !has("sources", SOURCE) {
        let master = format!("master={SINK}.monitor");
        let name = format!("source_name={SOURCE}");
        pactl(&[
            "load-module",
            "module-remap-source",
            &master,
            &name,
            "source_properties=device.description=MixCue-Mic",
        ]);
    }
    if has("sinks", SINK) && has("sources", SOURCE) {
        // libpulse reads this when cpal opens "default", so MixCue's output lands in the sink.
        std::env::set_var("PULSE_SINK", SINK);
        pin_real_source(None);
        VirtualMic::Ready {
            source: "MixCue-Mic".into(),
            output: None,
            exclude_inputs: Vec::new(),
            moved_output: None,
        }
    } else {
        VirtualMic::Missing { installable: false }
    }
}

fn default_source() -> Option<String> {
    pactl(&["get-default-source"])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn real_sources() -> Vec<String> {
    pactl(&["list", "short", "sources"])
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split('\t').nth(1))
        .filter(|n| *n != SOURCE && !n.ends_with(".monitor"))
        .map(String::from)
        .collect()
}

/// cpal captures "default"; an unpinned stream follows default-source changes and would loop into
/// the virtual mic, so libpulse is pinned to a real source before the capture opens.
fn pin_real_source(preferred: Option<&str>) {
    let real = real_sources();
    let current = default_source().filter(|c| real.iter().any(|r| r == c));
    if let Some(s) = current
        .or_else(|| {
            preferred
                .filter(|p| real.iter().any(|r| r == p))
                .map(String::from)
        })
        .or_else(|| real.into_iter().next())
    {
        std::env::set_var("PULSE_SOURCE", s);
    }
}

pub fn set_virtual_mic_default(
    enable: bool,
    previous: Option<&str>,
) -> Result<Option<String>, String> {
    if enable {
        if !has("sources", SOURCE) {
            return Err("virtual microphone not found".into());
        }
        let prev = default_source().filter(|s| s != SOURCE);
        pactl(&["set-default-source", SOURCE]).ok_or("pactl set-default-source failed")?;
        Ok(prev)
    } else {
        let real = real_sources();
        let target = previous
            .filter(|p| real.iter().any(|r| r == p))
            .map(String::from)
            .or_else(|| real.into_iter().next())
            .ok_or("no other microphone found")?;
        pactl(&["set-default-source", &target]).ok_or("pactl set-default-source failed")?;
        Ok(None)
    }
}

pub fn install_virtual_mic(_: &dyn Fn(InstallStep)) -> Result<VirtualMic, InstallError> {
    Err(InstallError::Unsupported)
}

pub fn vendor() -> Option<Vendor> {
    None
}

pub fn virtual_mic_renamable() -> bool {
    false
}

pub fn rename_virtual_mic() -> Result<bool, InstallError> {
    Err(InstallError::Unsupported)
}

pub fn run_elevated_task(_: &[String]) -> Option<i32> {
    None
}

pub fn release_virtual_mic() {
    let Some(mods) = pactl(&["list", "short", "modules"]) else {
        return;
    };
    for l in mods
        .lines()
        .filter(|l| l.contains(SINK) || l.contains(SOURCE))
    {
        if let Some(id) = l.split('\t').next() {
            pactl(&["unload-module", id]);
        }
    }
}

pub fn monitor_outputs() -> (Vec<crate::OutputDevice>, Option<String>) {
    let text = pactl(&["list", "sinks"]).unwrap_or_default();
    let mut list: Vec<crate::OutputDevice> = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(n) = line.strip_prefix("Name: ") {
            list.push(crate::OutputDevice {
                id: n.into(),
                name: n.into(),
            });
        } else if let (Some(d), Some(last)) = (line.strip_prefix("Description: "), list.last_mut())
        {
            last.name = d.into();
        }
    }
    list.retain(|d| d.id != SINK);
    let default = pactl(&["get-default-sink"])
        .map(|s| s.trim().to_string())
        .filter(|s| list.iter().any(|d| &d.id == s));
    (list, default)
}

/// cpal plays to "default", which libpulse resolves through PULSE_SINK when the stream opens.
pub fn with_monitor_output<R>(id: &str, open: impl FnOnce(Option<&str>) -> R) -> R {
    let previous = std::env::var_os("PULSE_SINK");
    std::env::set_var("PULSE_SINK", id);
    let r = open(None);
    match previous {
        Some(v) => std::env::set_var("PULSE_SINK", v),
        None => std::env::remove_var("PULSE_SINK"),
    }
    r
}

pub fn system_language() -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.is_empty())
        .unwrap_or_default()
}
