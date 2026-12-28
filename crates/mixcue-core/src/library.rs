use crate::config::TriggerMode;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub const VERSION: u32 = 1;
pub const FILE_NAME: &str = "library.json";
pub const SCAN_EXTENSIONS: &[&str] = &["wav", "mp3", "ogg", "flac", "m4a", "aac", "opus"];
const MAX_DEPTH: usize = 16;

fn default_volume() -> f32 {
    0.8
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub path: String,
    pub name: String,
    pub hotkey: Option<String>,
    pub mode: TriggerMode,
    #[serde(default = "default_volume")]
    pub volume: f32,
    #[serde(default = "yes")]
    pub added: bool,
}

impl Default for Entry {
    fn default() -> Self {
        Self {
            path: String::new(),
            name: String::new(),
            hotkey: None,
            mode: TriggerMode::OneShot,
            volume: default_volume(),
            added: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Folder {
    pub path: String,
    #[serde(default = "yes")]
    pub recursive: bool,
    pub excluded: Vec<String>,
}

impl Default for Folder {
    fn default() -> Self {
        Self {
            path: String::new(),
            recursive: true,
            excluded: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UserList {
    pub id: u32,
    pub name: String,
    pub sounds: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewMode {
    #[default]
    List,
    Grid,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub view: ViewMode,
    pub last_list: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub version: u32,
    pub sounds: Vec<Entry>,
    pub folders: Vec<Folder>,
    pub lists: Vec<UserList>,
    pub prefs: Prefs,
}

impl Default for Library {
    fn default() -> Self {
        Self {
            version: VERSION,
            sounds: Vec::new(),
            folders: Vec::new(),
            lists: Vec::new(),
            prefs: Prefs::default(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Scan {
    pub folders: HashMap<String, Option<Vec<String>>>,
    pub missing: HashSet<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub key: String,
    pub name: String,
    pub folder: Option<usize>,
    pub added: bool,
    pub available: bool,
}

pub fn path() -> Option<PathBuf> {
    crate::settings::dir().map(|d| d.join(FILE_NAME))
}

pub fn key(path: &Path) -> String {
    let p = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = p.to_string_lossy();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
}

pub fn stem(key: &str) -> String {
    Path::new(key)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| key.to_string())
}

pub fn is_scannable(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| SCAN_EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

pub fn scan_folder(root: &Path, recursive: bool) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    let mut first = true;
    while let Some((dir, depth)) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) if first => return None,
            Err(_) => continue,
        };
        first = false;
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let p = entry.path();
            if kind.is_dir() {
                if recursive && depth < MAX_DEPTH {
                    stack.push((p, depth + 1));
                }
            } else if kind.is_file() && is_scannable(&p) {
                out.push(p.to_string_lossy().into_owned());
            }
        }
    }
    out.sort_by_cached_key(|k| fold(&stem(k)));
    Some(out)
}

pub fn fold(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'ç' => 'c',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ñ' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ý' | 'ÿ' => 'y',
            c => c,
        })
        .collect()
}

impl Library {
    pub fn parse(text: &str) -> Result<Library, serde_json::Error> {
        let mut lib: Library = serde_json::from_str(text)?;
        lib.version = VERSION;
        Ok(lib)
    }

    pub fn to_text(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn load_from(path: &Path) -> Option<Library> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(Library::default()),
            Err(_) => return None,
        };
        match Library::parse(&text) {
            Ok(lib) => Some(lib),
            Err(_) => {
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let bak = path.with_extension(format!("json.{stamp}.bak"));
                std::fs::rename(path, bak).ok().map(|_| Library::default())
            }
        }
    }

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        use std::io::Write;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(self.to_text().as_bytes())?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    }

    pub fn entry(&self, key: &str) -> Option<&Entry> {
        self.sounds.iter().find(|e| e.path == key)
    }

    pub fn entry_mut(&mut self, key: &str) -> &mut Entry {
        let i = match self.sounds.iter().position(|e| e.path == key) {
            Some(i) => i,
            None => {
                self.sounds.push(Entry {
                    path: key.to_string(),
                    name: stem(key),
                    added: false,
                    ..Entry::default()
                });
                self.sounds.len() - 1
            }
        };
        &mut self.sounds[i]
    }

    pub fn add_sound(&mut self, key: &str) -> bool {
        for f in &mut self.folders {
            f.excluded.retain(|k| k != key);
        }
        let e = self.entry_mut(key);
        let was = e.added;
        e.added = true;
        !was
    }

    pub fn add_folder(&mut self, key: &str) -> bool {
        if self.folders.iter().any(|f| f.path == key) {
            return false;
        }
        self.folders.push(Folder {
            path: key.to_string(),
            ..Folder::default()
        });
        true
    }

    pub fn resolve(&self, scan: &Scan) -> Vec<Item> {
        let mut seen = HashSet::new();
        let mut items = Vec::new();
        for e in self.sounds.iter().filter(|e| e.added) {
            if seen.insert(e.path.clone()) {
                items.push(Item {
                    key: e.path.clone(),
                    name: e.name.clone(),
                    folder: None,
                    added: true,
                    available: !scan.missing.contains(&e.path),
                });
            }
        }
        for (i, f) in self.folders.iter().enumerate() {
            let Some(Some(files)) = scan.folders.get(&f.path) else {
                continue;
            };
            for k in files {
                if f.excluded.contains(k) {
                    continue;
                }
                if !seen.insert(k.clone()) {
                    if let Some(it) = items.iter_mut().find(|it| it.key == *k) {
                        it.folder.get_or_insert(i);
                    }
                    continue;
                }
                items.push(Item {
                    key: k.clone(),
                    name: self.entry(k).map_or_else(|| stem(k), |e| e.name.clone()),
                    folder: Some(i),
                    added: false,
                    available: true,
                });
            }
        }
        items
    }

    pub fn list_items(&self, list: &UserList, all: &[Item]) -> Vec<Item> {
        let index: HashMap<&str, &Item> = all.iter().map(|it| (it.key.as_str(), it)).collect();
        list.sounds
            .iter()
            .map(|k| {
                index
                    .get(k.as_str())
                    .map(|it| (*it).clone())
                    .unwrap_or(Item {
                        key: k.clone(),
                        name: self.entry(k).map_or_else(|| stem(k), |e| e.name.clone()),
                        folder: None,
                        added: false,
                        available: false,
                    })
            })
            .collect()
    }

    pub fn remove_sound(&mut self, item: &Item) {
        if let Some(f) = item.folder.and_then(|i| self.folders.get_mut(i)) {
            if !f.excluded.contains(&item.key) {
                f.excluded.push(item.key.clone());
            }
            if let Some(e) = self.sounds.iter_mut().find(|e| e.path == item.key) {
                e.added = false;
            }
        } else {
            self.sounds.retain(|e| e.path != item.key);
        }
        for l in &mut self.lists {
            l.sounds.retain(|k| *k != item.key);
        }
    }

    pub fn remove_folder(&mut self, index: usize) {
        if index >= self.folders.len() {
            return;
        }
        let removed = self.folders.remove(index);
        let added: HashSet<&str> = self
            .sounds
            .iter()
            .filter(|e| e.added)
            .map(|e| e.path.as_str())
            .collect();
        let folders = &self.folders;
        let covered = |k: &str| {
            added.contains(k)
                || folders.iter().any(|f| {
                    Path::new(k).starts_with(&f.path) && !f.excluded.iter().any(|x| x == k)
                })
        };
        let drop: HashSet<String> = self
            .lists
            .iter()
            .flat_map(|l| l.sounds.iter())
            .filter(|k| Path::new(k.as_str()).starts_with(&removed.path) && !covered(k))
            .cloned()
            .collect();
        for l in &mut self.lists {
            l.sounds.retain(|k| !drop.contains(k));
        }
    }

    pub fn new_list(&mut self, name: &str, sounds: Vec<String>) -> u32 {
        let id = self.lists.iter().map(|l| l.id + 1).max().unwrap_or(1);
        self.lists.push(UserList {
            id,
            name: name.to_string(),
            sounds,
        });
        id
    }

    pub fn list_mut(&mut self, id: u32) -> Option<&mut UserList> {
        self.lists.iter_mut().find(|l| l.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mixcue-lib-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn sample() -> Library {
        let mut lib = Library::default();
        lib.add_sound("/a/horn.mp3");
        lib.entry_mut("/a/horn.mp3").hotkey = Some("F1".into());
        lib.add_folder("/f");
        lib.folders[0].excluded.push("/f/skip.wav".into());
        lib.new_list("Memes", vec!["/a/horn.mp3".into(), "/f/x.ogg".into()]);
        lib.prefs.view = ViewMode::Grid;
        lib.prefs.last_list = "list:1".into();
        lib
    }

    #[test]
    fn round_trip() {
        let lib = sample();
        assert_eq!(Library::parse(&lib.to_text()).unwrap(), lib);
    }

    #[test]
    fn missing_fields_use_defaults() {
        let lib =
            Library::parse(r#"{"sounds":[{"path":"/a.wav"}],"folders":[{"path":"/f"}]}"#).unwrap();
        assert_eq!(lib.version, VERSION);
        assert!(lib.sounds[0].added);
        assert_eq!(lib.sounds[0].volume, 0.8);
        assert_eq!(lib.sounds[0].mode, TriggerMode::OneShot);
        assert!(lib.folders[0].recursive);
        assert_eq!(lib.prefs.view, ViewMode::List);
        assert!(Library::parse(r#"{"future":1}"#).is_ok());
    }

    #[test]
    fn corrupt_file_falls_back_and_keeps_backup() {
        let d = temp_dir("corrupt");
        let p = d.join(FILE_NAME);
        std::fs::write(&p, "{not json").unwrap();
        assert_eq!(Library::load_from(&p), Some(Library::default()));
        std::fs::write(&p, "{again").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        assert_eq!(Library::load_from(&p), Some(Library::default()));
        let baks = std::fs::read_dir(&d)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".bak"))
            .count();
        assert_eq!(baks, 2);
        assert!(!p.exists());
        assert_eq!(
            Library::load_from(&d.join("none.json")),
            Some(Library::default())
        );
        assert_eq!(Library::load_from(&d), None);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn save_is_atomic_and_loads_back() {
        let d = temp_dir("save");
        let p = d.join("sub").join(FILE_NAME);
        let lib = sample();
        lib.save_to(&p).unwrap();
        lib.save_to(&p).unwrap();
        assert!(!p.with_extension("json.tmp").exists());
        assert_eq!(Library::load_from(&p), Some(lib));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn scans_supported_files_recursively() {
        let d = temp_dir("scan");
        std::fs::create_dir_all(d.join("deep")).unwrap();
        for f in ["b.WAV", "a.mp3", "notes.txt", "deep/c.opus"] {
            std::fs::write(d.join(f), b"").unwrap();
        }
        let flat = scan_folder(&d, false).unwrap();
        assert_eq!(flat.len(), 2);
        assert_eq!(stem(&flat[0]), "a");
        assert_eq!(scan_folder(&d, true).unwrap().len(), 3);
        assert!(scan_folder(&d.join("nope"), true).is_none());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn resolve_merges_added_folders_and_exclusions() {
        let lib = sample();
        let mut scan = Scan::default();
        scan.folders.insert(
            "/f".into(),
            Some(vec!["/f/x.ogg".into(), "/f/skip.wav".into()]),
        );
        scan.missing.insert("/a/horn.mp3".into());
        let items = lib.resolve(&scan);
        assert_eq!(items.len(), 2);
        assert!(!items[0].available && items[0].added);
        assert_eq!(items[1].folder, Some(0));
        let list = lib.list_items(&lib.lists[0], &items);
        assert_eq!(list.len(), 2);
    }

    #[test]
    fn removing_from_folder_excludes_and_keeps_others() {
        let mut lib = sample();
        let mut scan = Scan::default();
        scan.folders
            .insert("/f".into(), Some(vec!["/f/x.ogg".into()]));
        let items = lib.resolve(&scan);
        lib.remove_sound(&items[1]);
        assert!(lib.folders[0].excluded.contains(&"/f/x.ogg".to_string()));
        assert_eq!(lib.resolve(&scan).len(), 1);
        assert_eq!(lib.lists[0].sounds, vec!["/a/horn.mp3".to_string()]);
        lib.remove_sound(&lib.resolve(&scan)[0]);
        assert!(lib.sounds.is_empty());
        assert!(lib.lists[0].sounds.is_empty());
    }

    #[test]
    fn removing_folder_drops_its_sounds_from_lists() {
        let mut lib = sample();
        let mut scan = Scan::default();
        scan.folders
            .insert("/f".into(), Some(vec!["/f/x.ogg".into()]));
        lib.entry_mut("/f/x.ogg").hotkey = Some("F2".into());
        lib.remove_folder(0);
        assert!(lib.folders.is_empty());
        assert_eq!(lib.lists[0].sounds, vec!["/a/horn.mp3".to_string()]);
        assert_eq!(lib.entry("/f/x.ogg").unwrap().hotkey.as_deref(), Some("F2"));
    }

    #[test]
    fn re_adding_hidden_sound_clears_exclusion() {
        let mut lib = sample();
        lib.add_sound("/f/skip.wav");
        assert!(lib.folders[0].excluded.is_empty());
    }

    #[test]
    fn folds_case_and_accents() {
        assert_eq!(fold("Ação ÉPICA"), "acao epica");
    }
}
