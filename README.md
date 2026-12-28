<h1 align="center">MixCue</h1>

<p align="center">Soundboard that plays sounds straight into your microphone, for Discord, games and calls.</p>

<p align="center"><a href="https://netottt.github.io/mixcue/">Website</a> · <a href="https://github.com/NetoTTT/mixcue/releases/latest">Download</a></p>

## Why MixCue

- **Plug and play.** On first launch it finds or creates the virtual microphone and picks your devices. No audio routing knowledge needed.
- **Hold-to-play.** A sound plays only while its key is held and stops the moment you release it. Toggle and one-shot modes too.
- **Light.** Near-zero CPU when idle and a small memory footprint.
- **Your voice stays in.** The sounds are mixed with your real mic, so you can talk over them.

## How it works

```
Real mic ──► MixCue (mic + sounds) ──► virtual mic ──► Discord / game
```

| OS | Virtual mic |
|----|-------------|
| Windows 10/11 | [VB-Audio Virtual Cable](https://vb-audio.com/Cable/), a free Microsoft-signed driver by VB-Audio Software (not bundled). MixCue detects it and guides the install. |
| Linux | Created on the fly through PulseAudio / PipeWire (`pactl`), nothing to install. |

Then choose **MixCue** (shown as "MixCue Input (VBC)" in some apps) on Windows, or **MixCue-Mic** on Linux, as your microphone.

Using Discord? In Voice & Video, set Input Profile to **Studio**. Voice Isolation (Krisp) cuts the sounds.

See the [roadmap](ROADMAP.md) for what is planned.

## Building from source

Requires [Rust](https://rustup.rs/).

```bash
git clone https://github.com/NetoTTT/mixcue.git
cd mixcue
cargo run --release -p mixcue
```

On Debian/Ubuntu/Mint also install `libfontconfig1-dev libxkbcommon-dev libasound2-dev pkg-config cmake`.

## Repository layout

```
apps/mixcue/             the app (Slint UI)
crates/mixcue-core/      code shared by every OS: config, decoding, mixer, engine
crates/mixcue-platform/  OS-specific code in windows/ and linux/, behind one public API
site/                    the website (https://netottt.github.io/mixcue/)
```

Code that behaves the same everywhere belongs in the core; the app never touches OS details directly.

## License

[GPL-3.0-or-later](LICENSE)
