//! English is the source text. Other languages come from the same .po files Slint bundles for
//! `@tr` (apps/mixcue/translations/<lang>/LC_MESSAGES/mixcue.po); the app hands them in with `load`
//! so Rust-side strings use the same catalogs.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

/// Language codes; index 0 is the source language. Must match the .po order passed to `load`.
pub const LANGS: [&str; 2] = ["en", "pt"];

static PO: OnceLock<Vec<&'static str>> = OnceLock::new();
static CATALOGS: OnceLock<Vec<HashMap<String, String>>> = OnceLock::new();
static CUR: AtomicUsize = AtomicUsize::new(0);

/// .po sources for `LANGS[1..]`, in order. Call once at startup, before any `tr`.
pub fn load(po: &[&'static str]) {
    let _ = PO.set(po.to_vec());
}

/// "auto" (falls back to `system`) or a code from `LANGS`; unknown codes become English.
pub fn resolve(setting: &str, system: &str) -> &'static str {
    let pick = |c: &str| LANGS.iter().find(|l| c.starts_with(**l)).copied();
    pick(setting).or_else(|| pick(system)).unwrap_or(LANGS[0])
}

pub fn set(code: &str) {
    CUR.store(
        LANGS.iter().position(|l| *l == code).unwrap_or(0),
        Ordering::Relaxed,
    );
}

pub fn current() -> &'static str {
    LANGS[CUR.load(Ordering::Relaxed)]
}

pub fn tr(src: &str) -> String {
    let i = CUR.load(Ordering::Relaxed);
    if i == 0 {
        return src.to_string();
    }
    let cats = CATALOGS.get_or_init(|| {
        PO.get()
            .map(|v| v.iter().map(|p| parse(p)).collect())
            .unwrap_or_default()
    });
    cats.get(i - 1)
        .and_then(|c| c.get(src))
        .cloned()
        .unwrap_or_else(|| src.to_string())
}

/// `tr`, then each `{}` replaced by the next argument.
pub fn trf(src: &str, args: &[&str]) -> String {
    let mut s = tr(src);
    for a in args {
        if let Some(p) = s.find("{}") {
            s.replace_range(p..p + 2, a);
        }
    }
    s
}

/// Minimal .po reader: msgid/msgstr with continuation lines; no plurals or contexts.
fn parse(po: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let (mut id, mut st, mut in_str) = (String::new(), String::new(), false);
    let mut flush = |id: &mut String, st: &mut String| {
        if !id.is_empty() && !st.is_empty() {
            map.insert(std::mem::take(id), std::mem::take(st));
        }
        id.clear();
        st.clear();
    };
    for l in po.lines().map(str::trim) {
        if let Some(r) = l.strip_prefix("msgid ") {
            flush(&mut id, &mut st);
            id = unquote(r);
            in_str = false;
        } else if let Some(r) = l.strip_prefix("msgstr ") {
            st = unquote(r);
            in_str = true;
        } else if l.starts_with('"') {
            if in_str {
                st += &unquote(l)
            } else {
                id += &unquote(l)
            }
        }
    }
    flush(&mut id, &mut st);
    map
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    let s = s
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(s);
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(o) => out.push(o),
            None => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multiline_entries() {
        let po = "msgid \"\"\nmsgstr \"header\"\n\nmsgid \"Hello\"\nmsgstr \"\"\n\"Ola\"\n\nmsgid \"Line\\nbreak\"\nmsgstr \"Quebra\\nde linha\"\n";
        let m = parse(po);
        assert_eq!(m.get("Hello").map(String::as_str), Some("Ola"));
        assert_eq!(
            m.get("Line\nbreak").map(String::as_str),
            Some("Quebra\nde linha")
        );
        assert!(!m.contains_key(""));
    }

    #[test]
    fn resolves_setting_and_system() {
        assert_eq!(resolve("auto", "pt_BR.UTF-8"), "pt");
        assert_eq!(resolve("auto", "ja_JP"), "en");
        assert_eq!(resolve("en", "pt_BR"), "en");
    }
}
