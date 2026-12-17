//! `diving.exe` carries the manifest from build.rs as the resource Windows
//! applies at start: without it, the confirmation dialog cannot be shown
//! (Common Controls 6) and window positions would be scaled (DPI).
#![cfg(windows)]

#[test]
fn diving_exe_embeds_its_manifest() {
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_diving"));
    let xml = diving_windows::embedded_manifest(exe).expect("a manifest resource");
    for part in [
        "Microsoft.Windows.Common-Controls",
        "6.0.0.0",
        "PerMonitorV2",
        "asInvoker",
    ] {
        assert!(xml.contains(part), "{part} missing from:\n{xml}");
    }
}
