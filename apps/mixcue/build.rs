fn main() {
    let cfg = slint_build::CompilerConfiguration::new()
        .with_bundled_translations("translations")
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    slint_build::compile_with_config("ui/app.slint", cfg).unwrap();
    updater_pubkey();

    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("assets/mixcue.ico")
            .compile()
            .unwrap();
    }
}

fn updater_pubkey() {
    println!("cargo:rerun-if-env-changed=MIXCUE_UPDATER_PUBKEY");
    println!("cargo:rerun-if-env-changed=MIXCUE_REQUIRE_UPDATER_KEY");
    if std::env::var("MIXCUE_UPDATER_PUBKEY").is_ok_and(|k| !k.trim().is_empty()) {
        return;
    }
    let dir = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    for d in dir.ancestors() {
        let f = d.join("keys/updater.pub");
        println!("cargo:rerun-if-changed={}", f.display());
        if let Some(k) = std::fs::read_to_string(&f).ok().and_then(|t| {
            t.lines()
                .map(str::trim)
                .rfind(|l| !l.is_empty())
                .map(str::to_string)
        }) {
            println!("cargo:rustc-env=MIXCUE_UPDATER_PUBKEY={k}");
            return;
        }
        if d.join("Cargo.lock").is_file() {
            break;
        }
    }
    if std::env::var("MIXCUE_REQUIRE_UPDATER_KEY").is_ok() {
        panic!("updater public key not found (keys/updater.pub or MIXCUE_UPDATER_PUBKEY)");
    }
    println!("cargo:warning=updater public key not found (keys/updater.pub): this build cannot install updates");
}
