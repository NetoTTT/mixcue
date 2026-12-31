use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fmt;

pub const DEFAULT_URL: &str = "https://netottt.github.io/mixcue/version.json";
pub const MAX_SIZE: u64 = 200 << 20;
pub const CHECK_INTERVAL_SECS: u64 = 6 * 60 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    WindowsInstaller,
    WindowsPortable,
    LinuxAppImage,
    LinuxDeb,
    Unknown,
}

impl Kind {
    pub fn key(self) -> Option<&'static str> {
        match self {
            Kind::WindowsInstaller => Some("windows_installer"),
            Kind::WindowsPortable => Some("windows_portable"),
            Kind::LinuxAppImage => Some("linux_appimage"),
            Kind::LinuxDeb => Some("linux_deb"),
            Kind::Unknown => None,
        }
    }

    pub fn installs_in_place(self) -> bool {
        matches!(
            self,
            Kind::WindowsInstaller | Kind::WindowsPortable | Kind::LinuxAppImage
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub url: String,
    pub sha256: String,
    pub size: u64,
    pub signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub version: String,
    pub notes: String,
    pub page: String,
    pub kind: Kind,
    pub asset: Option<Asset>,
}

impl Update {
    pub fn summary(&self) -> String {
        self.notes
            .lines()
            .map(|l| l.trim().trim_start_matches(['-', '*', '#']).trim())
            .find(|l| !l.is_empty())
            .unwrap_or("")
            .to_string()
    }

    pub fn file_name(&self) -> Option<String> {
        let url = &self.asset.as_ref()?.url;
        let name = url.rsplit('/').next()?.split(['?', '#']).next()?;
        let ok = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
            && [".exe", ".AppImage", ".deb"]
                .iter()
                .any(|e| name.ends_with(e));
        ok.then(|| name.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    Network(String),
    BadManifest(String),
    NoAsset,
    InsecureUrl,
    TooLarge,
    SizeMismatch,
    HashMismatch,
    NoSignature,
    BadSignature,
    NoPubkey,
    DiskFull,
    Permission(String),
    Disk(String),
    Launch(String),
    Cancelled,
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UpdateError::Network(e) => write!(f, "network: {e}"),
            UpdateError::BadManifest(e) => write!(f, "bad manifest: {e}"),
            UpdateError::NoAsset => f.write_str("no build for this system"),
            UpdateError::InsecureUrl => f.write_str("insecure download url"),
            UpdateError::TooLarge => f.write_str("download too large"),
            UpdateError::SizeMismatch => f.write_str("size mismatch"),
            UpdateError::HashMismatch => f.write_str("sha256 mismatch"),
            UpdateError::NoSignature => f.write_str("unsigned update"),
            UpdateError::BadSignature => f.write_str("bad signature"),
            UpdateError::NoPubkey => f.write_str("no updater public key in this build"),
            UpdateError::DiskFull => f.write_str("disk full"),
            UpdateError::Permission(e) => write!(f, "permission denied: {e}"),
            UpdateError::Disk(e) => write!(f, "disk: {e}"),
            UpdateError::Launch(e) => write!(f, "launch: {e}"),
            UpdateError::Cancelled => f.write_str("cancelled"),
        }
    }
}

impl std::error::Error for UpdateError {}

impl From<std::io::Error> for UpdateError {
    fn from(e: std::io::Error) -> Self {
        use std::io::ErrorKind as K;
        match e.kind() {
            K::StorageFull | K::WriteZero | K::QuotaExceeded => UpdateError::DiskFull,
            K::PermissionDenied | K::ReadOnlyFilesystem => UpdateError::Permission(e.to_string()),
            _ => UpdateError::Disk(e.to_string()),
        }
    }
}

fn parse_ver(v: &str) -> (u64, u64, u64, bool) {
    let v = v.trim().trim_start_matches(['v', 'V']);
    let (core, pre) = match v.split_once(['-', '+']) {
        Some((c, p)) => (c, !p.is_empty()),
        None => (v, false),
    };
    let mut it = core
        .split('.')
        .map(|x| x.trim().parse::<u64>().unwrap_or(0));
    (
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
        !pre,
    )
}

pub fn is_newer(remote: &str, local: &str) -> bool {
    parse_ver(remote) > parse_ver(local)
}

pub fn secure_url(url: &str) -> bool {
    url.starts_with("https://")
        || url.starts_with("http://127.0.0.1:")
        || url.starts_with("http://127.0.0.1/")
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn parse_asset(v: &Value) -> Result<Asset, UpdateError> {
    if !v.is_object() {
        return Err(UpdateError::NoAsset);
    }
    let url = v["url"].as_str().unwrap_or("");
    if !secure_url(url) {
        return Err(UpdateError::InsecureUrl);
    }
    let sha256 = v["sha256"]
        .as_str()
        .map(|s| s.trim().trim_start_matches("sha256:").to_ascii_lowercase())
        .filter(|s| is_sha256(s))
        .ok_or_else(|| UpdateError::BadManifest("sha256".into()))?;
    let size = v["size"]
        .as_u64()
        .filter(|s| *s > 0)
        .ok_or_else(|| UpdateError::BadManifest("size".into()))?;
    if size > MAX_SIZE {
        return Err(UpdateError::TooLarge);
    }
    let signature = v["signature"].as_str().unwrap_or("").trim().to_string();
    if signature.is_empty() {
        return Err(UpdateError::NoSignature);
    }
    Ok(Asset {
        url: url.to_string(),
        sha256,
        size,
        signature,
    })
}

pub fn parse_manifest(text: &str, local: &str, kind: Kind) -> Result<Option<Update>, UpdateError> {
    let j: Value =
        serde_json::from_str(text).map_err(|e| UpdateError::BadManifest(e.to_string()))?;
    let version = j["version"]
        .as_str()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| UpdateError::BadManifest("version".into()))?
        .trim()
        .to_string();
    if !is_newer(&version, local) {
        return Ok(None);
    }
    let page = j["url"]
        .as_str()
        .filter(|u| secure_url(u))
        .unwrap_or("https://github.com/NetoTTT/mixcue/releases/latest")
        .to_string();
    let asset = match kind.key() {
        Some(k) if kind.installs_in_place() || kind == Kind::LinuxDeb => {
            Some(parse_asset(&j["updates"][k])?)
        }
        _ => None,
    };
    Ok(Some(Update {
        version,
        notes: j["notes"].as_str().unwrap_or("").to_string(),
        page,
        kind,
        asset,
    }))
}

pub struct Checker {
    hasher: Sha256,
    received: u64,
    expected: u64,
}

impl Checker {
    pub fn new(expected: u64) -> Self {
        Self {
            hasher: Sha256::new(),
            received: 0,
            expected,
        }
    }

    pub fn update(&mut self, chunk: &[u8]) -> Result<(), UpdateError> {
        self.received += chunk.len() as u64;
        if self.received > self.expected {
            return Err(UpdateError::SizeMismatch);
        }
        self.hasher.update(chunk);
        Ok(())
    }

    pub fn received(&self) -> u64 {
        self.received
    }

    pub fn finish(self, sha256: &str) -> Result<(), UpdateError> {
        if self.received != self.expected {
            return Err(UpdateError::SizeMismatch);
        }
        let hash: String = self
            .hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if !hash.eq_ignore_ascii_case(sha256) {
            return Err(UpdateError::HashMismatch);
        }
        Ok(())
    }
}

fn unwrap_b64(s: &str) -> Option<String> {
    use base64::Engine;
    let s = s.trim();
    if s.starts_with("untrusted comment:") {
        return Some(s.to_string());
    }
    let raw = base64::engine::general_purpose::STANDARD.decode(s).ok()?;
    String::from_utf8(raw).ok()
}

pub fn verify(data: &[u8], signature: &str, pubkey: &str) -> Result<(), UpdateError> {
    if pubkey.trim().is_empty() {
        return Err(UpdateError::NoPubkey);
    }
    if signature.trim().is_empty() {
        return Err(UpdateError::NoSignature);
    }
    let pk_txt = unwrap_b64(pubkey).unwrap_or_else(|| pubkey.trim().to_string());
    let pk = minisign_verify::PublicKey::decode(&pk_txt)
        .or_else(|_| minisign_verify::PublicKey::from_base64(pk_txt.trim()))
        .map_err(|_| UpdateError::NoPubkey)?;
    let sig = unwrap_b64(signature)
        .and_then(|s| minisign_verify::Signature::decode(&s).ok())
        .ok_or(UpdateError::BadSignature)?;
    pk.verify(data, &sig, true)
        .map_err(|_| UpdateError::BadSignature)
}

pub fn due(last_check: Option<u64>, now: u64) -> bool {
    match last_check {
        Some(t) if t <= now => now - t >= CHECK_INTERVAL_SECS,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const HASH: &str = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";

    fn manifest(updates: Value) -> String {
        json!({
            "version": "9.9.9",
            "notes": "## Added\n- Auto update\n- More",
            "url": "https://github.com/NetoTTT/mixcue/releases/tag/v9.9.9",
            "assets": { "windows_installer": "https://example.invalid/a.exe" },
            "updates": updates
        })
        .to_string()
    }

    fn asset(url: &str) -> Value {
        json!({ "url": url, "sha256": HASH, "size": 4, "signature": "sig" })
    }

    #[test]
    fn versions() {
        assert!(is_newer("0.2.0", "0.1.0"));
        assert!(is_newer("v0.1.1", "0.1.0"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0-beta", "0.1.0"));
        assert!(is_newer("0.1.0", "0.1.0-beta"));
        assert!(!is_newer("0.0.9", "0.1.0"));
        assert!(!is_newer("garbage", "0.1.0"));
    }

    #[test]
    fn picks_asset_per_kind() {
        let text = manifest(json!({
            "windows_installer": asset("https://example.invalid/mixcue_9.9.9_x64-setup.exe"),
            "windows_portable": asset("https://example.invalid/mixcue_9.9.9_x64-portable.exe"),
            "linux_appimage": asset("https://example.invalid/mixcue_9.9.9_x86_64.AppImage"),
            "linux_deb": asset("https://example.invalid/mixcue_9.9.9_amd64.deb"),
        }));
        for (kind, end) in [
            (Kind::WindowsInstaller, "setup.exe"),
            (Kind::WindowsPortable, "portable.exe"),
            (Kind::LinuxAppImage, ".AppImage"),
            (Kind::LinuxDeb, ".deb"),
        ] {
            let u = parse_manifest(&text, "0.2.0", kind).unwrap().unwrap();
            assert_eq!(u.kind, kind);
            assert!(u.asset.as_ref().unwrap().url.ends_with(end));
            assert!(u.file_name().unwrap().ends_with(end));
        }
        let u = parse_manifest(&text, "0.2.0", Kind::Unknown)
            .unwrap()
            .unwrap();
        assert!(u.asset.is_none());
        assert_eq!(u.summary(), "Added");
        assert!(u.page.ends_with("v9.9.9"));
    }

    #[test]
    fn manifest_rejections() {
        let ok = manifest(json!({ "windows_portable": asset("https://example.invalid/a.exe") }));
        assert_eq!(
            parse_manifest(&ok, "9.9.9", Kind::WindowsPortable),
            Ok(None)
        );
        assert_eq!(
            parse_manifest(&ok, "10.0.0", Kind::WindowsPortable),
            Ok(None)
        );
        assert_eq!(
            parse_manifest(&ok, "0.2.0", Kind::WindowsInstaller),
            Err(UpdateError::NoAsset)
        );
        assert!(matches!(
            parse_manifest("not json", "0.2.0", Kind::WindowsPortable),
            Err(UpdateError::BadManifest(_))
        ));
        assert!(matches!(
            parse_manifest(r#"{"notes":"x"}"#, "0.2.0", Kind::WindowsPortable),
            Err(UpdateError::BadManifest(_))
        ));
        let insecure =
            manifest(json!({ "windows_portable": asset("http://example.invalid/a.exe") }));
        assert_eq!(
            parse_manifest(&insecure, "0.2.0", Kind::WindowsPortable),
            Err(UpdateError::InsecureUrl)
        );
        let local = manifest(json!({ "windows_portable": asset("http://127.0.0.1:8000/a.exe") }));
        assert!(parse_manifest(&local, "0.2.0", Kind::WindowsPortable).is_ok());
        let mut a = asset("https://example.invalid/a.exe");
        a["sha256"] = json!("abc");
        assert!(matches!(
            parse_manifest(
                &manifest(json!({ "windows_portable": a })),
                "0.2.0",
                Kind::WindowsPortable
            ),
            Err(UpdateError::BadManifest(_))
        ));
        let mut a = asset("https://example.invalid/a.exe");
        a["size"] = json!(0);
        assert!(matches!(
            parse_manifest(
                &manifest(json!({ "windows_portable": a })),
                "0.2.0",
                Kind::WindowsPortable
            ),
            Err(UpdateError::BadManifest(_))
        ));
        let mut a = asset("https://example.invalid/a.exe");
        a["size"] = json!(MAX_SIZE + 1);
        assert_eq!(
            parse_manifest(
                &manifest(json!({ "windows_portable": a })),
                "0.2.0",
                Kind::WindowsPortable
            ),
            Err(UpdateError::TooLarge)
        );
        let mut a = asset("https://example.invalid/a.exe");
        a["signature"] = json!("");
        assert_eq!(
            parse_manifest(
                &manifest(json!({ "windows_portable": a })),
                "0.2.0",
                Kind::WindowsPortable
            ),
            Err(UpdateError::NoSignature)
        );
        let mut a = asset("https://example.invalid/a.exe");
        a["sha256"] = json!(format!("sha256:{}", HASH.to_uppercase()));
        let u = parse_manifest(
            &manifest(json!({ "windows_portable": a })),
            "0.2.0",
            Kind::WindowsPortable,
        )
        .unwrap()
        .unwrap();
        assert_eq!(u.asset.unwrap().sha256, HASH);
    }

    #[test]
    fn unsafe_file_names_are_refused() {
        let text = manifest(
            json!({ "windows_portable": asset("https://example.invalid/..%2F/evil.bat") }),
        );
        let u = parse_manifest(&text, "0.2.0", Kind::WindowsPortable)
            .unwrap()
            .unwrap();
        assert_eq!(u.file_name(), None);
    }

    #[test]
    fn hash_and_size() {
        let mut c = Checker::new(4);
        c.update(b"te").unwrap();
        c.update(b"st").unwrap();
        assert_eq!(c.received(), 4);
        assert_eq!(c.finish(HASH), Ok(()));

        let mut c = Checker::new(4);
        c.update(b"tesT").unwrap();
        assert_eq!(c.finish(HASH), Err(UpdateError::HashMismatch));

        let mut c = Checker::new(4);
        c.update(b"tes").unwrap();
        assert_eq!(c.finish(HASH), Err(UpdateError::SizeMismatch));

        let mut c = Checker::new(4);
        assert_eq!(c.update(b"tests"), Err(UpdateError::SizeMismatch));
    }

    #[test]
    fn verify_refuses() {
        assert_eq!(verify(b"abc", "x", ""), Err(UpdateError::NoPubkey));
        assert_eq!(
            verify(b"abc", "", "dW50cnVzdGVkIGNvbW1lbnQ6IHgK"),
            Err(UpdateError::NoSignature)
        );
        assert_eq!(verify(b"abc", "x", "nonsense"), Err(UpdateError::NoPubkey));
    }

    #[test]
    fn verify_vector() {
        let pk = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
        let sig = "untrusted comment: signature from minisign secret key\nRUQf6LRCGA9i559r3g7V1qNyJDApGip8MfqcadIgT9CuhV3EMhHoN1mGTkUidF/z7SrlQgXdy8ofjb7bNJJylDOocrCo8KLzZwo=\ntrusted comment: timestamp:1633700835\tfile:test\tprehashed\nwLMDjy9FLAuxZ3q4NlEvkgtyhrr0gtTu6KC4KBJdITbbOeAi1zBIYo0v4iTgt8jJpIidRJnp94ABQkJAgAooBQ==\n";
        assert_eq!(verify(b"test", sig, pk), Ok(()));
        assert_eq!(verify(b"tesT", sig, pk), Err(UpdateError::BadSignature));
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(sig);
        assert_eq!(verify(b"test", &b64, pk), Ok(()));
    }

    #[test]
    fn rate_limit() {
        assert!(due(None, 1000));
        assert!(!due(Some(1000), 1000 + CHECK_INTERVAL_SECS - 1));
        assert!(due(Some(1000), 1000 + CHECK_INTERVAL_SECS));
        assert!(due(Some(5000), 1000));
    }
}
