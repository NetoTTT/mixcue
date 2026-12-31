pub use mixcue_core::hotkey::{Chord, KeyId, MatchEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEvent {
    Pressed(u32),
    Released(u32),
    KeyDown(KeyId),
    KeyUp(KeyId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conflict {
    Registered,
    System(&'static str),
    App(&'static str),
    Typing,
}

impl Conflict {
    pub fn is_hard(self) -> bool {
        matches!(self, Conflict::Registered | Conflict::System(_))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unavailable {
    Wayland,
    Failed(String),
}

pub type Sink = Box<dyn Fn(HotkeyEvent) + Send + 'static>;

pub trait HotkeyBackend: Send {
    fn set_bindings(&mut self, bindings: Vec<(Chord, u32)>);
    fn set_paused(&mut self, paused: bool);
    fn set_recording(&mut self, recording: bool);
}

pub fn start(sink: Sink) -> Result<Box<dyn HotkeyBackend>, Unavailable> {
    crate::imp::hotkeys::start(sink)
}

pub fn probe(chord: &Chord) -> Vec<Conflict> {
    let mut out = Vec::new();
    if crate::imp::hotkeys::registered_elsewhere(chord) {
        out.push(Conflict::Registered);
    }
    for (pattern, conflict) in crate::imp::hotkeys::KNOWN {
        let hit = match *pattern {
            WIN_ANY => chord
                .keys()
                .iter()
                .any(|k| k.modifier() == Some(KeyId::WIN)),
            p => Chord::parse(p).is_ok_and(|p| chord.matches_pattern(&p)),
        };
        if hit && !out.contains(conflict) {
            out.push(*conflict);
        }
    }
    if chord.is_plain_typing() {
        out.push(Conflict::Typing);
    }
    out.sort_by_key(|c| !c.is_hard());
    out
}

pub mod diag {
    use super::{HotkeyEvent, KeyId};
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::Mutex;

    const LOG_LIMIT: u64 = 256 * 1024;
    const SEEN: u32 = 1 << 31;
    const BACKGROUND: u32 = 1 << 30;
    const UP: u32 = 1 << 29;

    static WATCHING: AtomicBool = AtomicBool::new(false);
    static KEYBOARD: AtomicBool = AtomicBool::new(false);
    static MOUSE: AtomicBool = AtomicBool::new(false);
    static LAST: AtomicU32 = AtomicU32::new(0);
    static LOG: Mutex<Option<PathBuf>> = Mutex::new(None);

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct LastKey {
        pub key: KeyId,
        pub down: bool,
        pub background: bool,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Status {
        pub keyboard: bool,
        pub mouse: bool,
        pub last: Option<LastKey>,
    }

    pub fn watch(on: bool) {
        WATCHING.store(on, Ordering::Relaxed);
        if on {
            LAST.store(0, Ordering::Relaxed);
        }
    }

    pub fn status() -> Status {
        let last = LAST.load(Ordering::Relaxed);
        Status {
            keyboard: KEYBOARD.load(Ordering::Relaxed),
            mouse: MOUSE.load(Ordering::Relaxed),
            last: (last & SEEN != 0).then_some(LastKey {
                key: KeyId(last as u16),
                down: last & UP == 0,
                background: last & BACKGROUND != 0,
            }),
        }
    }

    pub fn set_log(path: Option<PathBuf>) {
        *LOG.lock().unwrap_or_else(|e| e.into_inner()) = path;
    }

    pub(crate) fn devices(keyboard: bool, mouse: bool) {
        KEYBOARD.store(keyboard, Ordering::Relaxed);
        MOUSE.store(mouse, Ordering::Relaxed);
        log(&format!("listening keyboard={keyboard} mouse={mouse}"));
    }

    pub(crate) fn key(key: KeyId, down: bool, pressed: &[KeyId]) {
        if WATCHING.load(Ordering::Relaxed) && (down || !key.is_mouse()) {
            let background = !crate::imp::hotkeys::app_is_foreground();
            let mut v = SEEN | key.0 as u32;
            if background {
                v |= BACKGROUND;
            }
            if !down {
                v |= UP;
            }
            LAST.store(v, Ordering::Relaxed);
        }
        if logging() {
            let held: Vec<String> = pressed.iter().map(|k| k.to_string()).collect();
            log(&format!(
                "{} {key} held=[{}]",
                if down { "down" } else { "up" },
                held.join(",")
            ));
        }
    }

    pub(crate) fn event(e: HotkeyEvent) {
        if logging() {
            log(&format!("{e:?}"));
        }
    }

    pub fn note(text: &str) {
        log(text);
    }

    fn logging() -> bool {
        LOG.lock().map(|l| l.is_some()).unwrap_or(false)
    }

    fn log(line: &str) {
        let Ok(guard) = LOG.lock() else { return };
        let Some(path) = guard.as_ref() else { return };
        if std::fs::metadata(path).is_ok_and(|m| m.len() > LOG_LIMIT) {
            let _ = std::fs::rename(path, path.with_extension("log.1"));
        }
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(f, "{secs:.3} {line}");
        }
    }
}

pub(crate) const WIN_ANY: &str = "Win+*";

pub fn key_label(key: KeyId) -> String {
    if let Some(b) = key.mouse_button() {
        return format!("Mouse {b}");
    }
    crate::imp::hotkeys::layout_name(key).unwrap_or_else(|| key.to_string())
}

pub fn app_is_foreground() -> bool {
    crate::imp::hotkeys::app_is_foreground()
}

pub fn chord_label(chord: &Chord) -> String {
    chord
        .keys()
        .iter()
        .map(|k| key_label(*k))
        .collect::<Vec<_>>()
        .join(" + ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Vec<Conflict> {
        probe(&Chord::parse(s).unwrap())
            .into_iter()
            .filter(|c| *c != Conflict::Registered)
            .collect()
    }

    #[test]
    fn known_tables() {
        assert!(p("LWin+D").iter().any(|c| matches!(c, Conflict::System(_))));
        assert!(p("LAlt+Tab")
            .iter()
            .any(|c| matches!(c, Conflict::System(_))));
        assert_eq!(p("A"), vec![Conflict::Typing]);
        assert_eq!(p("Space"), vec![Conflict::Typing]);
        assert!(p("Ctrl+Shift+F9").is_empty());
        assert!(p("Num1+Num2").is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn app_overlays_warn() {
        assert!(p("LShift+Tab").contains(&Conflict::App("Steam")));
        assert!(p("RAlt+Z").contains(&Conflict::App("NVIDIA")));
        assert!(p("LWin+LAlt+R").contains(&Conflict::System("Xbox Game Bar")));
    }
}
