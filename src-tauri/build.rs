fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=src/thumbnail.m");
        println!("cargo:rerun-if-changed=src/shared.m");
        println!("cargo:rerun-if-changed=src/frame.m");
        cc::Build::new()
            .file("src/thumbnail.m")
            .file("src/shared.m")
            .file("src/frame.m")
            .flag("-fobjc-arc")
            .compile("PulseThumbnail");
        // Rust links with -nodefaultlibs. AppKit availability guards and the
        // recorder both use Clang's platform-version runtime on Apple silicon.
        let output = std::process::Command::new("xcrun")
            .args(["clang", "-print-resource-dir"])
            .output()
            .expect("Xcode command line tools are required for Pulse Desktop");
        assert!(
            output.status.success(),
            "Could not locate the Clang runtime"
        );
        let resources = String::from_utf8(output.stdout).unwrap();
        println!(
            "cargo:rustc-link-arg={}/lib/darwin/libclang_rt.osx.a",
            resources.trim()
        );
        for framework in ["AVFoundation", "AppKit", "CoreMedia", "CoreGraphics"] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
    tauri_build::build()
}
