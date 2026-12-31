#[cfg(windows)]
fn main() {
    use mixcue_platform::hotkeys::{start, Chord, HotkeyEvent};
    use std::sync::mpsc::channel;
    use std::time::Duration;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
        KEYEVENTF_SCANCODE, VIRTUAL_KEY,
    };

    let (tx, rx) = channel();
    let mut backend = start(Box::new(move |e| {
        let _ = tx.send(e);
    }))
    .expect("backend");
    backend.set_bindings(vec![(Chord::parse("F6").unwrap(), 7)]);
    std::thread::sleep(Duration::from_millis(200));
    let key = |scan: u16, flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: scan,
                dwFlags: KEYEVENTF_SCANCODE | flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [
        key(0x11, KEYBD_EVENT_FLAGS(0)),
        key(0x40, KEYBD_EVENT_FLAGS(0)),
        key(0x40, KEYEVENTF_KEYUP),
        key(0x11, KEYEVENTF_KEYUP),
    ];
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    println!("sent {sent}");
    let mut got = Vec::new();
    while let Ok(e) = rx.recv_timeout(Duration::from_millis(500)) {
        got.push(e);
    }
    let ok = got.iter().any(|e| matches!(e, HotkeyEvent::Pressed(7)));
    println!("events {got:?}");
    println!("{}", if ok { "PASS" } else { "FAIL" });
    drop(backend);
    std::process::exit(if ok { 0 } else { 1 });
}

#[cfg(not(windows))]
fn main() {}
