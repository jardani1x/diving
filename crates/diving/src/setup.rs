//! Building an engine for a server: paths, configuration, audit log and the
//! platform (the real Windows desktop, or a simulated one with `--fake`).

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use diving_core::Engine;
use diving_core::audit::{self, AuditLog};
use diving_core::config::{Config, DEFAULT_CONFIG_TOML, Paths};
use diving_core::platform::Platform;
use diving_core::safety::SafetyState;
use serde_json::json;

/// Options shared by `diving mcp` and `diving serve`.
#[derive(Clone, Debug, Default, clap::Args)]
pub struct ServeOpts {
    /// Use a simulated desktop instead of the real one (for trying Diving out
    /// and for tests).
    #[arg(long)]
    pub fake: bool,
    /// Configuration file to use instead of config.toml in Diving's folder.
    #[arg(long, value_name = "FILE")]
    pub config: Option<PathBuf>,
}

pub struct Setup {
    pub engine: Arc<Engine>,
    pub config: Config,
    pub paths: Paths,
}

pub fn build(opts: &ServeOpts, transport: &str) -> Result<Setup, String> {
    let paths = Paths::current();
    let loaded = load_config(&paths, opts.config.as_deref())?;
    let g = crate::accepted::apply(&paths, loaded, opts.fake);
    build_with(opts, transport, paths, g.config, &g.held)
}

/// [`build`] with settings already loaded, checked and guarded
/// ([`crate::accepted::apply`]); `held` lists the changes held back.
pub fn build_with(
    opts: &ServeOpts,
    transport: &str,
    paths: Paths,
    config: Config,
    held: &[String],
) -> Result<Setup, String> {
    let logs = paths.logs_dir();
    audit::prune(&logs, config.privacy.log_retention_days, SystemTime::now());
    let session = audit::new_session_id();
    let mut header = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "transport": transport,
        "platform": if opts.fake { "fake" } else { std::env::consts::OS },
        "profile": config.policy.profile.as_str(),
        "dry_run": config.policy.dry_run,
        "pid": std::process::id(),
    });
    if !held.is_empty() {
        // Settings the file asks for but that wait for the user's OK.
        header["held_back"] = json!(held);
    }
    let audit = match AuditLog::open(&logs, &session, header) {
        Ok(a) => a,
        Err(e) => {
            // Acting without an audit trail is worse than not starting.
            return Err(format!(
                "cannot write the audit log in {}: {e}",
                logs.display()
            ));
        }
    };
    let safety = Arc::new(SafetyState::new());
    // The settings file in use, as load_config chose it (for the tray menu).
    let config_file = opts.config.clone().unwrap_or_else(|| paths.config_file());
    let platform = platform(opts.fake, safety.clone(), &config, &paths, config_file)?;
    let engine = Arc::new(Engine::new(platform, safety, config.clone(), audit));
    Ok(Setup {
        engine,
        config,
        paths,
    })
}

/// The configuration: the given file (which must exist), or config.toml in
/// Diving's folder, created with the commented defaults on first run.
pub fn load_config(paths: &Paths, explicit: Option<&Path>) -> Result<Config, String> {
    let path = match explicit {
        Some(p) => {
            if !p.exists() {
                return Err(format!(
                    "the configuration file {} does not exist",
                    p.display()
                ));
            }
            p.to_path_buf()
        }
        None => {
            let p = paths.config_file();
            if !p.exists() {
                write_default_config(&p);
            }
            p
        }
    };
    Config::load(&path).map_err(|e| e.to_string())
}

/// Leave a commented configuration file for the user to edit. Not being able
/// to write it is not an error: the defaults apply either way.
pub(crate) fn write_default_config(path: &Path) {
    if let Some(dir) = path.parent()
        && std::fs::create_dir_all(dir).is_err()
    {
        return;
    }
    // create_new: never overwrite a file another process just wrote.
    if let Ok(mut f) = OpenOptions::new().write(true).create_new(true).open(path) {
        let _ = f.write_all(DEFAULT_CONFIG_TOML.as_bytes());
    }
}

fn platform(
    fake: bool,
    safety: Arc<SafetyState>,
    config: &Config,
    paths: &Paths,
    config_file: PathBuf,
) -> Result<Arc<dyn Platform>, String> {
    if fake {
        return Ok(Arc::new(
            diving_core::fake::FakePlatform::demo(safety).with_real_time(),
        ));
    }
    #[cfg(windows)]
    {
        diving_windows::WindowsPlatform::new(safety, config)
            .map(|p| Arc::new(p.with_tray(paths.logs_dir(), config_file)) as Arc<dyn Platform>)
            .map_err(|e| e.summary())
    }
    #[cfg(not(windows))]
    {
        let _ = (safety, config, paths, config_file);
        Err(
            "Diving operates the Windows desktop; on this system only `--fake` \
             (a simulated desktop) is available"
                .into(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_paths(name: &str) -> Paths {
        let dir = std::env::temp_dir().join(format!(
            "diving-setup-{name}-{}-{}",
            std::process::id(),
            audit::random_hex(4)
        ));
        Paths {
            config_dir: dir.join("config"),
            data_dir: dir.join("data"),
        }
    }

    #[test]
    fn first_run_writes_the_commented_defaults_once() {
        let paths = temp_paths("first");
        let cfg = load_config(&paths, None).unwrap();
        assert_eq!(cfg, Config::default());
        let written = std::fs::read_to_string(paths.config_file()).unwrap();
        assert_eq!(written, DEFAULT_CONFIG_TOML);
        // A user's edits survive the next start.
        std::fs::write(paths.config_file(), "[policy]\nprofile = \"observe\"\n").unwrap();
        let cfg = load_config(&paths, None).unwrap();
        assert_eq!(cfg.policy.profile.as_str(), "observe");
        let _ = std::fs::remove_dir_all(paths.config_dir.parent().unwrap());
    }

    #[test]
    fn a_missing_or_invalid_explicit_file_is_an_error() {
        let paths = temp_paths("explicit");
        let missing = paths.config_dir.join("nope.toml");
        let e = load_config(&paths, Some(&missing)).unwrap_err();
        assert!(e.contains("does not exist"), "{e}");
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let bad = paths.config_dir.join("bad.toml");
        std::fs::write(&bad, "[http]\nbind = \"0.0.0.0:80\"\n").unwrap();
        let e = load_config(&paths, Some(&bad)).unwrap_err();
        assert!(e.contains("loopback"), "{e}");
        let _ = std::fs::remove_dir_all(paths.config_dir.parent().unwrap());
    }
}
