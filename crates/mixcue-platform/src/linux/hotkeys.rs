use crate::hotkeys::{
    Chord, Conflict, HotkeyBackend, HotkeyEvent, KeyId, Sink, Unavailable, WIN_ANY,
};
use mixcue_core::hotkey::{ChordMatcher, MatchEvent};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use x11rb::connection::Connection;
use x11rb::protocol::xinput::{self, ConnectionExt as _, EventMask, XIEventMask};
use x11rb::protocol::xproto::{
    ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask as XEventMask, GrabMode,
    ModMask, WindowClass,
};
use x11rb::protocol::{ErrorKind, Event};
use x11rb::rust_connection::{ReplyError, RustConnection};

pub const KNOWN: &[(&str, Conflict)] = &[
    ("Ctrl+Alt+Delete", Conflict::System("Desktop")),
    ("Ctrl+Alt+T", Conflict::System("Desktop")),
    ("Ctrl+Alt+Left", Conflict::System("Desktop")),
    ("Ctrl+Alt+Right", Conflict::System("Desktop")),
    ("Alt+Tab", Conflict::System("Desktop")),
    ("Alt+Shift+Tab", Conflict::System("Desktop")),
    ("Alt+F2", Conflict::System("Desktop")),
    ("Alt+F4", Conflict::System("Desktop")),
    ("PrintScreen", Conflict::System("Desktop")),
    (WIN_ANY, Conflict::System("Desktop")),
    ("Shift+Tab", Conflict::App("Steam")),
    ("F12", Conflict::App("Steam")),
    ("Shift+Backquote", Conflict::App("Discord")),
];

enum Cmd {
    Bindings(Vec<(Chord, u32)>),
    Paused(bool),
    Recording(bool),
    Quit,
}

struct Backend {
    conn: Arc<RustConnection>,
    window: u32,
    tx: Sender<Cmd>,
    thread: Option<JoinHandle<()>>,
}

impl Backend {
    fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
        let ev = ClientMessageEvent::new(32, self.window, x11rb::NONE, [0u32; 5]);
        let _ = self
            .conn
            .send_event(false, self.window, XEventMask::NO_EVENT, ev);
        let _ = self.conn.flush();
    }
}

impl HotkeyBackend for Backend {
    fn set_bindings(&mut self, bindings: Vec<(Chord, u32)>) {
        self.send(Cmd::Bindings(bindings));
    }
    fn set_paused(&mut self, paused: bool) {
        self.send(Cmd::Paused(paused));
    }
    fn set_recording(&mut self, recording: bool) {
        self.send(Cmd::Recording(recording));
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.send(Cmd::Quit);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn is_wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var("XDG_SESSION_TYPE").is_ok_and(|v| v == "wayland")
}

pub fn start(sink: Sink) -> Result<Box<dyn HotkeyBackend>, Unavailable> {
    if is_wayland() {
        return Err(Unavailable::Wayland);
    }
    let fail = |e: &dyn std::fmt::Display| Unavailable::Failed(e.to_string());
    let (conn, screen) = RustConnection::connect(None).map_err(|e| fail(&e))?;
    let root = conn.setup().roots[screen].root;
    conn.xinput_xi_query_version(2, 1)
        .map_err(|e| fail(&e))?
        .reply()
        .map_err(|e| fail(&e))?;
    let window = conn.generate_id().map_err(|e| fail(&e))?;
    conn.create_window(
        0,
        window,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        0,
        &CreateWindowAux::new(),
    )
    .map_err(|e| fail(&e))?;
    conn.flush().map_err(|e| fail(&e))?;
    let conn = Arc::new(conn);
    let (tx, rx) = channel();
    let thread_conn = conn.clone();
    let thread = std::thread::Builder::new()
        .name("mixcue-hotkeys".into())
        .spawn(move || run(&thread_conn, root, rx, sink))
        .map_err(|e| fail(&e))?;
    Ok(Box::new(Backend {
        conn,
        window,
        tx,
        thread: Some(thread),
    }))
}

fn select(conn: &RustConnection, root: u32, keyboard: bool, mouse: bool) {
    let mut mask = XIEventMask::from(0u32);
    if keyboard {
        mask = mask | XIEventMask::RAW_KEY_PRESS | XIEventMask::RAW_KEY_RELEASE;
    }
    if mouse {
        mask = mask | XIEventMask::RAW_BUTTON_PRESS | XIEventMask::RAW_BUTTON_RELEASE;
    }
    let masks = [EventMask {
        deviceid: xinput::Device::ALL_MASTER.into(),
        mask: vec![mask],
    }];
    let _ = conn.xinput_xi_select_events(root, &masks);
    let _ = conn.flush();
}

fn run(conn: &RustConnection, root: u32, rx: Receiver<Cmd>, sink: Sink) {
    let mut matcher = ChordMatcher::new();
    let (mut paused, mut recording) = (false, false);
    let (mut keyboard, mut mouse) = (false, false);
    let emit = |e: MatchEvent| {
        let e = match e {
            MatchEvent::Pressed(id) => HotkeyEvent::Pressed(id),
            MatchEvent::Released(id) => HotkeyEvent::Released(id),
        };
        crate::hotkeys::diag::event(e);
        sink(e)
    };
    while let Ok(event) = conn.wait_for_event() {
        let input = match event {
            Event::XinputRawKeyPress(e) => key_from_x(e.detail).map(|k| (k, true)),
            Event::XinputRawKeyRelease(e) => key_from_x(e.detail).map(|k| (k, false)),
            Event::XinputRawButtonPress(e) => button_from_x(e.detail).map(|k| (k, true)),
            Event::XinputRawButtonRelease(e) => button_from_x(e.detail).map(|k| (k, false)),
            Event::ClientMessage(_) => {
                while let Ok(cmd) = rx.try_recv() {
                    match cmd {
                        Cmd::Bindings(b) => {
                            matcher.reset_with(emit);
                            matcher.set_bindings(&b);
                        }
                        Cmd::Paused(p) => {
                            paused = p;
                            matcher.reset_with(emit);
                        }
                        Cmd::Recording(r) => {
                            recording = r;
                            matcher.reset_with(emit);
                        }
                        Cmd::Quit => {
                            select(conn, root, false, false);
                            return;
                        }
                    }
                }
                let active = recording || (!paused && !matcher.is_empty());
                let want = (active, active && (recording || matcher.uses_mouse()));
                if want != (keyboard, mouse) {
                    (keyboard, mouse) = want;
                    select(conn, root, keyboard, mouse);
                    crate::hotkeys::diag::devices(keyboard, mouse);
                }
                None
            }
            _ => None,
        };
        let Some((key, down)) = input else {
            continue;
        };
        crate::hotkeys::diag::key(key, down, matcher.pressed());
        if recording {
            if !matches!(key.mouse_button(), Some(1 | 2)) {
                sink(if down {
                    HotkeyEvent::KeyDown(key)
                } else {
                    HotkeyEvent::KeyUp(key)
                });
            }
        } else if !paused {
            if down {
                matcher.key_down(key, emit);
            } else {
                matcher.key_up(key, emit);
            }
        }
    }
}

fn button_from_x(b: u32) -> Option<KeyId> {
    Some(KeyId::mouse(match b {
        1 => 1,
        3 => 2,
        2 => 3,
        8 => 4,
        9 => 5,
        _ => return None,
    }))
}

const EVDEV_EXTENDED: &[(u32, u16)] = &[
    (96, 0xE01C),
    (97, 0xE01D),
    (98, 0xE035),
    (99, 0xE037),
    (100, 0xE038),
    (102, 0xE047),
    (103, 0xE048),
    (104, 0xE049),
    (105, 0xE04B),
    (106, 0xE04D),
    (107, 0xE04F),
    (108, 0xE050),
    (109, 0xE051),
    (110, 0xE052),
    (111, 0xE053),
    (113, 0xE020),
    (114, 0xE02E),
    (115, 0xE030),
    (119, 0xE11D),
    (125, 0xE05B),
    (126, 0xE05C),
    (127, 0xE05D),
    (163, 0xE019),
    (164, 0xE022),
    (165, 0xE010),
    (166, 0xE024),
    (194, 0x0076),
];

fn key_from_x(keycode: u32) -> Option<KeyId> {
    let ev = keycode.checked_sub(8)?;
    let id = match ev {
        1..=83 | 86..=88 => ev as u16,
        183..=193 => (ev - 183 + 0x64) as u16,
        _ => EVDEV_EXTENDED.iter().find(|(e, _)| *e == ev)?.1,
    };
    Some(KeyId(id))
}

fn key_to_x(key: KeyId) -> Option<u8> {
    (8..=255u32)
        .find(|code| key_from_x(*code) == Some(key))
        .map(|c| c as u8)
}

pub fn registered_elsewhere(chord: &Chord) -> bool {
    if is_wayland() {
        return false;
    }
    let Some((mods, n, main)) = chord.split_modifiers() else {
        return false;
    };
    let Some(code) = key_to_x(main) else {
        return false;
    };
    let Ok((conn, screen)) = RustConnection::connect(None) else {
        return false;
    };
    let root = conn.setup().roots[screen].root;
    let mut mask = ModMask::from(0u16);
    for k in &mods[..n] {
        mask |= match *k {
            KeyId::CTRL => ModMask::CONTROL,
            KeyId::SHIFT => ModMask::SHIFT,
            KeyId::ALT => ModMask::M1,
            _ => ModMask::M4,
        };
    }
    let grab = conn
        .grab_key(true, root, mask, code, GrabMode::ASYNC, GrabMode::ASYNC)
        .map(|c| c.check());
    let taken =
        matches!(grab, Ok(Err(ReplyError::X11Error(ref e))) if e.error_kind == ErrorKind::Access);
    let _ = conn.ungrab_key(code, root, mask);
    let _ = conn.flush();
    taken
}

pub fn app_is_foreground() -> bool {
    true
}

pub fn layout_name(_: KeyId) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keycodes_map_both_ways() {
        assert_eq!(key_from_x(9), KeyId::from_name("Esc"));
        assert_eq!(key_from_x(38), KeyId::from_name("A"));
        assert_eq!(key_from_x(105), Some(KeyId::RCTRL));
        assert_eq!(key_from_x(133), Some(KeyId::LWIN));
        assert_eq!(key_from_x(191), KeyId::from_name("F13"));
        assert_eq!(key_to_x(KeyId::from_name("F1").unwrap()), Some(67));
    }
}
