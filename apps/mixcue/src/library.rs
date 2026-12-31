use crate::i18n::{tr, trf};
use crate::{AppWindow, FolderItem, PickItem, SoundItem, SoundList, Source, TriggerMode};
use mixcue_core::library::{self, fold, Item, Library, Scan, Trim, ViewMode, DEFAULT_FADE_MS};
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
    Action(Box<dyn FnOnce(&AppWindow)>),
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
    trim: Option<TrimTarget>,
}

struct TrimTarget {
    key: String,
    file: String,
    duration: u32,
    wave: Option<mixcue_core::wave::Wave>,
    samples: Option<std::sync::Arc<[f32]>>,
    window: Option<Window>,
    window_busy: bool,
    gain: f32,
}

struct Window {
    from_ms: f64,
    to_ms: f64,
    rate: u32,
    samples: Vec<f32>,
}

const DETAIL_MS: f64 = 60_000.0;
static TRIM_VIEW: std::sync::Mutex<(f64, f64)> = std::sync::Mutex::new((0.0, 0.0));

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
    let file = s.lib.source_of(key);
    crate::PATHS.with(|p| p.borrow_mut().insert(id, PathBuf::from(file)));
    id
}

pub fn key_of(id: i32) -> Option<String> {
    with_state(|s| s.keys.get(&id).cloned())
}

pub fn trim_of(id: i32) -> Trim {
    with_state(|s| {
        s.keys
            .get(&id)
            .and_then(|k| s.lib.entry(k))
            .map(|e| e.trim())
            .unwrap_or_default()
    })
}

fn trim_values(start: i32, end: i32, fade_in: i32, fade_out: i32) -> Trim {
    let ms = |v: i32| v.max(0) as u32;
    Trim {
        start_ms: ms(start),
        end_ms: Some(ms(end)),
        fade_in_ms: ms(fade_in),
        fade_out_ms: ms(fade_out),
    }
}

fn open_trim(ui: &AppWindow, id: i32) {
    let Some((key, file, entry, n)) = with_state(|s| {
        let key = s.keys.get(&id)?.clone();
        let file = s.lib.source_of(&key);
        let entry = s
            .lib
            .entry(&key)
            .cloned()
            .unwrap_or_else(|| library::Entry {
                name: library::stem(&key),
                ..Default::default()
            });
        let n = s.lib.next_clip(&file);
        s.trim = Some(TrimTarget {
            key: key.clone(),
            file: file.clone(),
            duration: 0,
            wave: None,
            samples: None,
            window: None,
            window_busy: false,
            gain: 1.0,
        });
        Some((key, file, entry, n))
    }) else {
        return;
    };
    let name = ui
        .get_sounds()
        .iter()
        .find(|r| r.id == id)
        .map_or(entry.name.clone(), |r| r.name.to_string());
    let t = entry.trim();
    let fades = if t.is_full() {
        (DEFAULT_FADE_MS, DEFAULT_FADE_MS)
    } else {
        (t.fade_in_ms, t.fade_out_ms)
    };
    ui.set_trim_name(name.as_str().into());
    ui.set_trim_clip_name(trf("{} (clip {})", &[&name, &n.to_string()]).into());
    ui.set_trim_duration(0);
    ui.set_trim_wave(slint::Image::default());
    ui.set_trim_playhead(-1);
    ui.set_trim_cursor(-1);
    ui.set_trim_error(SharedString::new());
    ui.set_trim_progress(-1);
    ui.set_trim_start(t.start_ms as i32);
    ui.set_trim_end(t.end_ms.map_or(0, |e| e as i32));
    ui.set_trim_fade_in(fades.0 as i32);
    ui.set_trim_fade_out(fades.1 as i32);
    ui.set_trim_open(true);
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        use mixcue_core::wave;
        let path = Path::new(&file);
        let progress_ui = weak.clone();
        let progress_key = key.clone();
        let result = wave::load(path, wave::cache_dir().as_deref(), |p| {
            let k = progress_key.clone();
            let _ = progress_ui.upgrade_in_event_loop(move |ui| {
                if trim_is(&ui, &k) {
                    ui.set_trim_progress((p * 100.0).round() as i32);
                }
            });
        });
        let short = result
            .as_ref()
            .is_ok_and(|w| !mixcue_core::decode::streams(Some(w.duration_ms as u64)));
        let k = key.clone();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if !trim_is(&ui, &k) {
                return;
            }
            ui.set_trim_progress(-1);
            match result {
                Ok(w) => {
                    let t = t.clamp(w.duration_ms);
                    with_state(|s| {
                        if let Some(tt) = s.trim.as_mut() {
                            tt.duration = w.duration_ms;
                            tt.gain = wave::display_gain(w.peak());
                            tt.wave = Some(w.clone());
                        }
                    });
                    ui.set_trim_start(t.start_ms as i32);
                    ui.set_trim_end(t.end_ms.unwrap_or(w.duration_ms) as i32);
                    ui.set_trim_duration(w.duration_ms as i32);
                    ui.set_trim_data_rev(ui.get_trim_data_rev() + 1);
                }
                Err(e) => ui.set_trim_error(crate::decode_error_text(&e).into()),
            }
        });
        if !short {
            return;
        }
        let Ok(samples) = mixcue_core::decode::load(path, wave::RATE) else {
            return;
        };
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if !trim_is(&ui, &key) {
                return;
            }
            let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            with_state(|s| {
                if let Some(tt) = s.trim.as_mut() {
                    tt.gain = wave::display_gain(peak);
                    tt.samples = Some(samples);
                }
            });
            ui.set_trim_data_rev(ui.get_trim_data_rev() + 1);
        });
    });
}

fn trim_is(ui: &AppWindow, key: &str) -> bool {
    ui.get_trim_open() && with_state(|s| s.trim.as_ref().is_some_and(|t| t.key == key))
}

fn trim_render(ui: &AppWindow, from_ms: f32, to_ms: f32, width: i32, height: i32) {
    use mixcue_core::wave;
    let (w, h) = (width.clamp(1, 8192) as u32, height.clamp(1, 2048) as u32);
    let (a, b) = (from_ms as f64, to_ms.max(from_ms + 1.0) as f64);
    let mut fetch = None;
    *TRIM_VIEW.lock().unwrap_or_else(|e| e.into_inner()) = (a, b);
    let Some((cols, gain)) = with_state(|s| {
        let t = s.trim.as_mut()?;
        let cached = t
            .window
            .as_ref()
            .filter(|x| x.from_ms <= a && x.to_ms >= b.min(t.duration as f64));
        let cols = match (&t.samples, cached, &t.wave) {
            (Some(x), _, _) => wave::columns(x, wave::RATE, a, b, w as usize),
            (None, Some(x), _) => {
                wave::columns(&x.samples, x.rate, a - x.from_ms, b - x.from_ms, w as usize)
            }
            (None, None, Some(v)) => {
                let coarse =
                    v.duration_ms as f64 / v.peaks.len().max(1) as f64 > (b - a) / w as f64;
                if coarse && b - a <= DETAIL_MS && !t.window_busy {
                    t.window_busy = true;
                    fetch = Some((t.key.clone(), t.file.clone(), t.duration as f64));
                }
                v.columns(a, b, w as usize)
            }
            _ => return None,
        };
        Some((cols, t.gain))
    }) else {
        return;
    };
    ui.set_trim_wave(draw_wave(&cols, gain, w, h));
    if let Some((key, file, duration)) = fetch {
        let weak = ui.as_weak();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            let (a, b) = *TRIM_VIEW.lock().unwrap_or_else(|e| e.into_inner());
            let span = (b - a).min(DETAIL_MS);
            let from = (a - span / 2.0).max(0.0);
            let to = (a + span * 1.5).min(duration).max(from + 1.0);
            let result = wave::window(Path::new(&file), from as u32, to.ceil() as u32);
            let _ = weak.upgrade_in_event_loop(move |ui| {
                if !trim_is(&ui, &key) {
                    return;
                }
                let Ok((rate, samples)) = result else {
                    with_state(|s| {
                        if let Some(t) = s.trim.as_mut() {
                            t.window_busy = false;
                        }
                    });
                    return;
                };
                with_state(|s| {
                    if let Some(t) = s.trim.as_mut() {
                        t.window_busy = false;
                        t.window = Some(Window {
                            from_ms: from,
                            to_ms: to,
                            rate,
                            samples,
                        });
                    }
                });
                ui.set_trim_data_rev(ui.get_trim_data_rev() + 1);
            });
        });
    }
}

fn draw_wave(cols: &[(f32, f32)], gain: f32, w: u32, h: u32) -> slint::Image {
    let mut buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(w, h);
    let mid = h as f32 / 2.0;
    let half = mid - 1.0;
    let pixels = buf.make_mut_slice();
    for (x, (lo, hi)) in cols.iter().enumerate().take(w as usize) {
        let top = mid - (hi * gain).clamp(-1.0, 1.0) * half;
        let bottom = mid - (lo * gain).clamp(-1.0, 1.0) * half;
        let (top, bottom) = (top.min(mid - 0.5), bottom.max(mid + 0.5));
        for y in (top.floor() as u32)..(bottom.ceil() as u32).min(h) {
            let (y0, y1) = (y as f32, y as f32 + 1.0);
            let cover = (y1.min(bottom) - y0.max(top)).clamp(0.0, 1.0);
            pixels[(y * w) as usize + x] = slint::Rgba8Pixel {
                r: 0x20,
                g: 0x23,
                b: 0x1f,
                a: (cover * 255.0).round() as u8,
            };
        }
    }
    slint::Image::from_rgba8(buf)
}

fn close_trim(ui: &AppWindow) {
    with_state(|s| s.trim = None);
    ui.set_trim_open(false);
    crate::stop_preview();
    crate::forget_preview_audio();
    crate::preview_ended(ui);
}

fn trim_target() -> Option<(String, u32)> {
    with_state(|s| {
        s.trim
            .as_ref()
            .filter(|t| t.duration > 0)
            .map(|t| (t.key.clone(), t.duration))
    })
}

pub fn trim_source() -> Option<String> {
    with_state(|s| s.trim.as_ref().map(|t| s.lib.source_of(&t.key)))
}

fn trim_save(ui: &AppWindow, trim: Trim) {
    let Some((key, duration)) = trim_target() else {
        return;
    };
    with_state(|s| s.lib.entry_mut(&key).set_trim(trim.clamp(duration)));
    persist();
    close_trim(ui);
    refresh(ui);
}

fn trim_save_clip(ui: &AppWindow, name: &str, trim: Trim) {
    let name = name.trim();
    let Some((key, duration)) = trim_target() else {
        return;
    };
    if name.is_empty() {
        return;
    }
    with_state(|s| {
        let clip = s.lib.new_clip(&key, name, trim.clamp(duration));
        if let (LIST, id) = s.source {
            if let Some(l) = s.lib.list_mut(id as u32) {
                let at = l
                    .sounds
                    .iter()
                    .position(|k| *k == key)
                    .map_or(l.sounds.len(), |i| i + 1);
                l.sounds.insert(at, clip);
            }
        }
    });
    persist();
    close_trim(ui);
    refresh(ui);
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
    type Files = Vec<(String, String)>;
    let (folders, added): (Vec<(String, bool)>, Files) = with_state(|s| {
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
                .map(|e| (e.path.clone(), e.source().to_string()))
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
            .filter(|(_, f)| !Path::new(f).is_file())
            .map(|(k, _)| k)
            .collect();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            with_state(|s| {
                for (path, files) in scan.folders {
                    if s.lib.folders.iter().any(|f| f.path == path) {
                        s.scan.folders.entry(path).or_insert(files);
                    }
                }
                for k in scan.missing {
                    if s.lib
                        .entry(&k)
                        .is_some_and(|e| e.added && !Path::new(e.source()).is_file())
                    {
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

pub fn ask_action(
    ui: &AppWindow,
    text: String,
    action: String,
    f: impl FnOnce(&AppWindow) + 'static,
) {
    ask(ui, Pending::Action(Box::new(f)), text, action);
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
            .filter(|_| !s.lib.entry(&item.key).is_some_and(|e| e.is_clip()))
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
        Pending::Action(f) => return f(ui),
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
    let weak = ui.as_weak();
    ui.on_trim_sound(move |id| {
        if let Some(ui) = weak.upgrade() {
            open_trim(&ui, id);
        }
    });
    let weak = ui.as_weak();
    ui.on_trim_closed(move || {
        if let Some(ui) = weak.upgrade() {
            close_trim(&ui);
        }
    });
    let weak = ui.as_weak();
    ui.on_trim_save(move |a, b, c, d| {
        if let Some(ui) = weak.upgrade() {
            trim_save(&ui, trim_values(a, b, c, d));
        }
    });
    let weak = ui.as_weak();
    ui.on_trim_save_clip(move |name, a, b, c, d| {
        if let Some(ui) = weak.upgrade() {
            trim_save_clip(&ui, &name, trim_values(a, b, c, d));
        }
    });
    let weak = ui.as_weak();
    ui.on_trim_preview(move |a, b, c, d, from| {
        if let Some(ui) = weak.upgrade() {
            crate::preview(&ui, trim_values(a, b, c, d), from);
        }
    });
    let weak = ui.as_weak();
    ui.on_trim_stop_preview(move || {
        if let Some(ui) = weak.upgrade() {
            crate::stop_preview();
            crate::preview_ended(&ui);
        }
    });
    let weak = ui.as_weak();
    ui.on_trim_render(move |a, b, w, h| {
        if let Some(ui) = weak.upgrade() {
            trim_render(&ui, a, b, w, h);
        }
    });
}
