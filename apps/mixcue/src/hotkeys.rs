use crate::i18n::{tr, trf};
use crate::{library, AppWindow, Typing};
use mixcue_core::TriggerMode;
use mixcue_platform::hotkeys::{
    self as platform, Chord, Conflict, HotkeyBackend, HotkeyEvent, KeyId, Unavailable,
};
use slint::ComponentHandle;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;

const STOP_ALL: u32 = u32::MAX - 1;
const TOGGLE_MONITOR: u32 = u32::MAX - 2;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Sound(i32),
    StopAll,
    ToggleMonitor,
}

impl Target {
    fn binding_id(self) -> u32 {
        match self {
            Target::Sound(id) => id as u32,
            Target::StopAll => STOP_ALL,
            Target::ToggleMonitor => TOGGLE_MONITOR,
        }
    }
}

struct Recorder {
    target: Target,
    held: Vec<KeyId>,
    keys: Vec<KeyId>,
    replace: Option<Target>,
}

thread_local! {
    static BACKEND: RefCell<Option<Box<dyn HotkeyBackend>>> = const { RefCell::new(None) };
    static UNAVAILABLE: Cell<bool> = const { Cell::new(false) };
    static REC: RefCell<Option<Recorder>> = const { RefCell::new(None) };
    static TYPING: Cell<bool> = const { Cell::new(false) };
    static HOLDING: RefCell<HashSet<i32>> = RefCell::new(HashSet::new());
}

pub fn label(stored: &str) -> String {
    Chord::parse(stored).map_or_else(|_| stored.to_string(), |c| platform::chord_label(&c))
}

fn with_backend(f: impl FnOnce(&mut dyn HotkeyBackend)) {
    BACKEND.with(|b| {
        if let Some(b) = b.borrow_mut().as_mut() {
            f(b.as_mut());
        }
    });
}

struct Named {
    target: Target,
    name: String,
    chord: Chord,
}

fn all_bindings() -> Vec<Named> {
    let mut out: Vec<Named> = library::hotkey_bindings()
        .into_iter()
        .filter_map(|b| {
            Some(Named {
                target: Target::Sound(b.id),
                name: b.name,
                chord: Chord::parse(&b.hotkey).ok()?,
            })
        })
        .collect();
    let (stop, monitor) = crate::SETTINGS.with(|s| {
        let s = s.borrow();
        (s.hotkeys.stop_all.clone(), s.hotkeys.toggle_monitor.clone())
    });
    for (target, value, name) in [
        (Target::StopAll, stop, tr("Stop all sounds")),
        (
            Target::ToggleMonitor,
            monitor,
            tr("Turn Hear myself on or off"),
        ),
    ] {
        if let Some(chord) = value.and_then(|v| Chord::parse(&v).ok()) {
            out.push(Named {
                target,
                name,
                chord,
            });
        }
    }
    out
}

pub fn rebind() {
    let list: Vec<(Chord, u32)> = all_bindings()
        .iter()
        .map(|b| (b.chord, b.target.binding_id()))
        .collect();
    with_backend(|b| b.set_bindings(list));
}

fn show_globals(ui: &AppWindow) {
    crate::SETTINGS.with(|s| {
        let s = s.borrow();
        let l = |v: &Option<String>| v.as_deref().map(label).unwrap_or_default();
        ui.set_stop_all_hotkey(l(&s.hotkeys.stop_all).into());
        ui.set_monitor_hotkey(l(&s.hotkeys.toggle_monitor).into());
    });
}

pub fn setup(ui: &AppWindow) {
    let weak = ui.as_weak();
    let sink: platform::Sink = Box::new(move |ev| {
        let w = weak.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = w.upgrade() {
                handle(&ui, ev);
            }
        });
    });
    match platform::start(sink) {
        Ok(b) => BACKEND.with(|s| *s.borrow_mut() = Some(b)),
        Err(e) => {
            UNAVAILABLE.with(|u| u.set(true));
            if let Unavailable::Failed(m) = e {
                eprintln!("hotkeys unavailable: {m}");
            }
        }
    }
    rebind();
    show_globals(ui);
    report_taken(ui);

    ui.global::<Typing>()
        .on_changed(|on| TYPING.with(|t| t.set(on)));
    let weak = ui.as_weak();
    ui.on_set_hotkey(move |id| {
        if let Some(ui) = weak.upgrade() {
            open(&ui, Target::Sound(id));
        }
    });
    let weak = ui.as_weak();
    ui.on_set_global_hotkey(move |i| {
        if let Some(ui) = weak.upgrade() {
            open(
                &ui,
                if i == 0 {
                    Target::StopAll
                } else {
                    Target::ToggleMonitor
                },
            );
        }
    });
    let weak = ui.as_weak();
    ui.on_rec_confirm(move || {
        if let Some(ui) = weak.upgrade() {
            confirm(&ui);
        }
    });
    let weak = ui.as_weak();
    ui.on_rec_cancel(move || {
        if let Some(ui) = weak.upgrade() {
            close(&ui);
        }
    });
    let weak = ui.as_weak();
    ui.on_rec_clear(move || {
        let Some(ui) = weak.upgrade() else { return };
        REC.with(|r| {
            if let Some(r) = r.borrow_mut().as_mut() {
                r.keys.clear();
                r.held.clear();
                r.replace = None;
            }
        });
        show(&ui);
    });
}

pub fn shutdown() {
    BACKEND.with(|b| b.borrow_mut().take());
}

fn report_taken(ui: &AppWindow) {
    let taken: Vec<String> = all_bindings()
        .into_iter()
        .filter(|b| platform::probe(&b.chord).contains(&Conflict::Registered))
        .map(|b| format!("{} ({})", b.name, platform::chord_label(&b.chord)))
        .collect();
    if !taken.is_empty() {
        ui.set_notice(
            trf(
                "These hotkeys are now used by another app and may not work: {}",
                &[&taken.join(", ")],
            )
            .into(),
        );
    }
}

/// True while a hold started by a hotkey is still held, so a late decode may still start it.
pub fn still_held(id: i32) -> bool {
    HOLDING.with(|h| h.borrow().contains(&id))
}

fn handle(ui: &AppWindow, ev: HotkeyEvent) {
    match ev {
        HotkeyEvent::KeyDown(k) => record_down(ui, k),
        HotkeyEvent::KeyUp(k) => record_up(ui, k),
        HotkeyEvent::Pressed(id) => {
            if REC.with(|r| r.borrow().is_some()) {
                return;
            }
            if TYPING.with(Cell::get) && platform::app_is_foreground() {
                return;
            }
            match id {
                STOP_ALL => crate::stop_all(ui),
                TOGGLE_MONITOR => crate::toggle_hear_myself(ui),
                _ => press_sound(ui, id as i32),
            }
        }
        HotkeyEvent::Released(id) => {
            let id = id as i32;
            if HOLDING.with(|h| h.borrow_mut().remove(&id)) {
                crate::stop_sound(ui, id);
            }
        }
    }
}

fn press_sound(ui: &AppWindow, id: i32) {
    let Some((_, mode, _)) = library::sound_info(id) else {
        return;
    };
    match mode {
        TriggerMode::Hold => {
            HOLDING.with(|h| h.borrow_mut().insert(id));
            crate::play(ui, id, true);
        }
        TriggerMode::Toggle if crate::playing_ids().contains(&id) => crate::stop_sound(ui, id),
        TriggerMode::Toggle | TriggerMode::OneShot => crate::play(ui, id, false),
    }
}

fn current(target: Target) -> Option<String> {
    match target {
        Target::Sound(id) => library::hotkey_bindings()
            .into_iter()
            .find(|b| b.id == id)
            .map(|b| b.hotkey),
        Target::StopAll => crate::SETTINGS.with(|s| s.borrow().hotkeys.stop_all.clone()),
        Target::ToggleMonitor => {
            crate::SETTINGS.with(|s| s.borrow().hotkeys.toggle_monitor.clone())
        }
    }
}

fn open(ui: &AppWindow, target: Target) {
    let keys = current(target)
        .and_then(|h| Chord::parse(&h).ok())
        .map(|c| c.keys().to_vec())
        .unwrap_or_default();
    let title = match target {
        Target::Sound(id) => library::sound_info(id).map(|i| i.0).unwrap_or_default(),
        Target::StopAll => tr("Stop all sounds"),
        Target::ToggleMonitor => tr("Turn Hear myself on or off"),
    };
    REC.with(|r| {
        *r.borrow_mut() = Some(Recorder {
            target,
            held: Vec::new(),
            keys,
            replace: None,
        })
    });
    HOLDING.with(|h| h.borrow_mut().clear());
    ui.set_rec_title(title.into());
    ui.set_rec_available(!UNAVAILABLE.with(Cell::get));
    ui.set_rec_open(true);
    with_backend(|b| b.set_recording(true));
    show(ui);
}

fn close(ui: &AppWindow) {
    REC.with(|r| r.borrow_mut().take());
    ui.set_rec_open(false);
    with_backend(|b| b.set_recording(false));
    rebind();
}

fn generic(k: KeyId) -> KeyId {
    k.modifier().unwrap_or(k)
}

const ESC: KeyId = KeyId(0x01);
const ENTER: KeyId = KeyId(0x1C);
const NUM_ENTER: KeyId = KeyId(0xE01C);

fn record_down(ui: &AppWindow, key: KeyId) {
    enum Action {
        None,
        Cancel,
        Confirm,
        Show,
    }
    let action = REC.with(|r| {
        let mut r = r.borrow_mut();
        let Some(r) = r.as_mut() else {
            return Action::None;
        };
        if r.held.contains(&key) {
            return Action::None;
        }
        if r.held.is_empty() && key == ESC {
            return Action::Cancel;
        }
        if r.held.is_empty() && (key == ENTER || key == NUM_ENTER) {
            return Action::Confirm;
        }
        if r.held.is_empty() {
            r.keys.clear();
            r.replace = None;
        }
        r.held.push(key);
        let k = generic(key);
        if !r.keys.contains(&k) && r.keys.len() < mixcue_core::hotkey::MAX_KEYS {
            r.keys.push(k);
        }
        Action::Show
    });
    match action {
        Action::Cancel => close(ui),
        Action::Confirm => confirm(ui),
        Action::Show => show(ui),
        Action::None => {}
    }
}

fn record_up(ui: &AppWindow, key: KeyId) {
    let changed = REC.with(|r| {
        let mut r = r.borrow_mut();
        let Some(r) = r.as_mut() else { return false };
        let before = r.held.len();
        r.held.retain(|k| *k != key);
        before != r.held.len()
    });
    if changed {
        show(ui);
    }
}

fn show(ui: &AppWindow) {
    let Some((target, keys, complete)) = REC.with(|r| {
        r.borrow()
            .as_ref()
            .map(|r| (r.target, r.keys.clone(), r.held.is_empty()))
    }) else {
        return;
    };
    let chord = Chord::new(&keys).ok();
    ui.set_rec_keys(
        chord
            .map(|c| platform::chord_label(&c))
            .unwrap_or_default()
            .into(),
    );
    let (kind, text, replace) = match chord {
        Some(c) if complete => validate(&c, target),
        _ => (0, String::new(), None),
    };
    REC.with(|r| {
        if let Some(r) = r.borrow_mut().as_mut() {
            r.replace = replace;
        }
    });
    ui.set_rec_status_kind(kind);
    ui.set_rec_status(text.into());
    ui.set_rec_replace(replace.is_some());
}

const OK: i32 = 1;
const WARN: i32 = 2;
const ERROR: i32 = 3;

fn validate(chord: &Chord, target: Target) -> (i32, String, Option<Target>) {
    let others: Vec<Named> = all_bindings()
        .into_iter()
        .filter(|b| b.target != target)
        .collect();
    if let Some(b) = others.iter().find(|b| b.chord.overlaps(chord)) {
        return (
            ERROR,
            trf("Used by another MixCue sound: {}", &[&b.name]),
            Some(b.target),
        );
    }
    let mut messages = Vec::new();
    let mut kind = OK;
    for c in platform::probe(chord) {
        let (k, m) = match c {
            Conflict::Registered => (ERROR, tr("Already used by another app.")),
            Conflict::System("Windows") => (ERROR, tr("Used by Windows.")),
            Conflict::System(owner) => (ERROR, trf("Used by {}.", &[owner])),
            Conflict::App(owner) => (
                WARN,
                trf("Often used by {}. It may trigger both.", &[owner]),
            ),
            Conflict::Typing => (WARN, tr("This key will trigger while you type.")),
        };
        kind = kind.max(k);
        messages.push(m);
    }
    if let Some(b) = others
        .iter()
        .find(|b| b.chord.is_subset_of(chord) || chord.is_subset_of(&b.chord))
    {
        kind = kind.max(WARN);
        messages.push(trf("Shares keys with {} in MixCue.", &[&b.name]));
    }
    if messages.is_empty() {
        messages.push(tr("Ready to use."));
    }
    (kind, messages.join(" "), None)
}

fn store(ui: &AppWindow, target: Target, value: Option<String>) {
    match target {
        Target::Sound(id) => library::set_hotkey(ui, id, value),
        Target::StopAll => crate::save_settings(|s| s.hotkeys.stop_all = value),
        Target::ToggleMonitor => crate::save_settings(|s| s.hotkeys.toggle_monitor = value),
    }
}

fn confirm(ui: &AppWindow) {
    let Some(r) = REC.with(|r| r.borrow_mut().take()) else {
        return;
    };
    let value = Chord::new(&r.keys).ok().map(|c| c.to_string());
    if let (Some(other), Some(_)) = (r.replace, &value) {
        store(ui, other, None);
    }
    store(ui, r.target, value);
    show_globals(ui);
    close(ui);
}
