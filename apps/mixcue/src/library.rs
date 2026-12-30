use crate::i18n::{tr, trf};
use crate::{AppWindow, FolderItem, PickItem, SoundItem, SoundList, Source, TriggerMode};
use mixcue_core::library::{self, fold, Item, Library, Scan, ViewMode};
use mixcue_core::TriggerMode as Mode;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

enum Pending {
    Sound(Item),
    Folder(String),
    List(u32),
}

struct Editor {
    list: Option<u32>,
    picked: Vec<String>,
}

#[derive(Default)]
struct State {
    lib: Library,
    scan: Scan,
    items: Vec<Item>,
    ids: HashMap<String, i32>,
    keys: HashMap<i32, String>,
    view: Vec<Item>,
    source: (i32, i32),
    search: String,
    editor: Option<Editor>,
    pending: Option<Pending>,
    read_only: bool,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
    static SAVE: slint::Timer = slint::Timer::default();
    static MODELS: RefCell<Option<Models>> = const { RefCell::new(None) };
}

struct Models {
    sounds: Rc<VecModel<SoundItem>>,
    lists: Rc<VecModel<SoundList>>,
    folders: Rc<VecModel<FolderItem>>,
    picks: Rc<VecModel<PickItem>>,
}

const ALL: i32 = 0;
const FOLDER: i32 = 1;
const LIST: i32 = 2;

fn to_ui_mode(m: Mode) -> TriggerMode {
    match m {
        Mode::Hold => TriggerMode::Hold,
        Mode::Toggle => TriggerMode::Toggle,
        Mode::OneShot => TriggerMode::Oneshot,
    }
}

fn from_ui_mode(m: TriggerMode) -> Mode {
    match m {
        TriggerMode::Hold => Mode::Hold,
        TriggerMode::Toggle => Mode::Toggle,
        TriggerMode::Oneshot => Mode::OneShot,
    }
}

fn folder_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

pub fn save_now() {
    SAVE.with(|t| t.stop());
    if let Some(p) = library::path() {
        STATE.with(|s| {
            let s = s.borrow();
            if !s.read_only {
                let _ = s.lib.save_to(&p);
            }
        });
    }
}

fn persist() {
    SAVE.with(|t| {
        t.start(
            slint::TimerMode::SingleShot,
            Duration::from_millis(400),
            save_now,
        )
    });
}

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

fn id_for(s: &mut State, key: &str) -> i32 {
    if let Some(id) = s.ids.get(key) {
        return *id;
    }
    let id = s.ids.len() as i32;
    s.ids.insert(key.to_string(), id);
    s.keys.insert(id, key.to_string());
    crate::PATHS.with(|p| p.borrow_mut().insert(id, PathBuf::from(key)));
    id
}

pub fn key_of(id: i32) -> Option<String> {
    with_state(|s| s.keys.get(&id).cloned())
}

pub fn set_mode(ui: &AppWindow, id: i32, mode: TriggerMode) {
    let Some(key) = key_of(id) else { return };
    with_state(|s| s.lib.entry_mut(&key).mode = from_ui_mode(mode));
    persist();
    crate::with_sounds(ui, |m| crate::set_row(m, id, |r| r.mode = mode));
}

pub fn set_volume(ui: &AppWindow, id: i32, volume: f32) {
    let Some(key) = key_of(id) else { return };
    with_state(|s| s.lib.entry_mut(&key).volume = volume);
    persist();
    crate::with_sounds(ui, |m| crate::set_row(m, id, |r| r.volume = volume));
}

pub struct Binding {
    pub id: i32,
    pub name: String,
    pub hotkey: String,
}

pub fn hotkey_bindings() -> Vec<Binding> {
    with_state(|s| {
        let found: Vec<(String, String, String)> = s
            .lib
            .sounds
            .iter()
            .filter_map(|e| {
                let h = e.hotkey.clone().filter(|h| !h.is_empty())?;
                Some((e.path.clone(), display_name(e), h))
            })
            .collect();
        found
            .into_iter()
            .map(|(key, name, hotkey)| Binding {
                id: id_for(s, &key),
                name,
                hotkey,
            })
            .collect()
    })
}

fn display_name(e: &library::Entry) -> String {
    if !e.name.is_empty() {
        return e.name.clone();
    }
    Path::new(&e.path)
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| e.path.clone())
}

pub fn sound_info(id: i32) -> Option<(String, Mode, f32)> {
    let key = key_of(id)?;
    with_state(|s| {
        s.lib
            .entry(&key)
            .map(|e| (display_name(e), e.mode, e.volume))
    })
}

pub fn set_hotkey(ui: &AppWindow, id: i32, hotkey: Option<String>) {
    let Some(key) = key_of(id) else { return };
    let label = hotkey
        .as_deref()
        .map(crate::hotkeys::label)
        .unwrap_or_default();
    with_state(|s| s.lib.entry_mut(&key).hotkey = hotkey);
    persist();
    crate::with_sounds(ui, |m| crate::set_row(m, id, |r| r.hotkey = label.into()));
}

fn refresh(ui: &AppWindow) {
    with_state(|s| s.items = s.lib.resolve(&s.scan));
    render(ui);
}

fn render(ui: &AppWindow) {
    let playing: HashSet<i32> = crate::playing_ids()
        .into_iter()
        .chain(ui.get_sounds().iter().filter(|r| r.playing).map(|r| r.id))
        .collect();
    let (rows, lists, folders, title, total) = with_state(|s| {
        let (kind, sel) = s.source;
        let valid = match kind {
            FOLDER => (sel as usize) < s.lib.folders.len(),
            LIST => s.lib.lists.iter().any(|l| l.id as i32 == sel),
            _ => true,
        };
        if !valid {
            s.source = (ALL, -1);
        }
        let (kind, sel) = s.source;
        let base: Vec<Item> = match kind {
            FOLDER => s
                .items
                .iter()
                .filter(|it| it.folder == Some(sel as usize))
                .cloned()
                .collect(),
            LIST => {
                let list = s.lib.lists.iter().find(|l| l.id as i32 == sel).cloned();
                list.map(|l| s.lib.list_items(&l, &s.items))
                    .unwrap_or_default()
            }
            _ => s.items.clone(),
        };
        let needle = fold(s.search.trim());
        s.view = base
            .into_iter()
            .filter(|it| needle.is_empty() || fold(&it.name).contains(&needle))
            .collect();
        let view = s.view.clone();
        let rows: Vec<SoundItem> = view
            .iter()
            .map(|it| {
                let id = id_for(s, &it.key);
                let e = s.lib.entry(&it.key).cloned().unwrap_or_default();
                SoundItem {
                    id,
                    name: it.name.as_str().into(),
                    hotkey: e
                        .hotkey
                        .as_deref()
                        .map(crate::hotkeys::label)
                        .unwrap_or_default()
                        .into(),
                    mode: to_ui_mode(e.mode),
                    volume: e.volume,
                    playing: playing.contains(&id),
                    progress: 0.0,
                    available: it.available,
                }
            })
            .collect();
        let lists: Vec<SoundList> = s
            .lib
            .lists
            .iter()
            .map(|l| SoundList {
                id: l.id as i32,
                name: l.name.as_str().into(),
                count: l.sounds.len() as i32,
            })
            .collect();
        let folders: Vec<FolderItem> = s
            .lib
            .folders
            .iter()
            .enumerate()
            .map(|(i, f)| FolderItem {
                id: i as i32,
                name: folder_name(&f.path).into(),
                count: s.items.iter().filter(|it| it.folder == Some(i)).count() as i32,
                available: !matches!(s.scan.folders.get(&f.path), Some(None)),
            })
            .collect();
        let title = match kind {
            FOLDER => folder_name(&s.lib.folders[sel as usize].path),
            LIST => s
                .lib
                .lists
                .iter()
                .find(|l| l.id as i32 == sel)
                .map(|l| l.name.clone())
                .unwrap_or_default(),
            _ => tr("All sounds"),
        };
        (rows, lists, folders, title, s.items.len())
    });
    let (kind, sel) = with_state(|s| s.source);
    MODELS.with(|m| {
        if let Some(m) = m.borrow().as_ref() {
            m.sounds.set_vec(rows);
            m.lists.set_vec(lists);
            m.folders.set_vec(folders);
        }
    });
    ui.set_source(match kind {
        FOLDER => Source::Folder,
        LIST => Source::List,
        _ => Source::All,
    });
    ui.set_selected_id(sel);
    ui.set_view_title(title.into());
    ui.set_total_sounds(total as i32);
    if !playing.is_empty() {
        crate::ensure_poll(ui);
    }
}

fn source_pref(s: &State) -> String {
    match s.source {
        (FOLDER, i) => s
            .lib
            .folders
            .get(i as usize)
            .map(|f| format!("folder:{}", f.path))
            .unwrap_or_default(),
        (LIST, id) => format!("list:{id}"),
        _ => String::new(),
    }
}

fn select(ui: &AppWindow, kind: i32, id: i32) {
    with_state(|s| {
        s.source = (kind, id);
        s.lib.prefs.last_list = source_pref(s);
    });
    persist();
    refresh(ui);
}

fn rescan(ui: &AppWindow) {
    let (folders, added): (Vec<(String, bool)>, Vec<String>) = with_state(|s| {
        (
            s.lib
                .folders
                .iter()
                .map(|f| (f.path.clone(), f.recursive))
                .collect(),
            s.lib
                .sounds
                .iter()
                .filter(|e| e.added)
                .map(|e| e.path.clone())
                .collect(),
        )
    });
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let mut scan = Scan::default();
        for (path, recursive) in folders {
            let files = library::scan_folder(Path::new(&path), recursive);
            scan.folders.insert(path, files);
        }
        scan.missing = added
            .into_iter()
            .filter(|k| !Path::new(k).is_file())
            .collect();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            with_state(|s| {
                for (path, files) in scan.folders {
                    if s.lib.folders.iter().any(|f| f.path == path) {
                        s.scan.folders.entry(path).or_insert(files);
                    }
                }
                for k in scan.missing {
                    if s.lib.entry(&k).is_some_and(|e| e.added) && !Path::new(&k).is_file() {
                        s.scan.missing.insert(k);
                    }
                }
            });
            refresh(&ui);
        });
    });
}

fn add_files(ui: &AppWindow) {
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let Some(files) = rfd::FileDialog::new()
            .add_filter(tr("Audio"), mixcue_core::decode::EXTENSIONS)
            .pick_files()
        else {
            return;
        };
        let keys: Vec<String> = files.iter().map(|f| library::key(f)).collect();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            with_state(|s| {
                for k in &keys {
                    s.lib.add_sound(k);
                    s.scan.missing.remove(k);
                }
            });
            persist();
            refresh(&ui);
        });
    });
}

fn add_folder(ui: &AppWindow) {
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let Some(dir) = rfd::FileDialog::new().pick_folder() else {
            return;
        };
        let key = library::key(&dir);
        let files = library::scan_folder(Path::new(&key), true);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let index = with_state(|s| {
                s.lib.add_folder(&key);
                s.scan.folders.insert(key.clone(), files);
                s.lib.folders.iter().position(|f| f.path == key)
            });
            persist();
            match index {
                Some(i) => select(&ui, FOLDER, i as i32),
                None => refresh(&ui),
            }
        });
    });
}

fn ask(ui: &AppWindow, pending: Pending, text: String, action: String) {
    with_state(|s| s.pending = Some(pending));
    ui.set_confirm_text(text.into());
    ui.set_confirm_action(action.into());
    ui.set_confirm_open(true);
}

fn remove_sound(ui: &AppWindow, id: i32) {
    let Some(key) = key_of(id) else { return };
    let (item, kind, sel) = with_state(|s| {
        let item = s
            .items
            .iter()
            .find(|it| it.key == key)
            .cloned()
            .or_else(|| s.view.iter().find(|it| it.key == key).cloned());
        (item, s.source.0, s.source.1)
    });
    if kind == LIST {
        with_state(|s| {
            if let Some(l) = s.lib.list_mut(sel as u32) {
                l.sounds.retain(|k| *k != key);
            }
        });
        persist();
        refresh(ui);
        return;
    }
    let Some(item) = item else { return };
    let folder = with_state(|s| {
        item.folder
            .and_then(|i| s.lib.folders.get(i))
            .map(|f| folder_name(&f.path))
    });
    let (text, action) = match folder {
        Some(f) => (
            trf(
                "Hide \u{201c}{}\u{201d} from the folder {}? The file stays on your computer.",
                &[&item.name, &f],
            ),
            tr("Hide from folder"),
        ),
        None => (
            trf(
                "Remove \u{201c}{}\u{201d} from MixCue? The file stays on your computer.",
                &[&item.name],
            ),
            tr("Remove"),
        ),
    };
    ask(ui, Pending::Sound(item), text, action);
}

fn remove_folder(ui: &AppWindow, index: i32) {
    let Some((path, count)) = with_state(|s| {
        s.lib.folders.get(index as usize).map(|f| {
            (
                f.path.clone(),
                s.items
                    .iter()
                    .filter(|it| it.folder == Some(index as usize))
                    .count(),
            )
        })
    }) else {
        return;
    };
    let text = trf(
        "Remove the folder {} and its {} sounds from MixCue? They also leave your lists. The files stay on your computer.",
        &[&folder_name(&path), &count.to_string()],
    );
    ask(ui, Pending::Folder(path), text, tr("Remove folder"));
}

fn confirmed(ui: &AppWindow) {
    let Some(pending) = with_state(|s| s.pending.take()) else {
        return;
    };
    match pending {
        Pending::Sound(item) => {
            if let Some(id) = with_state(|s| s.ids.get(&item.key).copied()) {
                crate::stop_sound(ui, id);
            }
            with_state(|s| s.lib.remove_sound(&item));
        }
        Pending::Folder(path) => with_state(|s| {
            if let Some(i) = s.lib.folders.iter().position(|f| f.path == path) {
                s.lib.remove_folder(i);
                s.scan.folders.remove(&path);
                if s.source.0 == FOLDER {
                    s.source = (ALL, -1);
                    s.lib.prefs.last_list.clear();
                }
            }
        }),
        Pending::List(id) => {
            with_state(|s| {
                s.lib.lists.retain(|l| l.id != id);
                if s.source == (LIST, id as i32) {
                    s.source = (ALL, -1);
                    s.lib.prefs.last_list.clear();
                }
            });
            ui.set_editor_open(false);
        }
    }
    persist();
    refresh(ui);
}

fn fill_picks(ui: &AppWindow) {
    let (picks, count) = with_state(|s| {
        let Some(ed) = s.editor.as_ref() else {
            return (Vec::new(), 0);
        };
        let picked: HashSet<&String> = ed.picked.iter().collect();
        let count = ed.picked.len();
        let needle = fold(ui.get_editor_search().trim());
        let items: Vec<Item> = s
            .items
            .iter()
            .filter(|it| needle.is_empty() || fold(&it.name).contains(&needle))
            .cloned()
            .collect();
        let checked: Vec<bool> = items.iter().map(|it| picked.contains(&it.key)).collect();
        let picks = items
            .iter()
            .zip(checked)
            .map(|(it, checked)| PickItem {
                id: id_for(s, &it.key),
                name: it.name.as_str().into(),
                checked,
            })
            .collect();
        (picks, count)
    });
    MODELS.with(|m| {
        if let Some(m) = m.borrow().as_ref() {
            m.picks.set_vec(picks);
        }
    });
    ui.set_editor_count(count as i32);
}

fn open_editor(ui: &AppWindow, list: Option<u32>) {
    let name = with_state(|s| {
        let l = list.and_then(|id| s.lib.lists.iter().find(|l| l.id == id).cloned());
        s.editor = Some(Editor {
            list: l.as_ref().map(|l| l.id),
            picked: l.as_ref().map(|l| l.sounds.clone()).unwrap_or_default(),
        });
        l.map(|l| l.name)
    });
    ui.set_editor_editing(name.is_some());
    ui.set_editor_name(name.unwrap_or_else(|| tr("New list")).into());
    ui.set_editor_search(SharedString::new());
    fill_picks(ui);
    ui.set_editor_open(true);
    ui.set_editor_focus(ui.get_editor_focus() + 1);
}

fn editor_toggle(ui: &AppWindow, id: i32) {
    let Some(key) = key_of(id) else { return };
    with_state(|s| {
        if let Some(ed) = s.editor.as_mut() {
            if let Some(i) = ed.picked.iter().position(|k| *k == key) {
                ed.picked.remove(i);
            } else {
                ed.picked.push(key);
            }
        }
    });
    fill_picks(ui);
}

fn editor_set_all(ui: &AppWindow, on: bool) {
    let shown: Vec<i32> = ui.get_editor_items().iter().map(|p| p.id).collect();
    with_state(|s| {
        let keys: Vec<String> = shown
            .iter()
            .filter_map(|id| s.keys.get(id).cloned())
            .collect();
        if let Some(ed) = s.editor.as_mut() {
            for k in keys {
                let has = ed.picked.contains(&k);
                if on && !has {
                    ed.picked.push(k);
                } else if !on && has {
                    ed.picked.retain(|p| *p != k);
                }
            }
        }
    });
    fill_picks(ui);
}

fn editor_save(ui: &AppWindow, name: &str) {
    let name = name.trim();
    if name.is_empty() {
        return;
    }
    let Some(ed) = with_state(|s| s.editor.take()) else {
        return;
    };
    let id = with_state(|s| match ed.list.and_then(|id| s.lib.list_mut(id)) {
        Some(l) => {
            l.name = name.to_string();
            l.sounds = ed.picked;
            l.id
        }
        None => s.lib.new_list(name, ed.picked),
    });
    ui.set_editor_open(false);
    select(ui, LIST, id as i32);
}

fn editor_delete(ui: &AppWindow) {
    let Some((id, name)) = with_state(|s| {
        let id = s.editor.as_ref()?.list?;
        s.lib
            .lists
            .iter()
            .find(|l| l.id == id)
            .map(|l| (id, l.name.clone()))
    }) else {
        return;
    };
    let text = trf("Delete the list {}? Its sounds stay in MixCue.", &[&name]);
    ask(ui, Pending::List(id), text, tr("Delete list"));
}

pub fn setup(ui: &AppWindow) {
    let models = Models {
        sounds: Rc::new(VecModel::default()),
        lists: Rc::new(VecModel::default()),
        folders: Rc::new(VecModel::default()),
        picks: Rc::new(VecModel::default()),
    };
    ui.set_sounds(ModelRc::from(models.sounds.clone()));
    ui.set_lists(ModelRc::from(models.lists.clone()));
    ui.set_folders(ModelRc::from(models.folders.clone()));
    ui.set_editor_items(ModelRc::from(models.picks.clone()));
    MODELS.with(|m| *m.borrow_mut() = Some(models));

    let loaded = library::path().map_or(Some(Library::default()), |p| Library::load_from(&p));
    let read_only = loaded.is_none();
    let lib = loaded.unwrap_or_default();
    ui.set_grid_view(lib.prefs.view == ViewMode::Grid);
    let last = lib.prefs.last_list.clone();
    with_state(|s| {
        s.source = if let Some(id) = last.strip_prefix("list:") {
            (LIST, id.parse().unwrap_or(-1))
        } else if let Some(p) = last.strip_prefix("folder:") {
            lib.folders
                .iter()
                .position(|f| f.path == p)
                .map_or((ALL, -1), |i| (FOLDER, i as i32))
        } else {
            (ALL, -1)
        };
        s.lib = lib;
        s.read_only = read_only;
    });
    refresh(ui);
    rescan(ui);

    let weak = ui.as_weak();
    ui.on_add_files(move || {
        if let Some(ui) = weak.upgrade() {
            add_files(&ui);
        }
    });
    let weak = ui.as_weak();
    ui.on_add_folder(move || {
        if let Some(ui) = weak.upgrade() {
            add_folder(&ui);
        }
    });
    let weak = ui.as_weak();
    ui.on_remove_sound(move |id| {
        if let Some(ui) = weak.upgrade() {
            remove_sound(&ui, id);
        }
    });
    let weak = ui.as_weak();
    ui.on_remove_folder(move |i| {
        if let Some(ui) = weak.upgrade() {
            remove_folder(&ui, i);
        }
    });
    let weak = ui.as_weak();
    ui.on_confirm_accepted(move || {
        if let Some(ui) = weak.upgrade() {
            confirmed(&ui);
        }
    });
    let weak = ui.as_weak();
    ui.on_select_source(move |src, id| {
        if let Some(ui) = weak.upgrade() {
            let kind = match src {
                Source::Folder => FOLDER,
                Source::List => LIST,
                Source::All => ALL,
            };
            select(&ui, kind, id);
        }
    });
    let weak = ui.as_weak();
    ui.on_search_changed(move |text| {
        with_state(|s| s.search = text.to_string());
        if let Some(ui) = weak.upgrade() {
            render(&ui);
        }
    });
    ui.on_view_changed(|grid| {
        with_state(|s| s.lib.prefs.view = if grid { ViewMode::Grid } else { ViewMode::List });
        persist();
    });
    let weak = ui.as_weak();
    ui.on_new_list(move || {
        if let Some(ui) = weak.upgrade() {
            open_editor(&ui, None);
        }
    });
    let weak = ui.as_weak();
    ui.on_edit_list(move |id| {
        if let Some(ui) = weak.upgrade() {
            open_editor(&ui, Some(id as u32));
        }
    });
    let weak = ui.as_weak();
    ui.on_editor_search_changed(move |_| {
        if let Some(ui) = weak.upgrade() {
            fill_picks(&ui);
        }
    });
    let weak = ui.as_weak();
    ui.on_editor_toggle(move |id| {
        if let Some(ui) = weak.upgrade() {
            editor_toggle(&ui, id);
        }
    });
    let weak = ui.as_weak();
    ui.on_editor_set_all(move |on| {
        if let Some(ui) = weak.upgrade() {
            editor_set_all(&ui, on);
        }
    });
    let weak = ui.as_weak();
    ui.on_editor_save(move |name| {
        if let Some(ui) = weak.upgrade() {
            editor_save(&ui, &name);
        }
    });
    let weak = ui.as_weak();
    ui.on_editor_delete(move || {
        if let Some(ui) = weak.upgrade() {
            editor_delete(&ui);
        }
    });
}
