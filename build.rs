//! What the programs need beside the Rust code.
//!
//! Windows: the application manifest is embedded. It asks for the current look of the
//! standard controls and for sharp text on high resolution displays, and it is embedded for
//! the MSVC and the GNU tool chains alike, without a resource compiler.
//!
//! macOS: the window is SwiftUI. Its code (macos/*.swift) is compiled here with the Swift
//! compiler of Xcode or of the Command Line Tools, into a static library that is linked into
//! the program. `cfg(swiftui)` tells the Rust code that it is there. BANDIT_SWIFTUI=off
//! leaves the window out (the program then has the terminal interface only), and
//! BANDIT_SWIFTUI=assume sets the cfg without compiling anything, for `cargo clippy` on a
//! system that has no Swift compiler for macOS.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=bandit-installer.manifest");
    println!("cargo::rustc-check-cfg=cfg(swiftui)");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_manifest::embed_manifest_file("bandit-installer.manifest").expect("the manifest can be embedded");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        swiftui();
    }
}

/// What a tool prints, without the line end.
fn said(tool: &str, args: &[&str]) -> String {
    let output = Command::new(tool).args(args).output().unwrap_or_else(|e| panic!("{tool} {args:?} does not start: {e}"));
    assert!(output.status.success(), "{tool} {args:?} failed: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn swiftui() {
    println!("cargo::rerun-if-changed=macos");
    for variable in ["BANDIT_SWIFTUI", "MACOSX_DEPLOYMENT_TARGET", "DEVELOPER_DIR", "SDKROOT"] {
        println!("cargo::rerun-if-env-changed={variable}");
    }
    match std::env::var("BANDIT_SWIFTUI").unwrap_or_default().as_str() {
        "off" => return,
        "assume" => return println!("cargo::rustc-cfg=swiftui"),
        _ => {}
    }
    // cfg!() of a build script is about the system it runs on
    if !cfg!(target_os = "macos") {
        return println!("cargo::warning=the SwiftUI window is compiled on macOS only: this program has the terminal interface");
    }

    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default().as_str() {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        other => panic!("the SwiftUI window is not built for {other}: set BANDIT_SWIFTUI=off"),
    };
    // the oldest macOS the program starts on: .cargo/config.toml sets it for the whole build
    let oldest = std::env::var("MACOSX_DEPLOYMENT_TARGET").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "12.0".into());
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let mut sources: Vec<PathBuf> = std::fs::read_dir("macos")
        .expect("the macos folder with the Swift code")
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.extension().is_some_and(|e| e == "swift"))
        .collect();
    sources.sort();

    let library = out.join("libbanditwindow.a");
    let mut swiftc = Command::new("xcrun");
    swiftc.args(["--sdk", "macosx", "swiftc", "-parse-as-library", "-module-name", "BanditWindow", "-swift-version", "5"]);
    swiftc.args(["-target", &format!("{arch}-apple-macos{oldest}"), "-emit-library", "-static", "-whole-module-optimization"]);
    swiftc.arg(if std::env::var("PROFILE").as_deref() == Ok("release") { "-O" } else { "-Onone" });
    swiftc.arg("-module-cache-path").arg(out.join("swift-modules"));
    swiftc.arg("-o").arg(&library).args(&sources);
    let status = swiftc
        .status()
        .unwrap_or_else(|e| panic!("xcrun swiftc does not start ({e}): install the Command Line Tools, or set BANDIT_SWIFTUI=off"));
    assert!(status.success(), "the Swift code of the window (macos/*.swift) does not compile");

    println!("cargo::rustc-link-search=native={}", out.display());
    println!("cargo::rustc-link-lib=static=banditwindow");
    // What the Swift code names in its object file is found here, as when swiftc links: the
    // compatibility libraries of the tool chain, then the Swift libraries of macOS itself
    // (in the SDK as lists of symbols; the program loads them from /usr/lib/swift).
    let swiftc_path = said("xcrun", &["--find", "swiftc"]);
    let toolchain = Path::new(&swiftc_path).parent().and_then(Path::parent).expect("swiftc is in <tool chain>/usr/bin").to_path_buf();
    println!("cargo::rustc-link-search=native={}", toolchain.join("lib/swift/macosx").display());
    println!("cargo::rustc-link-search=native={}/usr/lib/swift", said("xcrun", &["--sdk", "macosx", "--show-sdk-path"]));
    println!("cargo::rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
    // `if #available` in code that Swift takes from the SDK calls into the run-time library of
    // clang, which rustc leaves out when it links
    let runtime = said("xcrun", &["clang", "--print-file-name=libclang_rt.osx.a"]);
    if Path::new(&runtime).is_file() {
        println!("cargo::rustc-link-arg={runtime}");
    }
    println!("cargo::rustc-cfg=swiftui");
}
