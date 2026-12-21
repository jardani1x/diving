//! The settings the user last accepted ([`diving_core::guard`]), kept in
//! Diving's data folder: sealed for this Windows user (DPAPI), so that an
//! agent typing into an editor cannot write a record Diving would trust.
//! A missing or unreadable record counts as the defaults.

use diving_core::config::{Config, Paths};
use diving_core::guard::{Guarded, tighten};
use std::path::Path;

#[cfg(windows)]
fn seal(data: &[u8]) -> Result<Vec<u8>, String> {
    diving_windows::protect::seal(data)
}

#[cfg(windows)]
fn unseal(data: &[u8]) -> Option<Vec<u8>> {
    diving_windows::protect::unseal(data)
}

// Elsewhere only `--fake` runs, which is not guarded: a plain record keeps
// the logic testable.
#[cfg(not(windows))]
fn seal(data: &[u8]) -> Result<Vec<u8>, String> {
    Ok(data.to_vec())
}

#[cfg(not(windows))]
fn unseal(data: &[u8]) -> Option<Vec<u8>> {
    Some(data.to_vec())
}

pub fn load(file: &Path) -> Option<Config> {
    let sealed = std::fs::read(file).ok()?;
    let data = unseal(&sealed)?;
    let config: Config = serde_json::from_slice(&data).ok()?;
    config.validate().ok()?;
    Some(config)
}

pub fn save(file: &Path, config: &Config) -> Result<(), String> {
    let data = serde_json::to_vec(config).map_err(|e| e.to_string())?;
    let sealed = seal(&data)?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    // Write beside it, then replace: another Diving process never reads
    // half a record.
    let tmp = file.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, sealed).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, file).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

/// `config` with loosening changes held back, without recording anything
/// (for `diving doctor` and `diving config check`).
pub fn view(paths: &Paths, config: &Config) -> Guarded {
    let accepted = load(&paths.accepted_file()).unwrap_or_default();
    tighten(config, &accepted)
}

/// The settings a Diving that acts on the real desktop uses: `config` with
/// loosening changes held back. What it uses becomes the accepted record,
/// so a later loosening is compared with it.
pub fn apply(paths: &Paths, config: Config, fake: bool) -> Guarded {
    if fake {
        // A simulated desktop: nothing to protect.
        return Guarded {
            config,
            held: Vec::new(),
        };
    }
    let file = paths.accepted_file();
    let accepted = load(&file);
    let g = tighten(&config, accepted.as_ref().unwrap_or(&Config::default()));
    if accepted.as_ref() != Some(&g.config)
        && let Err(e) = save(&file, &g.config)
    {
        tracing::warn!(
            "cannot record the settings in use in {}: {e}",
            file.display()
        );
    }
    if !g.held.is_empty() {
        tracing::warn!(
            "settings that loosen Diving's safety wait for the user's OK (`diving config accept`): {}",
            g.held.join("; ")
        );
    }
    g
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(name: &str) -> Paths {
        let dir =
            std::env::temp_dir().join(format!("diving-accepted-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Paths {
            config_dir: dir.clone(),
            data_dir: dir,
        }
    }

    fn cfg(toml: &str) -> Config {
        Config::from_toml(toml, Path::new("t.toml")).unwrap()
    }

    #[test]
    fn a_loosening_waits_until_accepted_and_tightening_is_recorded() {
        let p = paths("flow");
        let loose = cfg("[policy]\nprofile = \"autonomous\"");
        // No record yet: compared with the defaults.
        let g = apply(&p, loose.clone(), false);
        assert_eq!(g.config.policy.profile.as_str(), "assist");
        assert_eq!(g.held.len(), 1);
        assert_eq!(load(&p.accepted_file()), Some(Config::default()));
        // `diving config accept` saves the file's settings.
        save(&p.accepted_file(), &loose).unwrap();
        let g = apply(&p, loose.clone(), false);
        assert!(g.held.is_empty());
        assert_eq!(g.config, loose);
        // Tightening applies, and loosening again waits.
        let strict = cfg("[policy]\nprofile = \"observe\"");
        assert!(apply(&p, strict, false).held.is_empty());
        assert_eq!(
            apply(&p, loose.clone(), false)
                .config
                .policy
                .profile
                .as_str(),
            "observe"
        );
        // A simulated desktop is not guarded and records nothing.
        let q = paths("fake");
        assert_eq!(
            apply(&q, loose, true).config.policy.profile.as_str(),
            "autonomous"
        );
        assert!(!q.accepted_file().exists());
        let _ = std::fs::remove_dir_all(&p.data_dir);
    }

    #[test]
    fn a_damaged_or_foreign_record_counts_as_the_defaults() {
        let p = paths("bad");
        std::fs::create_dir_all(&p.data_dir).unwrap();
        for junk in [&b""[..], b"{\"policy\":{\"profile\":", b"\x00\x01garbage"] {
            std::fs::write(p.accepted_file(), junk).unwrap();
            assert_eq!(load(&p.accepted_file()), None);
            let g = view(&p, &cfg("[policy]\nprofile = \"autonomous\""));
            assert_eq!(g.held.len(), 1);
        }
        // An agent cannot write a record by typing it: on Windows a plain
        // file is not sealed, and is not read.
        let json = serde_json::to_vec(&cfg("[policy]\nprofile = \"autonomous\"")).unwrap();
        std::fs::write(p.accepted_file(), &json).unwrap();
        assert_eq!(load(&p.accepted_file()).is_some(), !cfg!(windows));
        let _ = std::fs::remove_dir_all(&p.data_dir);
    }
}
