#[cfg(any(feature = "desktop", feature = "snapshot"))]
fn main() -> Result<(), slint_build::CompileError> {
    #[cfg(feature = "desktop")]
    {
        println!("cargo:rerun-if-env-changed=OWLS_UPDATE_PUBLIC_KEY");
        if let Some(key) = std::env::var_os("OWLS_UPDATE_PUBLIC_KEY") {
            assert!(
                key.to_str()
                    .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())),
                "OWLS_UPDATE_PUBLIC_KEY must be a 32-byte Ed25519 public key encoded as hex"
            );
        }
    }
    // Build scripts run on the host. Cross-checks and snapshot-only builds
    // must work without a Windows resource compiler.
    #[cfg(all(windows, feature = "desktop"))]
    if std::env::var_os("HOST") == std::env::var_os("TARGET") {
        const ICON: &str = "src/ui/assets/branding/owls.ico";
        println!("cargo:rerun-if-changed={ICON}");
        // Keep both files in embed-resource's include path, including when
        // the resource compiler changes its working directory.
        let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        let rc = out.join("owls.rc");
        std::fs::copy(ICON, out.join("owls.ico")).expect("Could not stage the Owls icon");
        std::fs::write(&rc, b"1 ICON \"owls.ico\"\n").expect("Could not write the icon resource");
        embed_resource::compile_for(rc, ["owls"], embed_resource::NONE)
            .manifest_required()
            .expect("Could not embed the Owls icon in owls.exe");
    }

    // Compiling the Slint component tree can exceed the default MSVC main stack.
    std::thread::Builder::new()
        .name("slint-build".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(compile_ui)
        .expect("Could not start the Slint compiler")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

#[cfg(any(feature = "desktop", feature = "snapshot"))]
fn compile_ui() -> Result<(), slint_build::CompileError> {
    let config = slint_build::CompilerConfiguration::new()
        .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles)
        .with_style("fluent".into())
        .with_default_translation_context(slint_build::DefaultTranslationContext::None)
        .with_bundled_translations("src/ui/assets/translations");
    slint_build::compile_with_config("src/ui/main.slint", config)
}

#[cfg(not(any(feature = "desktop", feature = "snapshot")))]
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
}
