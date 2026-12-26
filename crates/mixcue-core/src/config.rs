use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TriggerMode {
    #[default]
    Hold,
    Toggle,
    OneShot,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sound {
    pub name: String,
    pub path: String,
    pub hotkey: Option<String>,
    #[serde(default)]
    pub mode: TriggerMode,
    #[serde(default = "one")]
    pub volume: f32,
}

fn one() -> f32 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Config {
    pub sounds: Vec<Sound>,
    #[serde(default = "one")]
    pub mic_volume: f32,
    #[serde(default)]
    pub monitor: bool,
}
