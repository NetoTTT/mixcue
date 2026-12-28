use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub default_mic: bool,
    pub previous_default_mic: Option<String>,
    pub microphone: Option<String>,
    pub mic_volume: f32,
    pub hear_myself: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            default_mic: false,
            previous_default_mic: None,
            microphone: None,
            mic_volume: 1.0,
            hear_myself: false,
        }
    }
}

pub fn dir() -> Option<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if cfg!(windows) {
        env("APPDATA").map(|p| p.join("MixCue"))
    } else {
        env("XDG_CONFIG_HOME")
            .or_else(|| env("HOME").map(|h| h.join(".config")))
            .map(|p| p.join("mixcue"))
    }
}

impl Settings {
    pub fn parse(text: &str) -> Settings {
        serde_json::from_str(text).unwrap_or_default()
    }

    pub fn to_text(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn load() -> Settings {
        dir()
            .and_then(|d| std::fs::read_to_string(d.join("settings.json")).ok())
            .map(|t| Settings::parse(&t))
            .unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let d = dir().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "no config directory")
        })?;
        std::fs::create_dir_all(&d)?;
        std::fs::write(d.join("settings.json"), self.to_text())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let s = Settings {
            default_mic: true,
            previous_default_mic: Some("{0.0.1}".into()),
            microphone: Some("USB Mic".into()),
            mic_volume: 0.5,
            hear_myself: true,
        };
        assert_eq!(Settings::parse(&s.to_text()), s);
    }

    #[test]
    fn bad_or_partial_text_falls_back_to_defaults() {
        assert_eq!(Settings::parse("not json"), Settings::default());
        let partial = Settings::parse(r#"{"default_mic":true}"#);
        assert!(partial.default_mic);
        assert_eq!(partial.mic_volume, 1.0);
    }
}
