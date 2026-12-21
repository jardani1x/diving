//! THIRD_PARTY_NOTICES.md must name every crate compiled into the Windows
//! programs, at the version in Cargo.lock, and no other. When this fails,
//! regenerate the file (see packaging/about.toml).

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

#[test]
fn notices_list_every_shipped_crate() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = Command::new(cargo)
        .current_dir(&root)
        .args([
            "tree",
            "--locked",
            "-e",
            "normal",
            "--target",
            "x86_64-pc-windows-msvc",
            "-p",
            "diving",
            "-p",
            "diving-app",
            "--prefix",
            "none",
            "--format",
            "{p}",
        ])
        .output()
        .expect("run cargo tree");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let own = ["diving", "diving-app", "diving-core", "diving-windows"];
    let shipped: BTreeSet<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let mut words = l.split_whitespace();
            let name = words.next()?;
            let version = words.next()?.strip_prefix('v')?;
            (!own.contains(&name)).then(|| format!("{name} {version}"))
        })
        .collect();
    let notices = std::fs::read_to_string(root.join("THIRD_PARTY_NOTICES.md")).unwrap();
    let listed: BTreeSet<String> = notices
        .lines()
        .filter_map(|l| l.strip_prefix("Used by: "))
        .flat_map(|l| l.split(", "))
        .map(str::to_string)
        .collect();
    let missing: Vec<_> = shipped.difference(&listed).collect();
    let stale: Vec<_> = listed.difference(&shipped).collect();
    assert!(
        missing.is_empty() && stale.is_empty(),
        "THIRD_PARTY_NOTICES.md is out of date: regenerate it (packaging/about.toml).\nmissing: {missing:?}\nno longer shipped: {stale:?}"
    );
    assert!(shipped.len() > 100, "cargo tree listed only {shipped:?}");
    // The design references' licences are in it too.
    assert!(notices.contains("Copyright (c) 2026 morluto"));
    assert!(notices.contains("Copyright (c) 2026 Freefall contributors"));
}
