pub use mixcue_core::i18n::*;

pub fn init() {
    load(&[include_str!("../translations/pt/LC_MESSAGES/mixcue.po")]);
}

/// Switches Rust strings and Slint `@tr` strings; needs a Slint window to exist.
pub fn apply(code: &str) {
    set(code);
    let code = current();
    let _ = slint::select_bundled_translation(if code == LANGS[0] { "" } else { code });
}
