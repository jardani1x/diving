//! Embeds the application manifest in `diving-app.exe` (Windows targets only):
//! - Common Controls 6, which the confirmation dialog (TaskDialogIndirect)
//!   needs;
//! - per-monitor DPI awareness v2 from process start, so that every window
//!   and every coordinate is in physical pixels;
//! - execution level "as invoker": Diving never asks to run as administrator.
//!
//! `embed-manifest` writes the manifest and passes it to the MSVC linker, or
//! builds a resource object itself for the GNU toolchain (no resource
//! compiler needed).

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_manifest::embed_manifest(embed_manifest::new_manifest("Diving"))
            .expect("embed the application manifest");
    }
}
