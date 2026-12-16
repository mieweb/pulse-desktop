fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=src/thumbnail.m");
        cc::Build::new()
            .file("src/thumbnail.m")
            .flag("-fobjc-arc")
            .compile("PulseThumbnail");
        for framework in ["AVFoundation", "AppKit", "CoreMedia", "CoreGraphics"] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
    tauri_build::build()
}
