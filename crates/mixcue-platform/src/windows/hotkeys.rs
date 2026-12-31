use crate::hotkeys::{
    diag, Chord, Conflict, HotkeyBackend, HotkeyEvent, KeyId, Sink, Unavailable, WIN_ANY,
};
use mixcue_core::hotkey::ChordMatcher;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread::JoinHandle;
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{
    WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyNameTextW, MapVirtualKeyW, RegisterHotKey, UnregisterHotKey,
    HOT_KEY_MODIFIERS, MAPVK_VSC_TO_VK_EX, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
};
use windows::Win32::UI::Input::{
    GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RIDEV_DEVNOTIFY, RIDEV_INPUTSINK, RIDEV_REMOVE, RID_INPUT, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetMessageW, PostMessageW, RegisterClassW,
    HWND_MESSAGE, MSG, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_INPUT, WM_INPUT_DEVICE_CHANGE,
    WM_WTSSESSION_CHANGE, WNDCLASSW,
};

pub const KNOWN: &[(&str, Conflict)] = &[
    ("Ctrl+Alt+Delete", Conflict::System("Windows")),
    ("Ctrl+Shift+Esc", Conflict::System("Windows")),
    ("Ctrl+Esc", Conflict::System("Windows")),
    ("Alt+Tab", Conflict::System("Windows")),
    ("Alt+Shift+Tab", Conflict::System("Windows")),
    ("Alt+Esc", Conflict::System("Windows")),
    ("Alt+F4", Conflict::System("Windows")),
    ("PrintScreen", Conflict::System("Windows")),
    ("Alt+PrintScreen", Conflict::System("Windows")),
    ("Win+G", Conflict::System("Xbox Game Bar")),
    ("Win+Alt+R", Conflict::System("Xbox Game Bar")),
    ("Win+Alt+G", Conflict::System("Xbox Game Bar")),
    ("Win+Alt+PrintScreen", Conflict::System("Xbox Game Bar")),
    (WIN_ANY, Conflict::System("Windows")),
    ("Shift+Tab", Conflict::App("Steam")),
    ("F12", Conflict::App("Steam")),
    ("Alt+Z", Conflict::App("NVIDIA")),
    ("Alt+F1", Conflict::App("NVIDIA")),
    ("Alt+F9", Conflict::App("NVIDIA")),
    ("Alt+F10", Conflict::App("NVIDIA")),
    ("Alt+R", Conflict::App("NVIDIA")),
    ("Ctrl+Shift+S", Conflict::App("AMD Adrenalin")),
    ("Ctrl+Shift+E", Conflict::App("AMD Adrenalin")),
    ("Ctrl+Shift+R", Conflict::App("AMD Adrenalin")),
    ("Shift+Backquote", Conflict::App("Discord")),
];

const WM_WAKE: u32 = WM_APP + 1;

static LOST_KEYS: AtomicBool = AtomicBool::new(false);

enum Cmd {
    Bindings(Vec<(Chord, u32)>),
    Paused(bool),
    Recording(bool),
    Quit,
}

struct Backend {
    tx: Sender<Cmd>,
    hwnd: isize,
    thread: Option<JoinHandle<()>>,
}

impl Backend {
    fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
        unsafe {
            let _ = PostMessageW(Some(HWND(self.hwnd as _)), WM_WAKE, WPARAM(0), LPARAM(0));
        }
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

pub fn start(sink: Sink) -> Result<Box<dyn HotkeyBackend>, Unavailable> {
    let (tx, rx) = channel();
    let (ready_tx, ready_rx) = channel();
    let thread = std::thread::Builder::new()
        .name("mixcue-hotkeys".into())
        .spawn(move || match create_window() {
            Ok(hwnd) => {
                let _ = ready_tx.send(Ok(hwnd.0 as isize));
                run(hwnd, rx, sink);
            }
            Err(e) => {
                let _ = ready_tx.send(Err(e));
            }
        })
        .map_err(|e| Unavailable::Failed(e.to_string()))?;
    match ready_rx.recv() {
        Ok(Ok(hwnd)) => Ok(Box::new(Backend {
            tx,
            hwnd,
            thread: Some(thread),
        })),
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(Unavailable::Failed(e))
        }
        Err(_) => Err(Unavailable::Failed("hotkey thread exited".into())),
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_WTSSESSION_CHANGE {
        LOST_KEYS.store(true, Ordering::Relaxed);
        let _ = PostMessageW(Some(hwnd), WM_WAKE, WPARAM(0), LPARAM(0));
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

fn create_window() -> Result<HWND, String> {
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let class = w!("MixCueHotkeys");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&wc);
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            w!(""),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance.into()),
            None,
        )
        .map_err(|e| e.to_string())
    }
}

struct State {
    hwnd: HWND,
    matcher: ChordMatcher,
    paused: bool,
    recording: bool,
    keyboard: bool,
    mouse: bool,
}

impl State {
    fn sync_devices(&mut self) {
        let active = self.recording || (!self.paused && !self.matcher.is_empty());
        let keyboard = active;
        let mouse = active && (self.recording || self.matcher.uses_mouse());
        if keyboard == self.keyboard && mouse == self.mouse {
            return;
        }
        if keyboard != self.keyboard {
            self.keyboard = register(self.hwnd, 6, keyboard) && keyboard;
        }
        if mouse != self.mouse {
            self.mouse = register(self.hwnd, 2, mouse) && mouse;
        }
        diag::devices(self.keyboard, self.mouse);
    }
}

fn register(hwnd: HWND, usage: u16, on: bool) -> bool {
    let dev = RAWINPUTDEVICE {
        usUsagePage: 1,
        usUsage: usage,
        dwFlags: if on {
            RIDEV_INPUTSINK | RIDEV_DEVNOTIFY
        } else {
            RIDEV_REMOVE
        },
        hwndTarget: if on { hwnd } else { HWND::default() },
    };
    let result = unsafe { RegisterRawInputDevices(&[dev], size_of::<RAWINPUTDEVICE>() as u32) };
    if let Err(e) = &result {
        diag::note(&format!(
            "RegisterRawInputDevices usage={usage} on={on} failed: {e}"
        ));
    }
    result.is_ok()
}

fn released(key: KeyId) -> bool {
    let vk = match key {
        KeyId::LCTRL => 0xA2,
        KeyId::RCTRL => 0xA3,
        KeyId::LSHIFT => 0xA0,
        KeyId::RSHIFT => 0xA1,
        KeyId::LALT => 0xA4,
        KeyId::RALT => 0xA5,
        KeyId::LWIN => 0x5B,
        KeyId::RWIN => 0x5C,
        _ => return false,
    };
    unsafe { GetAsyncKeyState(vk) as u16 & 0x8000 == 0 }
}

fn run(hwnd: HWND, rx: Receiver<Cmd>, sink: Sink) {
    let mut st = State {
        hwnd,
        matcher: ChordMatcher::new(),
        paused: false,
        recording: false,
        keyboard: false,
        mouse: false,
    };
    let session = unsafe { WTSRegisterSessionNotification(hwnd, 0).is_ok() };
    let emit = |e: mixcue_core::hotkey::MatchEvent| {
        let e = match e {
            mixcue_core::hotkey::MatchEvent::Pressed(id) => HotkeyEvent::Pressed(id),
            mixcue_core::hotkey::MatchEvent::Released(id) => HotkeyEvent::Released(id),
        };
        diag::event(e);
        sink(e)
    };
    let mut msg = MSG::default();
    'outer: while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        match msg.message {
            WM_INPUT => {
                if let Some((key, down)) = read_input(msg.lParam) {
                    diag::key(key, down, st.matcher.pressed());
                    if st.recording {
                        if !matches!(key.mouse_button(), Some(1 | 2)) {
                            sink(if down {
                                HotkeyEvent::KeyDown(key)
                            } else {
                                HotkeyEvent::KeyUp(key)
                            });
                        }
                    } else if !st.paused {
                        if down {
                            st.matcher.forget(|k| k != key && released(k), emit);
                            st.matcher.key_down(key, emit);
                        } else {
                            st.matcher.key_up(key, emit);
                        }
                    }
                }
                unsafe { DefWindowProcW(hwnd, msg.message, msg.wParam, msg.lParam) };
            }
            WM_INPUT_DEVICE_CHANGE => st.matcher.reset_with(emit),
            WM_WAKE => {
                if LOST_KEYS.swap(false, Ordering::Relaxed) {
                    st.matcher.reset_with(emit);
                }
                while let Ok(cmd) = rx.try_recv() {
                    match cmd {
                        Cmd::Bindings(b) => {
                            st.matcher.reset_with(emit);
                            st.matcher.set_bindings(&b);
                        }
                        Cmd::Paused(p) => {
                            st.paused = p;
                            if p {
                                st.matcher.reset_with(emit);
                            }
                        }
                        Cmd::Recording(r) => {
                            st.recording = r;
                            st.matcher.reset_with(emit);
                        }
                        Cmd::Quit => break 'outer,
                    }
                }
                st.sync_devices();
            }
            _ => unsafe {
                windows::Win32::UI::WindowsAndMessaging::DispatchMessageW(&msg);
            },
        }
    }
    st.paused = true;
    st.recording = false;
    st.sync_devices();
    unsafe {
        if session {
            let _ = WTSUnRegisterSessionNotification(hwnd);
        }
        let _ = DestroyWindow(hwnd);
    }
}

fn read_input(lparam: LPARAM) -> Option<(KeyId, bool)> {
    let mut raw = RAWINPUT::default();
    let mut size = size_of::<RAWINPUT>() as u32;
    let n = unsafe {
        GetRawInputData(
            HRAWINPUT(lparam.0 as _),
            RID_INPUT,
            Some(&mut raw as *mut RAWINPUT as *mut _),
            &mut size,
            size_of::<RAWINPUTHEADER>() as u32,
        )
    };
    if n == u32::MAX || n == 0 {
        return None;
    }
    if raw.header.dwType == RIM_TYPEKEYBOARD.0 {
        let kb = unsafe { raw.data.keyboard };
        if kb.VKey == 0xFF {
            return None;
        }
        let down = kb.Flags & 1 == 0;
        let key = if kb.VKey == 0x13 {
            KeyId::pause()
        } else if kb.Flags & 4 != 0 || kb.MakeCode == 0 || kb.MakeCode > 0x7F {
            return None;
        } else {
            KeyId::scan(kb.MakeCode as u8, kb.Flags & 2 != 0)
        };
        return Some((key, down));
    }
    if raw.header.dwType == RIM_TYPEMOUSE.0 {
        let flags = unsafe { raw.data.mouse.Anonymous.Anonymous.usButtonFlags };
        for b in 0..5u8 {
            let down = 1u16 << (b * 2);
            if flags & down != 0 {
                return Some((KeyId::mouse(b + 1), true));
            }
            if flags & (down << 1) != 0 {
                return Some((KeyId::mouse(b + 1), false));
            }
        }
    }
    None
}

fn vk(key: KeyId) -> Option<u32> {
    if key == KeyId::pause() {
        return Some(0x13);
    }
    let (sc, e0) = key.scan_code()?;
    let code = sc as u32 | if e0 { 0xE000 } else { 0 };
    let v = unsafe { MapVirtualKeyW(code, MAPVK_VSC_TO_VK_EX) };
    (v != 0).then_some(v)
}

pub fn registered_elsewhere(chord: &Chord) -> bool {
    let Some((mods, n, main)) = chord.split_modifiers() else {
        return false;
    };
    let Some(vk) = vk(main) else {
        return false;
    };
    let mut m = MOD_NOREPEAT;
    for k in &mods[..n] {
        m |= match *k {
            KeyId::CTRL => MOD_CONTROL,
            KeyId::SHIFT => MOD_SHIFT,
            KeyId::ALT => MOD_ALT,
            _ => MOD_WIN,
        };
    }
    const PROBE_ID: i32 = 0x4D43;
    match unsafe { RegisterHotKey(None, PROBE_ID, HOT_KEY_MODIFIERS(m.0), vk) } {
        Ok(()) => {
            unsafe {
                let _ = UnregisterHotKey(None, PROBE_ID);
            }
            false
        }
        Err(e) => e.code() == windows::core::HRESULT::from_win32(1409),
    }
}

pub fn layout_name(key: KeyId) -> Option<String> {
    let generic = match key {
        KeyId::CTRL => Some("Ctrl"),
        KeyId::SHIFT => Some("Shift"),
        KeyId::ALT => Some("Alt"),
        KeyId::WIN => Some("Win"),
        _ => None,
    };
    if let Some(g) = generic {
        return Some(g.into());
    }
    if key == KeyId::pause() {
        return Some("Pause".into());
    }
    let (sc, e0) = key.scan_code()?;
    let lparam = ((sc as i32) << 16) | if e0 { 1 << 24 } else { 0 };
    let mut buf = [0u16; 64];
    let n = unsafe { GetKeyNameTextW(lparam, &mut buf) };
    if n <= 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..n as usize]))
}

pub fn app_is_foreground() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let mut pid = 0u32;
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() {
            return false;
        }
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid == std::process::id()
}
