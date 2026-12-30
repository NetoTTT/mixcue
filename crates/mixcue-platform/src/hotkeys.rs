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
    /// Another running app registered this exact shortcut with the OS.
    Registered,
    /// Reserved by the operating system or desktop.
    System(&'static str),
    /// Default shortcut of a popular app that listens without registering it.
    App(&'static str),
    /// A bare typing key: it fires while the user types.
    Typing,
}

impl Conflict {
    pub fn is_hard(self) -> bool {
        matches!(self, Conflict::Registered | Conflict::System(_))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unavailable {
    /// Wayland without the GlobalShortcuts portal.
    Wayland,
    Failed(String),
}

pub type Sink = Box<dyn Fn(HotkeyEvent) + Send + 'static>;

pub trait HotkeyBackend: Send {
    fn set_bindings(&mut self, bindings: Vec<(Chord, u32)>);
    /// Paused: no matching and no input registration at all.
    fn set_paused(&mut self, paused: bool);
    /// Recording: raw key downs and ups go to the sink instead of the matcher.
    fn set_recording(&mut self, recording: bool);
}

/// Starts the input thread. It stops when the returned backend is dropped.
pub fn start(sink: Sink) -> Result<Box<dyn HotkeyBackend>, Unavailable> {
    crate::imp::hotkeys::start(sink)
}

/// Everything known about who else uses `chord`, most severe first.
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

pub(crate) const WIN_ANY: &str = "Win+*";

/// Key name in the current keyboard layout, for display only.
pub fn key_label(key: KeyId) -> String {
    if let Some(b) = key.mouse_button() {
        return format!("Mouse {b}");
    }
    crate::imp::hotkeys::layout_name(key).unwrap_or_else(|| key.to_string())
}

/// True when one of MixCue's own windows has the keyboard focus.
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
