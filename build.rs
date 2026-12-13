//! Embeds the application manifest in the Windows programs.
//!
//! The manifest asks for the current look of the standard controls and for sharp text on
//! high resolution displays. It is embedded for the MSVC and the GNU tool chains alike,
//! without a resource compiler.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=bandit-installer.manifest");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_manifest::embed_manifest_file("bandit-installer.manifest").expect("the manifest can be embedded");
    }
}
