use mixcue_core::updater::{self, Checker, Kind, Update, UpdateError};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const MANIFEST_LIMIT: u64 = 1 << 20;
const STAGING_PREFIX: &str = "mixcue-update-";

pub enum Applied {
    Restarting,
    Opened,
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_recv_body(Some(Duration::from_secs(20 * 60)))
        .build()
        .into()
}

fn net(e: impl std::fmt::Display) -> UpdateError {
    UpdateError::Network(e.to_string())
}

pub fn install_kind() -> Kind {
    let Ok(exe) = std::env::current_exe() else {
        return Kind::Unknown;
    };
    detect_kind(&exe)
}

#[cfg(windows)]
fn detect_kind(exe: &Path) -> Kind {
    let dir = exe.parent().unwrap_or(Path::new(""));
    if dir.join("uninstall.exe").is_file() || dir.join("Uninstall.exe").is_file() {
        Kind::WindowsInstaller
    } else {
        Kind::WindowsPortable
    }
}

#[cfg(target_os = "linux")]
fn detect_kind(exe: &Path) -> Kind {
    if std::env::var_os("APPIMAGE").is_some_and(|p| Path::new(&p).is_file()) {
        return Kind::LinuxAppImage;
    }
    let owned = exe.starts_with("/usr")
        && Command::new("dpkg")
            .arg("-S")
            .arg(exe)
            .output()
            .is_ok_and(|o| o.status.success());
    if owned {
        Kind::LinuxDeb
    } else {
        Kind::Unknown
    }
}

pub fn check(url: &str, local: &str, kind: Kind) -> Result<Option<Update>, UpdateError> {
    if !updater::secure_url(url) {
        return Err(UpdateError::InsecureUrl);
    }
    let mut resp = agent().get(url).call().map_err(net)?;
    let text = resp
        .body_mut()
        .with_config()
        .limit(MANIFEST_LIMIT)
        .read_to_string()
        .map_err(net)?;
    updater::parse_manifest(&text, local, kind)
}

fn staging_root() -> PathBuf {
    #[cfg(unix)]
    {
        let cache = std::env::var_os("XDG_CACHE_HOME")
            .filter(|p| Path::new(p).is_absolute())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")));
        if let Some(c) = cache {
            return c.join("mixcue");
        }
    }
    std::env::temp_dir()
}

pub fn cleanup() {
    if let Ok(rd) = std::fs::read_dir(staging_root()) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().starts_with(STAGING_PREFIX) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
    if let Some(target) = self_target() {
        let _ = std::fs::remove_file(with_suffix(&target, ".old"));
        let _ = std::fs::remove_file(with_suffix(&target, ".new"));
    }
}

fn with_suffix(p: &Path, suffix: &str) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

fn self_target() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    if let Some(p) = std::env::var_os("APPIMAGE").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    std::env::current_exe().ok()
}

pub fn download(
    up: &Update,
    pubkey: &str,
    progress: &dyn Fn(u64, u64),
) -> Result<PathBuf, UpdateError> {
    if pubkey.trim().is_empty() {
        return Err(UpdateError::NoPubkey);
    }
    let asset = up.asset.as_ref().ok_or(UpdateError::NoAsset)?;
    if !updater::secure_url(&asset.url) {
        return Err(UpdateError::InsecureUrl);
    }
    let name = up.file_name().ok_or(UpdateError::NoAsset)?;
    let dir = staging_root().join(format!("{STAGING_PREFIX}{}", up.version));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(staging_root())?;
    std::fs::create_dir(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    }
    let part = dir.join(format!("{name}.part"));
    let result = fetch(&asset.url, asset, &part, pubkey, progress);
    if let Err(e) = result {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }
    let path = dir.join(&name);
    std::fs::rename(&part, &path)?;
    Ok(path)
}

fn fetch(
    url: &str,
    asset: &updater::Asset,
    part: &Path,
    pubkey: &str,
    progress: &dyn Fn(u64, u64),
) -> Result<(), UpdateError> {
    let resp = agent().get(url).call().map_err(net)?;
    let mut reader = resp
        .into_body()
        .into_with_config()
        .limit(asset.size + 1)
        .reader();
    let mut file = std::fs::File::create(part)?;
    let mut check = Checker::new(asset.size);
    let mut buf = vec![0u8; 64 << 10];
    let mut last = 0u64;
    progress(0, asset.size);
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(net(e)),
        };
        check.update(&buf[..n])?;
        file.write_all(&buf[..n])?;
        if check.received() - last >= 256 << 10 {
            last = check.received();
            progress(last, asset.size);
        }
    }
    file.sync_all()?;
    drop(file);
    progress(check.received(), asset.size);
    check.finish(&asset.sha256)?;
    let data = std::fs::read(part)?;
    updater::verify(&data, &asset.signature, pubkey)
}

fn reverify(path: &Path, up: &Update) -> Result<(), UpdateError> {
    let asset = up.asset.as_ref().ok_or(UpdateError::NoAsset)?;
    let mut check = Checker::new(asset.size);
    let mut f = std::fs::File::open(path)?;
    let mut buf = vec![0u8; 64 << 10];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        check.update(&buf[..n])?;
    }
    check.finish(&asset.sha256)
}

pub fn apply(up: &Update, staged: &Path) -> Result<Applied, UpdateError> {
    match up.kind {
        Kind::WindowsInstaller => {
            reverify(staged, up)?;
            run_installer(staged).map(|_| Applied::Restarting)
        }
        Kind::WindowsPortable | Kind::LinuxAppImage => match self_target() {
            Some(target) => swap(up, staged, &target),
            None => hand_over(up, staged),
        },
        Kind::LinuxDeb => hand_over(up, staged),
        Kind::Unknown => {
            open(&up.page);
            Ok(Applied::Opened)
        }
    }
}

fn run_installer(setup: &Path) -> Result<(), UpdateError> {
    Command::new(setup)
        .arg("/P")
        .spawn()
        .map(|_| ())
        .map_err(|e| match e.raw_os_error() {
            Some(740) => UpdateError::Permission(e.to_string()),
            _ => UpdateError::Launch(e.to_string()),
        })
}

fn swap(up: &Update, staged: &Path, target: &Path) -> Result<Applied, UpdateError> {
    let new = with_suffix(target, ".new");
    let old = with_suffix(target, ".old");
    let copied = std::fs::copy(staged, &new).map_err(UpdateError::from);
    if let Err(e) = copied {
        let _ = std::fs::remove_file(&new);
        return match e {
            UpdateError::Permission(_) => hand_over(up, staged),
            e => Err(e),
        };
    }
    if let Err(e) = reverify(&new, up) {
        let _ = std::fs::remove_file(&new);
        return Err(e);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755))?;
    }
    let _ = std::fs::remove_file(&old);
    if let Err(e) = std::fs::rename(target, &old) {
        let _ = std::fs::remove_file(&new);
        return Err(e.into());
    }
    if let Err(e) = std::fs::rename(&new, target) {
        let _ = std::fs::rename(&old, target);
        let _ = std::fs::remove_file(&new);
        return Err(e.into());
    }
    let spawned = Command::new(target)
        .arg(format!("{WAIT_ARG}{}", std::process::id()))
        .spawn();
    if let Err(e) = spawned {
        let _ = std::fs::remove_file(target);
        let _ = std::fs::rename(&old, target);
        return Err(UpdateError::Launch(e.to_string()));
    }
    Ok(Applied::Restarting)
}

fn downloads_dir() -> Option<PathBuf> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
    let d = PathBuf::from(home).join("Downloads");
    d.is_dir().then_some(d)
}

fn hand_over(up: &Update, staged: &Path) -> Result<Applied, UpdateError> {
    let Some(dir) = downloads_dir() else {
        open(&up.page);
        return Ok(Applied::Opened);
    };
    let name = staged.file_name().ok_or(UpdateError::NoAsset)?;
    let dest = dir.join(name);
    std::fs::copy(staged, &dest)?;
    reverify(&dest, up)?;
    #[cfg(unix)]
    if up.kind != Kind::LinuxDeb {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755));
    }
    if up.kind == Kind::LinuxDeb {
        open(&dest.to_string_lossy());
    } else {
        open(&dir.to_string_lossy());
    }
    Ok(Applied::Opened)
}

pub fn open(target: &str) {
    #[cfg(windows)]
    let _ = Command::new("explorer").arg(target).spawn();
    #[cfg(target_os = "linux")]
    let _ = Command::new("xdg-open").arg(target).spawn();
}

pub const WAIT_ARG: &str = "--updated-wait-pid=";

pub fn wait_for_previous(args: &[String]) {
    let Some(pid) = args
        .iter()
        .find_map(|a| a.strip_prefix(WAIT_ARG))
        .and_then(|p| p.parse::<u32>().ok())
    else {
        return;
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while alive(pid) && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(windows)]
fn alive(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else {
            return false;
        };
        let r = WaitForSingleObject(h, 0);
        let _ = CloseHandle(h);
        r == WAIT_TIMEOUT
    }
}

#[cfg(target_os = "linux")]
fn alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffix_keeps_extension() {
        assert_eq!(
            with_suffix(Path::new("dir/mixcue.exe"), ".old"),
            PathBuf::from("dir/mixcue.exe.old")
        );
    }

    #[cfg(windows)]
    #[test]
    fn installer_is_detected_by_uninstaller() {
        let dir = std::env::temp_dir().join("mixcue-kind-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("mixcue.exe");
        assert_eq!(detect_kind(&exe), Kind::WindowsPortable);
        std::fs::write(dir.join("uninstall.exe"), b"").unwrap();
        assert_eq!(detect_kind(&exe), Kind::WindowsInstaller);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wait_ignores_other_args() {
        wait_for_previous(&["--foo".into(), format!("{WAIT_ARG}notanumber")]);
    }
}
