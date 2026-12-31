use crate::overlay::OverlaySettings;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub default_mic: bool,
    pub previous_default_mic: Option<String>,
    pub microphone: Option<String>,
    pub mic_gain_db: f32,
    pub auto_gain: bool,
    #[serde(skip_serializing)]
    pub mic_volume: Option<f32>,
    pub hear_myself: bool,
    pub hear_sounds: bool,
    pub monitor_output: Option<String>,
    pub rename_mic_dismissed: bool,
    pub rename_mic_done: bool,
    pub language: String,
    pub overlay: OverlaySettings,
    pub hotkeys: GlobalHotkeys,
    pub update_auto_check: bool,
    pub update_skip_version: Option<String>,
    pub update_last_check: Option<u64>,
    pub update_url: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlobalHotkeys {
    pub stop_all: Option<String>,
    pub toggle_monitor: Option<String>,
    pub log: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            default_mic: false,
            previous_default_mic: None,
            microphone: None,
            mic_gain_db: 0.0,
            auto_gain: true,
            mic_volume: None,
            hear_myself: false,
            hear_sounds: false,
            monitor_output: None,
            rename_mic_dismissed: false,
            rename_mic_done: false,
            language: "auto".into(),
            overlay: OverlaySettings::default(),
            hotkeys: GlobalHotkeys::default(),
            update_auto_check: true,
            update_skip_version: None,
            update_last_check: None,
            update_url: None,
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
        let mut s: Settings = serde_json::from_str(text).unwrap_or_default();
        if let Some(v) = s.mic_volume.take() {
            if !text.contains("\"mic_gain_db\"") {
                s.mic_gain_db =
                    crate::gain::lin_to_db(v).clamp(crate::gain::MIN_DB, crate::gain::MAX_DB);
            }
        }
        s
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
            mic_gain_db: 6.0,
            auto_gain: false,
            mic_volume: None,
            hear_myself: true,
            hear_sounds: true,
            monitor_output: Some("Headphones".into()),
            rename_mic_dismissed: true,
            rename_mic_done: true,
            language: "pt".into(),
            overlay: OverlaySettings {
                enabled: false,
                mode: crate::overlay::OverlayMode::Always,
                size: 64,
                opacity: 50,
                screen: crate::overlay::OverlayScreen::Fixed(r"\\.\DISPLAY2".into()),
                anchor: crate::overlay::Anchor {
                    corner: crate::overlay::Corner::TopLeft,
                    dx: 20,
                    dy: 300,
                },
                position: None,
            },
            hotkeys: GlobalHotkeys {
                stop_all: Some("Ctrl+Shift+Backspace".into()),
                toggle_monitor: None,
                log: true,
            },
            update_auto_check: false,
            update_skip_version: Some("0.3.0".into()),
            update_last_check: Some(1_767_225_600),
            update_url: Some("http://127.0.0.1:8000/version.json".into()),
        };
        assert_eq!(Settings::parse(&s.to_text()), s);
    }

    #[test]
    fn bad_or_partial_text_falls_back_to_defaults() {
        assert_eq!(Settings::parse("not json"), Settings::default());
        let partial = Settings::parse(r#"{"default_mic":true}"#);
        assert!(partial.default_mic);
        assert_eq!(partial.mic_gain_db, 0.0);
        assert!(partial.auto_gain);
        assert!(partial.update_auto_check);
        assert_eq!(partial.update_skip_version, None);
        assert_eq!(partial.update_last_check, None);
    }

    #[test]
    fn migrates_linear_mic_volume() {
        let s = Settings::parse(r#"{"mic_volume":0.5}"#);
        assert!((s.mic_gain_db + 6.02).abs() < 0.01);
        assert_eq!(s.mic_volume, None);
        assert!(!s.to_text().contains("mic_volume"));
        assert_eq!(
            Settings::parse(r#"{"mic_volume":0.0}"#).mic_gain_db,
            crate::gain::MIN_DB
        );
        let both = Settings::parse(r#"{"mic_volume":0.5,"mic_gain_db":3.0}"#);
        assert_eq!(both.mic_gain_db, 3.0);
    }
}
