fn main() {
	#[cfg(feature = "software-codecs")]
	{
		println!("cargo:rerun-if-env-changed=MOQCAST_CODEC_PREFIX");
		println!("cargo:rerun-if-changed=native/software.c");
		let root = std::path::PathBuf::from(
			std::env::var_os("MOQCAST_CODEC_PREFIX")
				.expect("set MOQCAST_CODEC_PREFIX to the target static codec installation"),
		);
		let archive = if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
			"aom.lib"
		} else {
			"libaom.a"
		};
		println!("cargo:rerun-if-changed={}", root.join("lib").join(archive).display());
		println!("cargo:rerun-if-changed={}", root.join("include").display());
		cc::Build::new()
			.file("native/software.c")
			.include(root.join("include"))
			.compile("desktop_software");
		println!("cargo:rustc-link-search=native={}", root.join("lib").display());
		println!("cargo:rustc-link-lib=static=aom");
		// The SDK vpx decoder already links the same static libvpx for this shim.
	}
	// The CoreVideo/VideoToolbox codec, frame, and render paths, which iOS shares
	// with macOS. Capture is always built on macOS and behind `capture` on iOS,
	// where it brings in AVFoundation and ReplayKit.
	cfg_aliases::cfg_aliases! {
		apple: { any(target_os = "macos", target_os = "ios") },
		ios_capture: { all(target_os = "ios", feature = "capture") },
		apple_capture: { any(target_os = "macos", ios_capture) },
	}
}
