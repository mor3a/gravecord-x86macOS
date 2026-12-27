// Native capture is built only for macOS. Static linking keeps the bridge available
// to the desktop client as well as the media crate's own examples and tests.
use std::{env, path::PathBuf, process::Command};

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        other => panic!("unsupported macOS architecture {other}"),
    };
    let mut archive = Command::new("xcrun");
    archive
        .args(["libtool", "-static", "-o"])
        .arg(out.join("libgravecord_capture.a"));
    for source in [
        "src/camera/macos.m",
        "src/screen/macos.m",
        "src/screen/enumerate_macos.m",
        "native/worker_qos.m",
        "native/h264.m",
        "native/decode.m",
    ] {
        println!("cargo:rerun-if-changed={source}");
        let object = out.join(source.replace('/', "_") + ".o");
        let status = Command::new("xcrun")
            .args([
                "clang",
                "-fobjc-arc",
                "-fblocks",
                "-mmacosx-version-min=12.0",
                "-arch",
                arch,
                "-c",
                source,
                "-o",
            ])
            .arg(&object)
            .status()
            .expect("run clang");
        assert!(status.success(), "failed to compile {source}");
        archive.arg(object);
    }
    assert!(archive.status().expect("run libtool").success());
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=gravecord_capture");
    for framework in [
        "Foundation",
        "AppKit",
        "AVFoundation",
        "CoreMedia",
        "CoreVideo",
        "CoreGraphics",
        "ScreenCaptureKit",
        "VideoToolbox",
    ] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
}
