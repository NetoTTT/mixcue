use crate::i18n::{tr, trf};
use crate::{save_settings, AppWindow, SETTINGS};
use mixcue_core::updater::{self, Kind, Update, UpdateError};
use mixcue_platform::update::{self as platform, Applied};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const IDLE: i32 = 0;
const CHECKING: i32 = 1;
const UP_TO_DATE: i32 = 2;
const AVAILABLE: i32 = 3;
const DOWNLOADING: i32 = 4;
const FAILED: i32 = 5;
const READY: i32 = 6;

const FIRST_CHECK: Duration = Duration::from_secs(20);
const RECHECK: Duration = Duration::from_secs(30 * 60);

fn pubkey() -> &'static str {
    option_env!("MIXCUE_UPDATER_PUBKEY").unwrap_or("")
}

thread_local! {
    static PENDING: RefCell<Option<Update>> = const { RefCell::new(None) };
    static STAGED: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    static TIMER: slint::Timer = slint::Timer::default();
    static URL_ARG: RefCell<Option<String>> = const { RefCell::new(None) };
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn feed_url() -> String {
    URL_ARG
        .with(|u| u.borrow().clone())
        .or_else(|| SETTINGS.with(|s| s.borrow().update_url.clone()))
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| updater::DEFAULT_URL.to_string())
}

pub fn log(line: &str) {
    use std::io::Write;
    let Some(dir) = mixcue_core::settings::dir() else {
        return;
    };
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("update.log"))
    {
        let _ = writeln!(f, "{} {line}", now());
    }
}

pub fn error_text(e: &UpdateError) -> String {
    match e {
        UpdateError::Network(d) => trf("Could not reach the update server: {}", &[d]),
        UpdateError::BadManifest(d) => trf("The update information is invalid: {}", &[d]),
        UpdateError::NoAsset => tr("This version has no download for your system yet."),
        UpdateError::InsecureUrl => tr("The update download address is not secure."),
        UpdateError::TooLarge => tr("The update is larger than allowed."),
        UpdateError::SizeMismatch => tr("The download is incomplete or has the wrong size."),
        UpdateError::HashMismatch => tr("The download is corrupted (checksum mismatch)."),
        UpdateError::NoSignature => tr("The update is not signed."),
        UpdateError::BadSignature => {
            tr("The update signature does not match. It was not installed.")
        }
        UpdateError::NoPubkey => {
            tr("This build cannot install updates. Download the new version from the website.")
        }
        UpdateError::DiskFull => tr("Not enough disk space for the update."),
        UpdateError::Permission(d) => trf("No permission to write the update: {}", &[d]),
        UpdateError::Disk(d) => trf("Could not save the update: {}", &[d]),
        UpdateError::Launch(d) => trf("Could not start the new version: {}", &[d]),
        UpdateError::Cancelled => tr("Update cancelled."),
    }
}

fn last_check_text(t: Option<u64>) -> String {
    let Some(t) = t else {
        return tr("Never checked");
    };
    let ago = now().saturating_sub(t);
    if ago < 60 {
        tr("Last checked just now")
    } else if ago < 3600 {
        trf("Last checked {} min ago", &[&(ago / 60).to_string()])
    } else if ago < 86400 {
        trf("Last checked {} h ago", &[&(ago / 3600).to_string()])
    } else {
        trf("Last checked {} days ago", &[&(ago / 86400).to_string()])
    }
}

fn show_last_check(ui: &AppWindow) {
    let t = SETTINGS.with(|s| s.borrow().update_last_check);
    ui.set_upd_last_check(last_check_text(t).into());
}

fn set_state(ui: &AppWindow, state: i32, text: String) {
    ui.set_upd_state(state);
    ui.set_upd_text(text.into());
}

pub fn setup(ui: &AppWindow, args: &[String]) {
    if let Some(u) = args.iter().find_map(|a| a.strip_prefix("--update-url=")) {
        URL_ARG.with(|x| *x.borrow_mut() = Some(u.to_string()));
    }
    std::thread::spawn(platform::cleanup);
    ui.set_app_version(VERSION.into());
    ui.set_upd_auto(SETTINGS.with(|s| s.borrow().update_auto_check));
    show_last_check(ui);

    let weak = ui.as_weak();
    ui.on_upd_check(move || {
        if let Some(ui) = weak.upgrade() {
            check(&ui, false);
        }
    });
    let weak = ui.as_weak();
    ui.on_upd_install(move || {
        if let Some(ui) = weak.upgrade() {
            request_install(&ui);
        }
    });
    let weak = ui.as_weak();
    ui.on_upd_skip(move || {
        let Some(ui) = weak.upgrade() else { return };
        if let Some(v) = PENDING.with(|p| p.borrow().as_ref().map(|u| u.version.clone())) {
            log(&format!("update-skip {v}"));
            save_settings(|s| s.update_skip_version = Some(v));
        }
        ui.set_upd_banner(false);
    });
    let weak = ui.as_weak();
    ui.on_upd_dismiss(move || {
        if let Some(ui) = weak.upgrade() {
            ui.set_upd_banner(false);
        }
    });
    ui.on_upd_notes(|| {
        let page = PENDING
            .with(|p| p.borrow().as_ref().map(|u| u.page.clone()))
            .unwrap_or_else(|| "https://github.com/NetoTTT/mixcue/releases/latest".into());
        platform::open(&page);
    });
    let weak = ui.as_weak();
    ui.on_upd_auto_toggled(move |on| {
        save_settings(|s| s.update_auto_check = on);
        if let Some(ui) = weak.upgrade() {
            ui.set_upd_auto(on);
        }
    });

    let weak = ui.as_weak();
    TIMER.with(|t| {
        t.start(slint::TimerMode::SingleShot, FIRST_CHECK, move || {
            if let Some(ui) = weak.upgrade() {
                auto_tick(&ui);
                let weak = ui.as_weak();
                TIMER.with(|t| {
                    t.start(slint::TimerMode::Repeated, RECHECK, move || {
                        if let Some(ui) = weak.upgrade() {
                            auto_tick(&ui);
                        }
                    })
                });
            }
        })
    });
}

fn auto_tick(ui: &AppWindow) {
    show_last_check(ui);
    let (on, last) = SETTINGS.with(|s| {
        let s = s.borrow();
        (s.update_auto_check, s.update_last_check)
    });
    if !on
        || matches!(
            ui.get_upd_state(),
            CHECKING | AVAILABLE | DOWNLOADING | READY
        )
    {
        return;
    }
    if !updater::due(last, now()) && URL_ARG.with(|u| u.borrow().is_none()) {
        return;
    }
    check(ui, true);
}

fn check(ui: &AppWindow, quiet: bool) {
    if matches!(ui.get_upd_state(), CHECKING | DOWNLOADING) {
        return;
    }
    let url = feed_url();
    let kind = platform::install_kind();
    log(&format!(
        "update-check url={url} kind={kind:?} quiet={quiet}"
    ));
    if !quiet {
        set_state(ui, CHECKING, tr("Checking for updates…"));
    }
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let result = platform::check(&url, VERSION, kind);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else { return };
            save_settings(|s| s.update_last_check = Some(now()));
            show_last_check(&ui);
            match result {
                Ok(Some(up)) => {
                    log(&format!("update-found {}", up.version));
                    let skipped = SETTINGS
                        .with(|s| s.borrow().update_skip_version.as_deref() == Some(&up.version));
                    found(&ui, up, !(quiet && skipped));
                }
                Ok(None) => {
                    log("update-none");
                    if quiet {
                        if ui.get_upd_state() == CHECKING {
                            set_state(&ui, IDLE, String::new());
                        }
                    } else {
                        set_state(&ui, UP_TO_DATE, tr("MixCue is up to date."));
                    }
                }
                Err(e) => {
                    log(&format!("update-error stage=check {e}"));
                    if quiet {
                        if ui.get_upd_state() == CHECKING {
                            set_state(&ui, IDLE, String::new());
                        }
                    } else {
                        set_state(&ui, FAILED, error_text(&e));
                    }
                }
            }
        });
    });
}

fn found(ui: &AppWindow, up: Update, banner: bool) {
    let summary = up.summary();
    let text = if summary.is_empty() {
        trf("Version {} is available.", &[&up.version])
    } else {
        trf("Version {} is available: {}", &[&up.version, &summary])
    };
    ui.set_upd_version(up.version.clone().into());
    ui.set_upd_in_place(up.kind.installs_in_place() && !pubkey().trim().is_empty());
    set_state(ui, AVAILABLE, text);
    PENDING.with(|p| *p.borrow_mut() = Some(up));
    if banner {
        ui.set_upd_banner(true);
    }
}

fn request_install(ui: &AppWindow) {
    if ui.get_upd_state() == READY {
        return restart(ui);
    }
    if ui.get_upd_state() != AVAILABLE {
        return;
    }
    let Some(up) = PENDING.with(|p| p.borrow().clone()) else {
        return;
    };
    if up.kind == Kind::Unknown || (up.kind.installs_in_place() && pubkey().trim().is_empty()) {
        log("update-open-page");
        platform::open(&up.page);
        return;
    }
    download(ui, up);
}

fn download(ui: &AppWindow, up: Update) {
    log(&format!("update-install {} kind={:?}", up.version, up.kind));
    ui.set_upd_progress(0.0);
    set_state(
        ui,
        DOWNLOADING,
        trf("Downloading MixCue {}…", &[&up.version]),
    );
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let w = weak.clone();
        let progress = move |done: u64, total: u64| {
            let f = if total == 0 {
                0.0
            } else {
                done as f32 / total as f32
            };
            let w = w.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = w.upgrade() {
                    ui.set_upd_progress(f);
                }
            });
        };
        let result = platform::download(&up, pubkey(), &progress);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else { return };
            match result {
                Ok(path) => {
                    log(&format!("update-verified {}", path.display()));
                    STAGED.with(|s| *s.borrow_mut() = Some(path));
                    ui.set_upd_progress(1.0);
                    let text = if up.kind.installs_in_place() {
                        trf("MixCue {} is ready. Restart to apply it.", &[&up.version])
                    } else {
                        trf("MixCue {} is downloaded and verified.", &[&up.version])
                    };
                    set_state(&ui, READY, text);
                    ui.set_upd_banner(true);
                }
                Err(e) => {
                    log(&format!("update-error stage=download {e}"));
                    set_state(&ui, FAILED, trf("Update refused: {}", &[&error_text(&e)]));
                    ui.set_upd_banner(true);
                }
            }
        });
    });
}

fn restart(ui: &AppWindow) {
    if crate::any_playing() {
        crate::library::ask_action(
            ui,
            tr("Sounds are playing. Stop them and restart MixCue to update now?"),
            tr("Update now"),
            |ui| {
                crate::stop_all(ui);
                apply(ui);
            },
        );
        return;
    }
    apply(ui);
}

fn apply(ui: &AppWindow) {
    let (Some(up), Some(path)) = (
        PENDING.with(|p| p.borrow().clone()),
        STAGED.with(|s| s.borrow().clone()),
    ) else {
        return;
    };
    log(&format!("update-launch {} {}", up.version, path.display()));
    set_state(ui, DOWNLOADING, tr("Starting the update…"));
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let result = platform::apply(&up, &path);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else { return };
            match result {
                Ok(Applied::Restarting) => {
                    log("update-restarting");
                    let _ = slint::quit_event_loop();
                }
                Ok(Applied::Opened) => {
                    log("update-handed-over");
                    set_state(
                        &ui,
                        READY,
                        tr("The new version was saved to your Downloads folder. Install it from there."),
                    );
                }
                Err(e) => {
                    log(&format!("update-error stage=launch {e}"));
                    set_state(&ui, FAILED, trf("Update refused: {}", &[&error_text(&e)]));
                    ui.set_upd_banner(true);
                }
            }
        });
    });
}
