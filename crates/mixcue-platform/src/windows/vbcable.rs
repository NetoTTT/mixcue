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

pub const SETUP_ARGS: [&str; 2] = ["-i", "-h"];

pub const VENDOR: crate::Vendor = crate::Vendor {
    name: "VB-Audio Virtual Cable",
    url: "https://vb-audio.com/Cable/",
};

pub fn install(progress: &dyn Fn(InstallStep)) -> Result<(), InstallError> {
    let dir = match SOURCE {
        Source::Download { url, sha256 } => {
            let dir = std::env::temp_dir().join("mixcue-vbcable");
            fetch(url, sha256, &dir, progress)?;
            dir
        }
        Source::Bundled { dir } => bundled_dir(dir),
    };
    let setup = dir.join(if cfg!(target_arch = "x86") {
        "VBCABLE_Setup.exe"
    } else {
        "VBCABLE_Setup_x64.exe"
    });
    progress(InstallStep::WaitingForUser);
    let helper = std::env::current_exe().map_err(|e| InstallError::Setup(e.to_string()))?;
    let args = format!("{} \"{}\"", super::INSTALL_ARG, setup.display());
    let result = elevate::run_and_wait(&helper, &args, &dir).map(|_| ());
    if matches!(SOURCE, Source::Download { .. }) {
        let _ = std::fs::remove_dir_all(&dir);
    }
    result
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
