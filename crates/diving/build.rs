//! Embeds the application manifest in `diving.exe` (Windows targets only):
//! - Common Controls 6, which the confirmation dialog (TaskDialogIndirect)
//!   needs;
//! - per-monitor DPI awareness v2 from process start, so that every window
//!   and every coordinate is in physical pixels;
//! - execution level "as invoker": Diving never asks to run as administrator.
//!
//! It also adds version information, so that Explorer's Properties and
//! Windows Installer see the package version.
//!
//! `embed-manifest` (MIT) writes the manifest XML and
//! `winresource` (MIT) compiles it with the version into one resource file
//! (`rc.exe` from the Windows SDK, or `windres` for GNU targets). One file,
//! because the GNU linker keeps only one of two resource objects: with
//! `embed-manifest`'s own object beside this one, the manifest was lost.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let manifest = embed_manifest::new_manifest("Diving").to_string();
        let mut res = winresource::WindowsResource::new();
        res.set_manifest(&manifest)
            .set_language(0x0409)
            .set("ProductName", "Diving")
            .set(
                "FileDescription",
                "Diving: lets AI agents see and operate the desktop",
            )
            .set("OriginalFilename", "diving.exe")
            .set("InternalName", "diving")
            .set("CompanyName", "Diving contributors")
            .set("LegalCopyright", "MIT licence, Diving contributors");
        res.compile_for("diving")
            .expect("compile the manifest and version resource");
    }
}
