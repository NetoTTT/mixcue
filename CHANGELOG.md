# Changelog

All notable changes to MixCue are documented here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added
- Cargo workspace: `apps/mixcue` (Slint UI), `crates/mixcue-core` (shared), `crates/mixcue-platform` (per OS).
- Core mixer: sums the real mic with playing sounds, with hold/toggle/one-shot trigger modes in the config model.
- Linux: virtual mic created automatically through `pactl` (`MixCue-Mic`), removed on exit.
- Windows: VB-Audio Virtual Cable as the virtual mic (detection pending).
- i18n: English source, Brazilian Portuguese; .po catalogs shared by the Slint UI and Rust strings, language picked from the system.
- CI: tests and test executables on every branch push; tag `v*` publishes a draft release (Windows installer + portable exe, Linux .deb + AppImage).
