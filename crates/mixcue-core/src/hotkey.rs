use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

pub const MAX_KEYS: usize = 5;
const MAX_PRESSED: usize = 16;

const E0: u16 = 0xE000;
const E1: u16 = 0xE100;
const MOUSE: u16 = 0xF000;
const GENERIC: u16 = 0xF100;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyId(pub u16);

impl KeyId {
    pub const CTRL: KeyId = KeyId(GENERIC | 1);
    pub const SHIFT: KeyId = KeyId(GENERIC | 2);
    pub const ALT: KeyId = KeyId(GENERIC | 3);
    pub const WIN: KeyId = KeyId(GENERIC | 4);
    pub const LCTRL: KeyId = KeyId(0x1D);
    pub const RCTRL: KeyId = KeyId(E0 | 0x1D);
    pub const LSHIFT: KeyId = KeyId(0x2A);
    pub const RSHIFT: KeyId = KeyId(0x36);
    pub const LALT: KeyId = KeyId(0x38);
    pub const RALT: KeyId = KeyId(E0 | 0x38);
    pub const LWIN: KeyId = KeyId(E0 | 0x5B);
    pub const RWIN: KeyId = KeyId(E0 | 0x5C);

    pub const fn scan(code: u8, e0: bool) -> KeyId {
        KeyId(if e0 { E0 | code as u16 } else { code as u16 })
    }

    pub const fn pause() -> KeyId {
        KeyId(E1 | 0x1D)
    }

    pub const fn mouse(button: u8) -> KeyId {
        KeyId(MOUSE | button as u16)
    }

    pub fn is_mouse(self) -> bool {
        self.0 & 0xFF00 == MOUSE
    }

    pub fn mouse_button(self) -> Option<u8> {
        self.is_mouse().then_some((self.0 & 0xFF) as u8)
    }

    pub fn is_generic(self) -> bool {
        self.0 & 0xFF00 == GENERIC
    }

    pub fn scan_code(self) -> Option<(u8, bool)> {
        match self.0 & 0xFF00 {
            0 => Some((self.0 as u8, false)),
            E0 => Some((self.0 as u8, true)),
            _ => None,
        }
    }

    pub fn modifier(self) -> Option<KeyId> {
        match self {
            KeyId::CTRL | KeyId::LCTRL | KeyId::RCTRL => Some(KeyId::CTRL),
            KeyId::SHIFT | KeyId::LSHIFT | KeyId::RSHIFT => Some(KeyId::SHIFT),
            KeyId::ALT | KeyId::LALT | KeyId::RALT => Some(KeyId::ALT),
            KeyId::WIN | KeyId::LWIN | KeyId::RWIN => Some(KeyId::WIN),
            _ => None,
        }
    }

    pub fn is_modifier(self) -> bool {
        self.modifier().is_some()
    }

    pub fn covers(self, pressed: KeyId) -> bool {
        self == pressed || (self.is_generic() && pressed.modifier() == Some(self))
    }

    pub fn name(self) -> Option<&'static str> {
        NAMES.iter().find(|(k, _)| *k == self.0).map(|(_, n)| *n)
    }

    pub fn from_name(name: &str) -> Option<KeyId> {
        let found = NAMES
            .iter()
            .find(|(_, n)| n.eq_ignore_ascii_case(name))
            .map(|(k, _)| KeyId(*k));
        found.or_else(|| {
            let rest = name
                .get(..5)
                .filter(|p| p.eq_ignore_ascii_case("mouse"))
                .map(|_| &name[5..])?;
            let b: u8 = rest.parse().ok()?;
            (1..=5).contains(&b).then(|| KeyId::mouse(b))
        })
    }

    pub fn is_typing_key(self) -> bool {
        matches!(self.0, 0x02..=0x0D | 0x10..=0x1B | 0x1E..=0x29 | 0x2B..=0x35 | 0x39)
    }
}

impl fmt::Display for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.name(), self.mouse_button()) {
            (Some(n), _) => f.write_str(n),
            (None, Some(b)) => write!(f, "Mouse{b}"),
            (None, None) => write!(f, "Key{:04X}", self.0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChordError {
    Empty,
    TooMany,
    UnknownKey,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Chord {
    keys: [KeyId; MAX_KEYS],
    len: u8,
}

impl Chord {
    pub fn new(keys: &[KeyId]) -> Result<Chord, ChordError> {
        let mut c = Chord {
            keys: [KeyId(0); MAX_KEYS],
            len: 0,
        };
        for &k in keys {
            if c.keys().contains(&k) {
                continue;
            }
            if c.len as usize == MAX_KEYS {
                return Err(ChordError::TooMany);
            }
            c.keys[c.len as usize] = k;
            c.len += 1;
        }
        if c.len == 0 {
            return Err(ChordError::Empty);
        }
        c.keys[..c.len as usize].sort_by_key(|k| sort_key(*k));
        Ok(c)
    }

    pub fn parse(text: &str) -> Result<Chord, ChordError> {
        let mut keys = [KeyId(0); MAX_KEYS + 1];
        let mut n = 0;
        for part in text.split('+').map(str::trim).filter(|p| !p.is_empty()) {
            if n == keys.len() {
                return Err(ChordError::TooMany);
            }
            keys[n] = KeyId::from_name(part).ok_or(ChordError::UnknownKey)?;
            n += 1;
        }
        Chord::new(&keys[..n])
    }

    pub fn keys(&self) -> &[KeyId] {
        &self.keys[..self.len as usize]
    }

    pub fn len(&self) -> usize {
        self.len as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn uses_mouse(&self) -> bool {
        self.keys().iter().any(|k| k.is_mouse())
    }

    pub fn split_modifiers(&self) -> Option<([KeyId; 4], usize, KeyId)> {
        let mut mods = [KeyId(0); 4];
        let mut n = 0;
        let mut main = None;
        for &k in self.keys() {
            match k.modifier() {
                Some(m) if !mods[..n].contains(&m) => {
                    mods[n] = m;
                    n += 1;
                }
                Some(_) => {}
                None if main.is_none() && !k.is_mouse() => main = Some(k),
                None => return None,
            }
        }
        main.map(|m| (mods, n, m))
    }

    pub fn is_plain_typing(&self) -> bool {
        self.keys().iter().all(|k| k.is_typing_key())
    }

    pub fn is_subset_of(&self, other: &Chord) -> bool {
        self.len < other.len
            && self
                .keys()
                .iter()
                .all(|a| other.keys().iter().any(|b| a.covers(*b) || b.covers(*a)))
    }

    pub fn overlaps(&self, other: &Chord) -> bool {
        self.len == other.len
            && self
                .keys()
                .iter()
                .all(|a| other.keys().iter().any(|b| a.covers(*b) || b.covers(*a)))
    }

    pub fn matches_pattern(&self, pattern: &Chord) -> bool {
        self.overlaps(pattern)
    }
}

fn sort_key(k: KeyId) -> (u8, u16) {
    let rank = match k.modifier() {
        Some(KeyId::CTRL) => 0,
        Some(KeyId::SHIFT) => 1,
        Some(KeyId::ALT) => 2,
        Some(KeyId::WIN) => 3,
        _ if k.is_mouse() => 5,
        _ => 4,
    };
    (rank, k.0)
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, k) in self.keys().iter().enumerate() {
            if i > 0 {
                f.write_str("+")?;
            }
            write!(f, "{k}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Chord({self})")
    }
}

impl std::str::FromStr for Chord {
    type Err = ChordError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Chord::parse(s)
    }
}

impl Serialize for Chord {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Chord {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Chord::parse(&s).map_err(|e| serde::de::Error::custom(format!("{e:?}")))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchEvent {
    Pressed(u32),
    Released(u32),
}

#[derive(Debug, Clone, Copy)]
struct Binding {
    chord: Chord,
    id: u32,
    fired: bool,
    latched: bool,
}

#[derive(Debug, Default)]
pub struct ChordMatcher {
    bindings: Vec<Binding>,
    pressed: [KeyId; MAX_PRESSED],
    count: usize,
}

impl ChordMatcher {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_bindings(&mut self, bindings: &[(Chord, u32)]) {
        self.bindings = bindings
            .iter()
            .map(|&(chord, id)| Binding {
                chord,
                id,
                fired: false,
                latched: false,
            })
            .collect();
        self.bindings.sort_by_key(|b| {
            let generic = b.chord.keys().iter().filter(|k| k.is_generic()).count();
            (std::cmp::Reverse(b.chord.len), generic)
        });
        self.reset();
    }

    pub fn uses_mouse(&self) -> bool {
        self.bindings.iter().any(|b| b.chord.uses_mouse())
    }

    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }

    pub fn pressed(&self) -> &[KeyId] {
        &self.pressed[..self.count]
    }

    pub fn reset_with(&mut self, mut emit: impl FnMut(MatchEvent)) {
        for b in &mut self.bindings {
            b.latched = false;
            if b.fired {
                b.fired = false;
                emit(MatchEvent::Released(b.id));
            }
        }
        self.count = 0;
    }

    pub fn forget(
        &mut self,
        mut released: impl FnMut(KeyId) -> bool,
        mut emit: impl FnMut(MatchEvent),
    ) {
        let stale: Vec<KeyId> = self
            .pressed()
            .iter()
            .copied()
            .filter(|k| released(*k))
            .collect();
        for k in stale {
            self.key_up(k, &mut emit);
        }
    }

    pub fn reset(&mut self) {
        self.reset_with(|_| {});
    }

    pub fn key_down(&mut self, key: KeyId, mut emit: impl FnMut(MatchEvent)) {
        if self.pressed().contains(&key) {
            return;
        }
        if self.count == MAX_PRESSED {
            return;
        }
        self.pressed[self.count] = key;
        self.count += 1;
        let pressed = &self.pressed[..self.count];
        if let Some(b) = self.bindings.iter_mut().find(|b| {
            !b.latched && b.chord.keys().iter().any(|c| c.covers(key)) && exact(&b.chord, pressed)
        }) {
            b.fired = true;
            b.latched = true;
            emit(MatchEvent::Pressed(b.id));
        }
    }

    pub fn key_up(&mut self, key: KeyId, mut emit: impl FnMut(MatchEvent)) {
        let Some(i) = self.pressed().iter().position(|k| *k == key) else {
            return;
        };
        self.pressed.copy_within(i + 1..self.count, i);
        self.count -= 1;
        let pressed = &self.pressed[..self.count];
        for b in &mut self.bindings {
            if b.latched
                && !pressed
                    .iter()
                    .any(|p| b.chord.keys().iter().any(|c| c.covers(*p)))
            {
                b.latched = false;
            }
            if b.fired && b.chord.keys().iter().any(|c| c.covers(key)) {
                let still = b
                    .chord
                    .keys()
                    .iter()
                    .all(|c| pressed.iter().any(|p| c.covers(*p)));
                if !still {
                    b.fired = false;
                    emit(MatchEvent::Released(b.id));
                }
            }
        }
    }
}

fn exact(chord: &Chord, pressed: &[KeyId]) -> bool {
    let keys = chord.keys();
    let mut relevant = 0;
    for p in pressed {
        let covered = keys.iter().any(|c| c.covers(*p));
        if covered {
            relevant += 1;
        } else if p.is_modifier() {
            return false;
        }
    }
    relevant == keys.len() && keys.iter().all(|c| pressed.iter().any(|p| c.covers(*p)))
}

static NAMES: &[(u16, &str)] = &[
    (GENERIC | 1, "Ctrl"),
    (GENERIC | 2, "Shift"),
    (GENERIC | 3, "Alt"),
    (GENERIC | 4, "Win"),
    (0x01, "Esc"),
    (0x02, "1"),
    (0x03, "2"),
    (0x04, "3"),
    (0x05, "4"),
    (0x06, "5"),
    (0x07, "6"),
    (0x08, "7"),
    (0x09, "8"),
    (0x0A, "9"),
    (0x0B, "0"),
    (0x0C, "Minus"),
    (0x0D, "Equal"),
    (0x0E, "Backspace"),
    (0x0F, "Tab"),
    (0x10, "Q"),
    (0x11, "W"),
    (0x12, "E"),
    (0x13, "R"),
    (0x14, "T"),
    (0x15, "Y"),
    (0x16, "U"),
    (0x17, "I"),
    (0x18, "O"),
    (0x19, "P"),
    (0x1A, "LBracket"),
    (0x1B, "RBracket"),
    (0x1C, "Enter"),
    (0x1D, "LCtrl"),
    (0x1E, "A"),
    (0x1F, "S"),
    (0x20, "D"),
    (0x21, "F"),
    (0x22, "G"),
    (0x23, "H"),
    (0x24, "J"),
    (0x25, "K"),
    (0x26, "L"),
    (0x27, "Semicolon"),
    (0x28, "Quote"),
    (0x29, "Backquote"),
    (0x2A, "LShift"),
    (0x2B, "Backslash"),
    (0x2C, "Z"),
    (0x2D, "X"),
    (0x2E, "C"),
    (0x2F, "V"),
    (0x30, "B"),
    (0x31, "N"),
    (0x32, "M"),
    (0x33, "Comma"),
    (0x34, "Period"),
    (0x35, "Slash"),
    (0x36, "RShift"),
    (0x37, "NumMultiply"),
    (0x38, "LAlt"),
    (0x39, "Space"),
    (0x3A, "CapsLock"),
    (0x3B, "F1"),
    (0x3C, "F2"),
    (0x3D, "F3"),
    (0x3E, "F4"),
    (0x3F, "F5"),
    (0x40, "F6"),
    (0x41, "F7"),
    (0x42, "F8"),
    (0x43, "F9"),
    (0x44, "F10"),
    (0x45, "NumLock"),
    (0x46, "ScrollLock"),
    (0x47, "Num7"),
    (0x48, "Num8"),
    (0x49, "Num9"),
    (0x4A, "NumSubtract"),
    (0x4B, "Num4"),
    (0x4C, "Num5"),
    (0x4D, "Num6"),
    (0x4E, "NumAdd"),
    (0x4F, "Num1"),
    (0x50, "Num2"),
    (0x51, "Num3"),
    (0x52, "Num0"),
    (0x53, "NumDecimal"),
    (0x56, "IntlBackslash"),
    (0x57, "F11"),
    (0x58, "F12"),
    (0x64, "F13"),
    (0x65, "F14"),
    (0x66, "F15"),
    (0x67, "F16"),
    (0x68, "F17"),
    (0x69, "F18"),
    (0x6A, "F19"),
    (0x6B, "F20"),
    (0x6C, "F21"),
    (0x6D, "F22"),
    (0x6E, "F23"),
    (0x76, "F24"),
    (E0 | 0x10, "MediaPrev"),
    (E0 | 0x19, "MediaNext"),
    (E0 | 0x1C, "NumEnter"),
    (E0 | 0x1D, "RCtrl"),
    (E0 | 0x20, "VolumeMute"),
    (E0 | 0x22, "MediaPlayPause"),
    (E0 | 0x24, "MediaStop"),
    (E0 | 0x2E, "VolumeDown"),
    (E0 | 0x30, "VolumeUp"),
    (E0 | 0x35, "NumDivide"),
    (E0 | 0x37, "PrintScreen"),
    (E0 | 0x38, "RAlt"),
    (E0 | 0x47, "Home"),
    (E0 | 0x48, "Up"),
    (E0 | 0x49, "PageUp"),
    (E0 | 0x4B, "Left"),
    (E0 | 0x4D, "Right"),
    (E0 | 0x4F, "End"),
    (E0 | 0x50, "Down"),
    (E0 | 0x51, "PageDown"),
    (E0 | 0x52, "Insert"),
    (E0 | 0x53, "Delete"),
    (E0 | 0x5B, "LWin"),
    (E0 | 0x5C, "RWin"),
    (E0 | 0x5D, "Menu"),
    (E1 | 0x1D, "Pause"),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn c(s: &str) -> Chord {
        Chord::parse(s).unwrap()
    }

    fn k(s: &str) -> KeyId {
        KeyId::from_name(s).unwrap()
    }

    fn run(m: &mut ChordMatcher, steps: &[(&str, bool)]) -> Vec<MatchEvent> {
        let mut out = Vec::new();
        for (key, down) in steps {
            if *down {
                m.key_down(k(key), |e| out.push(e));
            } else {
                m.key_up(k(key), |e| out.push(e));
            }
        }
        out
    }

    fn matcher(b: &[(&str, u32)]) -> ChordMatcher {
        let mut m = ChordMatcher::new();
        let v: Vec<_> = b.iter().map(|(s, id)| (c(s), *id)).collect();
        m.set_bindings(&v);
        m
    }

    use MatchEvent::{Pressed, Released};

    #[test]
    fn parse_sorts_and_round_trips() {
        assert_eq!(c("F1+LShift+LCtrl").to_string(), "LCtrl+LShift+F1");
        assert_eq!(c("Num2+Num1").to_string(), "Num1+Num2");
        assert_eq!(c("mouse4").to_string(), "Mouse4");
        assert_eq!(c("Ctrl+A"), c("a+ctrl"));
        assert_eq!(c("F1").len(), 1);
        for s in [
            "LCtrl+LShift+F1",
            "Ctrl+Alt+Delete",
            "Mouse5+Space",
            "Pause",
        ] {
            assert_eq!(c(&c(s).to_string()), c(s));
        }
    }

    #[test]
    fn parse_rejects_bad_input() {
        assert_eq!(Chord::parse(""), Err(ChordError::Empty));
        assert_eq!(Chord::parse("Ctrl+Nope"), Err(ChordError::UnknownKey));
        assert_eq!(Chord::parse("A+B+C+D+E+F"), Err(ChordError::TooMany));
        assert_eq!(c("A+A+B").len(), 2);
        assert_eq!(c("A+B+C+D+E").len(), 5);
        assert_eq!(Chord::parse("Mouse9"), Err(ChordError::UnknownKey));
    }

    #[test]
    fn serde_uses_the_string_form() {
        let j = serde_json::to_string(&c("Shift+Ctrl+F2")).unwrap();
        assert_eq!(j, "\"Ctrl+Shift+F2\"");
        let back: Chord = serde_json::from_str(&j).unwrap();
        assert_eq!(back, c("Ctrl+Shift+F2"));
    }

    #[test]
    fn every_name_round_trips() {
        for (code, name) in NAMES {
            assert_eq!(KeyId::from_name(name), Some(KeyId(*code)), "{name}");
        }
    }

    #[test]
    fn fires_in_any_order() {
        let mut m = matcher(&[("LCtrl+LShift+F1", 1)]);
        let e = run(&mut m, &[("F1", true), ("LShift", true), ("LCtrl", true)]);
        assert_eq!(e, vec![Pressed(1)]);
        let e = run(
            &mut m,
            &[("LShift", false), ("F1", false), ("LCtrl", false)],
        );
        assert_eq!(e, vec![Released(1)]);
    }

    #[test]
    fn multi_key_without_modifiers() {
        let mut m = matcher(&[("Num1+Num2+Num3+Num4+Num5", 7)]);
        let downs = ["Num3", "Num5", "Num1", "Num4", "Num2"];
        let mut e = Vec::new();
        for (i, d) in downs.iter().enumerate() {
            e = run(&mut m, &[(d, true)]);
            if i < 4 {
                assert!(e.is_empty());
            }
        }
        assert_eq!(e, vec![Pressed(7)]);
    }

    #[test]
    fn extra_modifier_cancels() {
        let mut m = matcher(&[("Ctrl+F1", 1)]);
        let e = run(&mut m, &[("LCtrl", true), ("LShift", true), ("F1", true)]);
        assert!(e.is_empty());
        let e = run(&mut m, &[("LShift", false), ("F1", false), ("F1", true)]);
        assert_eq!(e, vec![Pressed(1)]);
    }

    #[test]
    fn held_movement_keys_do_not_block() {
        let mut m = matcher(&[("F6", 1), ("Ctrl+F1", 2)]);
        let e = run(
            &mut m,
            &[("W", true), ("A", true), ("F6", true), ("F6", false)],
        );
        assert_eq!(e, vec![Pressed(1), Released(1)]);
        let e = run(&mut m, &[("LCtrl", true), ("F1", true)]);
        assert_eq!(e, vec![Pressed(2)]);
    }

    #[test]
    fn unrelated_key_does_not_fire_a_held_chord() {
        let mut m = matcher(&[("A+B", 1)]);
        let e = run(
            &mut m,
            &[("A", true), ("B", true), ("B", false), ("C", true)],
        );
        assert_eq!(e, vec![Pressed(1), Released(1)]);
    }

    #[test]
    fn forget_drops_stale_keys() {
        let mut m = matcher(&[("F6", 1)]);
        let e = run(&mut m, &[("LCtrl", true), ("F6", true)]);
        assert!(e.is_empty());
        m.forget(|k| k == KeyId::LCTRL, |_| {});
        let e = run(&mut m, &[("F6", false), ("F6", true)]);
        assert_eq!(e, vec![Pressed(1)]);
    }

    #[test]
    fn generic_modifier_matches_either_side() {
        let mut m = matcher(&[("Ctrl+F1", 1)]);
        assert_eq!(
            run(&mut m, &[("RCtrl", true), ("F1", true)]),
            vec![Pressed(1)]
        );
        let mut m = matcher(&[("LCtrl+F1", 1)]);
        assert!(run(&mut m, &[("RCtrl", true), ("F1", true)]).is_empty());
        let mut m = matcher(&[("Ctrl+F1", 1)]);
        assert!(run(&mut m, &[("RCtrl", true), ("LCtrl", true), ("F1", true)]).is_empty());
    }

    #[test]
    fn repeat_is_ignored() {
        let mut m = matcher(&[("F5", 3)]);
        let e = run(
            &mut m,
            &[("F5", true), ("F5", true), ("F5", true), ("F5", false)],
        );
        assert_eq!(e, vec![Pressed(3), Released(3)]);
    }

    #[test]
    fn hold_releases_on_any_chord_key() {
        let mut m = matcher(&[("Alt+Num1", 2)]);
        let e = run(&mut m, &[("LAlt", true), ("Num1", true), ("LAlt", false)]);
        assert_eq!(e, vec![Pressed(2), Released(2)]);
        assert!(run(&mut m, &[("LAlt", true)]).is_empty());
        let e = run(
            &mut m,
            &[
                ("LAlt", false),
                ("Num1", false),
                ("Num1", true),
                ("LAlt", true),
            ],
        );
        assert_eq!(e, vec![Pressed(2)]);
    }

    #[test]
    fn fires_once_until_released() {
        let mut m = matcher(&[("A+B", 1)]);
        let e = run(
            &mut m,
            &[("A", true), ("B", true), ("C", true), ("C", false)],
        );
        assert_eq!(e, vec![Pressed(1)]);
    }

    #[test]
    fn longest_exact_match_wins() {
        let mut m = matcher(&[("Ctrl+A", 1), ("Ctrl+Shift+A", 2), ("LCtrl+LShift+A", 3)]);
        let e = run(&mut m, &[("LCtrl", true), ("LShift", true), ("A", true)]);
        assert_eq!(e, vec![Pressed(3)]);
        m.reset();
        let e = run(&mut m, &[("RCtrl", true), ("RShift", true), ("A", true)]);
        assert_eq!(e, vec![Pressed(2)]);
        m.reset();
        let e = run(&mut m, &[("LCtrl", true), ("A", true)]);
        assert_eq!(e, vec![Pressed(1)]);
    }

    #[test]
    fn unrelated_mouse_buttons_do_not_block() {
        let mut m = matcher(&[("F1", 1), ("Mouse4+F2", 2)]);
        let e = run(&mut m, &[("Mouse1", true), ("F1", true)]);
        assert_eq!(e, vec![Pressed(1)]);
        m.reset();
        let e = run(&mut m, &[("Mouse4", true), ("F2", true)]);
        assert_eq!(e, vec![Pressed(2)]);
    }

    #[test]
    fn reset_releases_active_holds() {
        let mut m = matcher(&[("F1", 1)]);
        run(&mut m, &[("F1", true)]);
        let mut e = Vec::new();
        m.reset_with(|x| e.push(x));
        assert_eq!(e, vec![Released(1)]);
        assert!(m.pressed().is_empty());
        assert!(run(&mut m, &[("F1", false)]).is_empty());
    }

    #[test]
    fn subset_and_overlap() {
        assert!(c("Ctrl+A").is_subset_of(&c("LCtrl+LShift+A")));
        assert!(!c("Ctrl+B").is_subset_of(&c("Ctrl+Shift+A")));
        assert!(c("Ctrl+A").overlaps(&c("LCtrl+A")));
        assert!(!c("LCtrl+A").overlaps(&c("RCtrl+A")));
    }

    #[test]
    fn shape_helpers() {
        let (mods, n, main) = c("LCtrl+RShift+F3").split_modifiers().unwrap();
        assert_eq!(&mods[..n], &[KeyId::CTRL, KeyId::SHIFT]);
        assert_eq!(main, k("F3"));
        assert!(c("A+B").split_modifiers().is_none());
        assert!(c("Mouse4").split_modifiers().is_none());
        assert!(c("A").is_plain_typing());
        assert!(c("Space").is_plain_typing());
        assert!(!c("Ctrl+A").is_plain_typing());
        assert!(!c("F1").is_plain_typing());
    }
}
