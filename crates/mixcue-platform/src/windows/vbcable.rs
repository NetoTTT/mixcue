//! VB-Audio Virtual Cable setup. Today the official package is downloaded from VB-Audio's server
//! (as package managers do) and pinned by hash; `SOURCE` is the single switch to ship it bundled
//! instead if a distribution license is ever granted.

use super::elevate;
use crate::{InstallError, InstallStep};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};

#[allow(dead_code)]
enum Source {
    Download {
        url: &'static str,
        sha256: &'static str,
    },
    Bundled {
        dir: &'static str,
    },
}

const SOURCE: Source = Source::Download {
    url: "https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack46.zip",
    sha256: "bc44e8974191a5a2427d6c979e2dab08dbb09925f3f435dfa2f0ba3e45b6eb90",
};

const SETUP_SHA256: &str = if cfg!(target_arch = "x86") {
    "01ffc86b623ff3c75a883aa900c0215a89482988e1c8e55988fc0a9fb513dbed"
} else {
    "734c35dfa6d98f48782a451633ceb471166ec70d60482fd89a1123d0ee3c4f41"
};

const SETUP_NAME: &str = if cfg!(target_arch = "x86") {
    "VBCABLE_Setup.exe"
} else {
    "VBCABLE_Setup_x64.exe"
};

const SETUP_ARGS: [&str; 2] = ["-i", "-h"];

pub const VENDOR: crate::Vendor = crate::Vendor {
    name: "VB-Audio Virtual Cable",
    url: "https://vb-audio.com/Cable/",
};

pub fn install(progress: &dyn Fn(InstallStep)) -> Result<(), InstallError> {
    let dir = setup_dir();
    if let Source::Download { url, sha256 } = SOURCE {
        fetch(url, sha256, &dir, progress)?;
    }
    progress(InstallStep::WaitingForUser);
    let helper = std::env::current_exe().map_err(|e| InstallError::Setup(e.to_string()))?;
    let result = match elevate::run_and_wait(&helper, super::INSTALL_ARG, &dir) {
        Ok(0) | Ok(1) => Ok(()),
        Ok(3) => Err(InstallError::ChecksumMismatch),
        Ok(code) => Err(InstallError::Setup(format!("setup failed ({code})"))),
        Err(e) => Err(e),
    };
    if matches!(SOURCE, Source::Download { .. }) {
        let _ = std::fs::remove_dir_all(&dir);
    }
    result
}

fn setup_dir() -> PathBuf {
    match SOURCE {
        Source::Download { .. } => std::env::temp_dir().join("mixcue-vbcable"),
        Source::Bundled { dir } => bundled_dir(dir),
    }
}

/// Runs the pinned setup while holding it open without write or delete sharing, so the
/// verified bytes are the ones executed. Returns 3 on hash mismatch, 2 if it fails to run.
pub fn run_verified_setup() -> i32 {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = setup_dir();
    let setup = dir.join(SETUP_NAME);
    let Ok(mut file) = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0x1)
        .open(&setup)
    else {
        return 2;
    };
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return 2;
    }
    let hash: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if hash != SETUP_SHA256 {
        return 3;
    }
    match std::process::Command::new(&setup)
        .args(SETUP_ARGS)
        .current_dir(&dir)
        .status()
    {
        Ok(s) if s.success() => 0,
        _ => 2,
    }
}

fn bundled_dir(dir: &str) -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    exe.parent()
        .map(|p| p.join(dir))
        .unwrap_or_else(|| PathBuf::from(dir))
}

fn fetch(
    url: &str,
    sha256: &str,
    dir: &Path,
    progress: &dyn Fn(InstallStep),
) -> Result<(), InstallError> {
    progress(InstallStep::Downloading);
    let mut bytes = Vec::with_capacity(2 << 20);
    ureq::get(url)
        .call()
        .map_err(|e| InstallError::Download(e.to_string()))?
        .into_body()
        .into_reader()
        .read_to_end(&mut bytes)
        .map_err(|e| InstallError::Download(e.to_string()))?;

    progress(InstallStep::Verifying);
    let hash: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if hash != sha256 {
        return Err(InstallError::ChecksumMismatch);
    }

    progress(InstallStep::Extracting);
    let _ = std::fs::remove_dir_all(dir);
    zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .and_then(|mut z| z.extract(dir))
        .map_err(|e| InstallError::Extract(e.to_string()))
}
