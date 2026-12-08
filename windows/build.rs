fn main() {
    moqcast_build_provenance::generate().expect("failed to generate build provenance");
    println!("cargo:rerun-if-changed=assets/icons/moqcast.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        if std::env::var_os("CARGO_FEATURE_SOFTWARE_CODECS").is_some() {
            let prefix = std::env::var_os("MOQCAST_CODEC_PREFIX")
                .expect("prepare the Windows static codec libraries before building");
            let archive = std::path::PathBuf::from(prefix).join("lib/vpx.lib");
            // The native shim and the SDK decoder both consume this archive.
            // Pass it to the final MSVC link, including for application test binaries.
            println!("cargo:rerun-if-env-changed=MOQCAST_CODEC_PREFIX");
            println!("cargo:rerun-if-changed={}", archive.display());
            println!("cargo:rustc-link-arg={}", archive.display());
        }
        winresource::WindowsResource::new()
            .set_icon("assets/icons/moqcast.ico")
            .compile()
            .expect("failed to embed the MoQCast application icon");
    }
}
