# Changelog

All notable changes to MixCue are documented here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added
- Cargo workspace: `apps/mixcue` (Slint UI), `crates/mixcue-core` (shared), `crates/mixcue-platform` (per OS).
- Core mixer: sums the real mic with playing sounds, with hold/toggle/one-shot trigger modes in the config model.
- Audio engine: the real mic is captured, resampled, mixed with sounds and written to the virtual mic, with allocation-free callbacks and a lock-free command queue.
- Windows: the virtual mic is renamed to "MixCue" and the system default devices the VB-Cable setup takes over are restored.
- Linux: virtual mic created automatically through `pactl` (`MixCue-Mic`), removed on exit.
- Windows: VB-Audio Virtual Cable detection and one-click install (official package downloaded from VB-Audio, SHA-256 pinned, setup run elevated); the source can be switched to a bundled copy if a distribution license is granted.
- i18n: English source, Brazilian Portuguese; .po catalogs shared by the Slint UI and Rust strings, language picked from the system.
- Windows: if the system output is left on the virtual cable, it is moved back to a real device on startup and the user is told.
- Option "Use MixCue as the default microphone" (off by default, Windows and Linux); turning it off restores the previous default mic. The real mic MixCue captures never becomes the virtual mic itself.
- Settings persisted in `%APPDATA%\MixCue` (Windows) or `$XDG_CONFIG_HOME/mixcue` (Linux).
- CI: tests and test executables on every branch push; tag `v*` publishes a draft release (Windows installer + portable exe, Linux .deb + AppImage).
