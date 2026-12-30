# Global hotkeys

## Goals

- Zero cost when idle: no polling, no timers, no per-frame work. The input thread sleeps in a blocking message/event wait.
- Never hurt games: no low-level hooks, no key suppression, no injected input, no added latency.
- Chords of 1 to 5 keys, any keys (modifiers optional). Keyboard required, mouse buttons optional (Mouse3/4/5).
- Modes: one-shot (fire on chord complete), toggle (fire on chord complete, flips), hold (start on complete, stop on release).
- Warn when a chord collides with the OS, another running app, or another MixCue binding.
- Global actions: Stop all, toggle Hear sounds (monitor), optionally mute mic passthrough.

## Windows

| Option | Key up | Chords > 1 non-modifier | Conflict info | Game impact | Verdict |
|---|---|---|---|---|---|
| `RegisterHotKey` | No | No (modifiers + 1 key) | Yes, `ERROR_HOTKEY_ALREADY_REGISTERED` | None, but consumes the key | Probe only |
| Raw Input, `RIDEV_INPUTSINK` | Yes | Yes | No | None, passive, anti-cheat friendly | Detection |
| `WH_KEYBOARD_LL` | Yes | Yes | No | Every key goes through our thread; `LowLevelHooksTimeout` silently removes the hook; flagged by some anti-cheats | Rejected |
| `GetAsyncKeyState` polling | Yes | Yes | No | Constant CPU | Rejected |

Chosen: Raw Input.

- A dedicated thread creates a message-only window (`HWND_MESSAGE`) and calls `RegisterRawInputDevices` for keyboard (usage page 1, usage 6) and, only when a binding uses a mouse button, mouse (usage 2), both with `RIDEV_INPUTSINK`. Mouse registration is dropped when no mouse binding exists, so mouse motion never wakes the thread.
- The thread blocks in `GetMessageW`. `WM_INPUT` is read with `GetRawInputData` into a stack buffer. Each event costs one hash-set update and one table lookup.
- `RIDEV_NOLEGACY` is never used: keys pass through to every app untouched. MixCue never consumes keys.
- When no bindings exist the devices are unregistered (`RIDEV_REMOVE`), so the thread receives nothing.
- Keys are identified by scan code + E0/E1 flag (`MakeCode`, `RI_KEY_E0`), giving layout-independent ids that also distinguish left/right modifiers and numpad vs navigation keys. `VKey` 0xFF (fake shift from E0 sequences) is ignored.
- Raw Input from elevated windows is still delivered to a non-elevated sink, except while a secure desktop (UAC, Ctrl+Alt+Del) is active; this is acceptable.

### Conflict probe

Detectable (hard error):
- For chords representable by `RegisterHotKey` (0-4 of Ctrl/Alt/Shift/Win + exactly one other key), call `RegisterHotKey(hwnd, id, mods | MOD_NOREPEAT, vk)`. Failure with `ERROR_HOTKEY_ALREADY_REGISTERED` (1409) means another process owns it (Discord, ShareX, OBS when its hotkeys use the global API, many launchers). Immediately `UnregisterHotKey` on success. Left/right variants map to the same generic modifier for the probe.
- Duplicates inside MixCue (same chord set on two sounds, or a chord that is a strict subset of another, which makes the larger one unreachable for one-shot).

Not detectable, warn only (static table in `mixcue-platform`):
- OS reserved, cannot be overridden and the probe may succeed or fail inconsistently: Ctrl+Alt+Del, Win+L, Win+(any letter/number), Win+Tab, Alt+Tab, Alt+F4, Ctrl+Shift+Esc, Ctrl+Esc, Print Screen (Snipping Tool), Win+Shift+S, Win+Print, Win+Alt+R / Win+Alt+Print / Win+G (Game Bar).
- Apps that use hooks or Raw Input themselves and do not register hotkeys: Steam overlay Shift+Tab, Steam screenshot F12, NVIDIA overlay Alt+Z, Alt+F9, Alt+F10, Alt+F1, AMD Adrenalin Alt+R, Ctrl+Shift+S/E/R, Discord overlay Shift+` and keybinds set in Discord (Discord's own keybinds use a hook, so only its Windows-registered ones are probed), OBS defaults (none by default; user-set only).
- Single plain keys (letters, digits, space) without modifiers: warn "this key will also type in other apps / games".

UI: the recorder shows a red message for detected conflicts (still savable, user decides) and a yellow note for warn-only entries.

### Reserving own chords

MixCue does not `RegisterHotKey` its chords. Registering would consume the keystroke system-wide, breaking the pass-through rule (a game bound to the same key would stop seeing it) and it gives no key-up. Probing at record time and at startup is enough; startup re-probes and surfaces conflicts that appeared since.

## Linux

- X11: XInput2 raw events (`XI_RawKeyPress`, `XI_RawKeyRelease`, `XI_RawButtonPress/Release`) on the root window, `XIAllMasterDevices`. Passive, no grab, key-up available, blocking on the X connection fd. Conflict probe: `XGrabKey` for representable chords with an error handler catching `BadAccess`, then `XUngrabKey`; same warn table for desktop defaults (Super, Alt+Tab, Ctrl+Alt+T, Print).
- Wayland: no global raw input by design. Use `org.freedesktop.portal.GlobalShortcuts` via `ashpd` (KDE 5.27+, GNOME 48+, Hyprland). The portal gives `Activated`/`Deactivated` (press/release), so hold works. Chord choice belongs to the compositor: MixCue sends a preferred trigger, the user confirms in the system dialog, and conflicts are handled by the compositor. Shortcuts are bound to action ids (`sound:<id>`, `stop_all`, `toggle_monitor`).
- Wayland without the portal: hotkeys disabled; the recorder says global hotkeys are not available. Not implemented yet: the portal backend and a `mixcue --action <id>` command for binding in desktop settings. Reading `/dev/input` is not used (needs the `input` group).

## Chord semantics

- A chord is an unordered set of 1-5 key ids. Recording collects every key pressed until all are released, capped at 5.
- Fire when the key just pressed belongs to a chord whose keys are all held and no extra modifier (Ctrl/Shift/Alt/Win) is held. Other held keys and mouse buttons are ignored, so holding W to move in a game does not block F6. Before matching, modifiers the OS reports as released are dropped from the held set, so a missed key-up cannot block chords forever.
- Key repeat is ignored: a key already in the pressed set does not re-evaluate.
- Hold: starts on fire, stops on release of any chord key. Toggle and one-shot fire once per completion; the chord must be fully released before it can fire again.
- Lost key-ups (focus to a secure desktop, sleep) are recovered on `WM_INPUT_DEVICE_CHANGE`, session unlock and power resume by clearing the pressed set.
- Evaluation runs on the input thread; matches are sent through a channel to the audio controller. No allocation per event.

## Storage

`hotkey` stays `Option<String>` for backward compatibility. Format: `+`-joined canonical key ids, sorted, e.g. `"LCtrl+LShift+F1"`, `"Num1+Num2"`, `"Mouse4"`. Ids are scan-code based names (US layout names, the canonical form), so files are portable between machines and layouts. Unknown or legacy values (the old `"F1"` used in tests) parse as a one-key chord; unparsable values are kept as-is and ignored. Generic modifiers `Ctrl/Shift/Alt/Win` match either side.

Global actions go to `settings.json`: `"hotkeys": { "stop_all": "...", "toggle_monitor": "..." }`.

The recorder stores modifiers in their generic form (`Ctrl`, not `LCtrl`), so either side triggers the chord. Enter and Esc alone save and cancel the recorder, so they cannot be bound as single keys.

Display names are localized at render time from the current layout (`GetKeyNameTextW` on Windows); X11 shows the canonical id for now. The stored id never changes.

While a MixCue text field has focus and MixCue is the foreground app, presses are ignored (releases still stop holds). The recorder switches the input thread to raw mode, so no binding fires while recording.

## Crate layout

- `mixcue-core::hotkey`: `KeyId`, `Chord` (parse/format/validate 1-5), `ChordMatcher` state machine, conflict table types. Pure and unit-tested.
- `mixcue-platform::{windows,linux}::hotkeys`: input thread, conflict probe, key name lookup, behind a `HotkeyBackend` trait.
- `apps/mixcue`: recorder dialog, pad "+" button restored, conflict messages (PT entries in `.po`).
