# Changelog

All notable changes to MixCue are documented here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.2.0] - 2026-12-30

### Added
- Overlay that shows what is playing, follows the active monitor, with adjustable size, opacity and modes.
- Non-destructive trim and clips, with a waveform editor (zoom and pan) and preview.
- Sounds up to 1 hour long, streamed from disk.
- Global hotkeys with 1 to 5 key chords, hold, toggle and one-shot modes, and conflict detection.
- Stop all and Hear myself hotkeys.
- Hear sounds toggle.

### Changed
- Site rebuilt as plain HTML.

### Fixed
- Microphone capture stopping.
- Audio output now recovers automatically.
- Language picker.
- Grid pad layout.
- Renaming the device restarts Windows Audio and the banner no longer reappears.
- Transparent release icon.

## [0.1.0] - 2026-12-28

First release.

### Added
- Soundboard that mixes sounds with your real microphone into a virtual microphone, so you can talk over them in Discord, games and calls.
- Hold, toggle and one-shot trigger modes, with a global key for each sound and a Stop all key.
- Sound library with lists and folders, list and grid views, per-sound volume and folder rescans.
- WAV, MP3, OGG, FLAC, M4A and Opus support.
- Auto gain, limiter and Hear myself monitoring.
- Windows: one-click VB-Audio Virtual Cable install; the virtual mic shows up as "MixCue".
- Linux: virtual mic created automatically through PulseAudio / PipeWire (`MixCue-Mic`), nothing to install.
- Optional "Use MixCue as the default microphone", restoring the previous default when turned off.
- English and Brazilian Portuguese, picked from the system language.
- Windows installer and portable exe, Linux AppImage and .deb.
