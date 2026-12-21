//! `diving doctor`: whether Diving can work on this computer, and what to
//! do where it cannot. Each check says what it found and, when something
//! is wrong, how to fix it in plain words. Nothing here prints: `control`
//! shows the results.
//!
//! The checks change nothing a user would notice: the input hooks are
//! tested with one event that moves the pointer to where it already is.

use std::path::Path;
use std::sync::Arc;

use diving_core::config::{AgentConfig, Config, Paths};
use diving_core::geometry::Rect;
use diving_core::platform::{DesktopState, Platform};
use diving_core::safety::SafetyState;
use serde_json::{Value, json};

use crate::agent::settings::{Service, Settings, find_key};
use crate::clients;
use crate::setup::ServeOpts;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ok,
    /// Worth knowing; nothing to fix.
    Note,
    /// Diving works, but something limits it or may surprise the user.
    Warn,
    /// Diving cannot work as intended until this is fixed.
    Fail,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Note => "note",
            Status::Warn => "warn",
            Status::Fail => "fail",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    /// A short, stable name ("settings", "emergency stop").
    pub name: &'static str,
    pub status: Status,
    /// What the check found.
    pub found: String,
    /// What to do about it, unless it is fine.
    pub fix: Option<String>,
}

impl Check {
    fn new(name: &'static str, status: Status, found: impl Into<String>) -> Check {
        Check {
            name,
            status,
            found: found.into(),
            fix: None,
        }
    }

    fn ok(name: &'static str, found: impl Into<String>) -> Check {
        Check::new(name, Status::Ok, found)
    }

    fn note(name: &'static str, found: impl Into<String>) -> Check {
        Check::new(name, Status::Note, found)
    }

    fn warn(name: &'static str, found: impl Into<String>, fix: impl Into<String>) -> Check {
        Check {
            fix: Some(fix.into()),
            ..Check::new(name, Status::Warn, found)
        }
    }

    fn fail(name: &'static str, found: impl Into<String>, fix: impl Into<String>) -> Check {
        Check {
            fix: Some(fix.into()),
            ..Check::new(name, Status::Fail, found)
        }
    }

    pub fn to_json(&self) -> Value {
        let mut v = json!({"name": self.name, "status": self.status.as_str(), "found": self.found});
        if let Some(fix) = &self.fix {
            v["fix"] = Value::String(fix.clone());
        }
        v
    }
}

/// Run every check, in order. Settings that cannot be read are reported,
/// and the other checks use the defaults.
pub fn run(opts: &ServeOpts) -> Vec<Check> {
    let mut out = Vec::new();
    // Before anything sets it: what the manifest made of the process.
    #[cfg(windows)]
    let dpi = diving_windows::doctor::dpi_awareness();
    let paths = Paths::current();
    let config = settings(&paths, opts.config.as_deref(), &mut out);
    // What a Diving on this desktop would use (a simulated one is not
    // guarded).
    let config = if opts.fake {
        config
    } else {
        let g = crate::accepted::view(&paths, &config);
        if let Some(c) = held_back(&g.held) {
            out.push(c);
        }
        g.config
    };
    audit_log(&paths.logs_dir(), &mut out);
    stop_keys(&config, &mut out);
    agent_apps(&clients::Env::current(), &mut out);
    out.push(agent(
        &config.agent,
        &crate::agent::env_var,
        &crate::agent::saved_key,
    ));
    let safety = Arc::new(SafetyState::new());
    if opts.fake {
        let fake = diving_core::fake::FakePlatform::demo(safety);
        desktop(&fake, &mut out);
        out.push(Check::note(
            "simulated",
            "the desktop checks above ran on a simulated desktop (--fake): run without --fake to check yours",
        ));
        return out;
    }
    #[cfg(windows)]
    windows(dpi, &config, &paths, safety, &mut out);
    #[cfg(not(windows))]
    {
        let _ = safety;
        out.push(Check::fail(
            "windows",
            format!("this is {}, not Windows", std::env::consts::OS),
            "Run Diving on Windows 10 (version 2004 or later) or Windows 11. Here, only --fake (a simulated desktop) works.",
        ));
    }
    out
}

fn settings(paths: &Paths, explicit: Option<&Path>, out: &mut Vec<Check>) -> Config {
    let file = explicit.map_or_else(|| paths.config_file(), Path::to_path_buf);
    if !file.exists() {
        if explicit.is_some() {
            out.push(Check::fail(
                "settings",
                format!("{} does not exist", file.display()),
                "Name an existing file with --config, or leave it out to use Diving's own settings.",
            ));
        } else {
            out.push(Check::ok(
                "settings",
                format!(
                    "no settings file yet ({}): the defaults apply",
                    file.display()
                ),
            ));
        }
        return Config::default();
    }
    match Config::load(&file) {
        Ok(c) => {
            out.push(Check::ok(
                "settings",
                format!(
                    "{} is valid (profile {}{})",
                    file.display(),
                    c.policy.profile.as_str(),
                    if c.policy.dry_run { ", dry run" } else { "" }
                ),
            ));
            c
        }
        Err(e) => {
            out.push(Check::fail(
                "settings",
                e.to_string(),
                "Correct the line named here (`diving config edit` opens the file), or delete the file to go back to the defaults. Agents cannot connect until then.",
            ));
            Config::default()
        }
    }
}

/// Settings in the file that Diving does not use yet, because they let
/// agents do more than the settings the user last accepted.
fn held_back(held: &[String]) -> Option<Check> {
    if held.is_empty() {
        return None;
    }
    Some(Check::warn(
        "accepted",
        format!(
            "{} change(s) in the settings let agents do more and wait for your OK, so Diving keeps its current values: {}",
            held.len(),
            held.join("; ")
        ),
        "If you made them yourself, run `diving config accept` and answer its question; otherwise undo them in the settings file.",
    ))
}

/// Diving refuses to start without its audit log, so the folder must be
/// writable: try it.
fn audit_log(dir: &Path, out: &mut Vec<Check>) {
    let probe = dir.join(format!(
        "doctor-{}-{}.tmp",
        std::process::id(),
        diving_core::audit::random_hex(4)
    ));
    let written = std::fs::create_dir_all(dir).and_then(|()| std::fs::write(&probe, b"ok"));
    let _ = std::fs::remove_file(&probe);
    out.push(match written {
        Ok(()) => Check::ok("audit log", format!("{} is writable", dir.display())),
        Err(e) => Check::fail(
            "audit log",
            format!("cannot write to {}: {e}", dir.display()),
            "Diving does not act without its audit log. Make sure your account can write to that folder, or set the DIVING_HOME environment variable to a folder it can write to.",
        ),
    });
}

/// Whether `diving run` (the built-in agent) has what it needs: its
/// settings and a key. Reads the key's source only, never shows the key,
/// and contacts nothing. Agents that connect over MCP do not need any of it,
/// so a missing key is a note.
fn agent(
    agent: &AgentConfig,
    env: &dyn Fn(&str) -> Option<String>,
    saved: &dyn Fn(&str) -> Result<Option<String>, String>,
) -> Check {
    const NAME: &str = "agent";
    let fix = "Correct [agent] in the settings (`diving config edit`). Only `diving run` uses it: agents that connect over MCP bring their own model.";
    let service = match agent.validate().and_then(|()| Service::of(agent)) {
        Ok(s) => s,
        Err(e) => return Check::warn(NAME, e, fix),
    };
    if agent.api_key_env.is_none()
        && let Err(e) = find_key(&service, None, env, saved)
    {
        return Check::note(NAME, format!("{e} (only `diving run` needs one)"));
    }
    let s = match Settings::resolve(agent, env, saved) {
        Ok(s) => s,
        Err(e) => return Check::warn(NAME, e, fix),
    };
    let key = s.key.as_ref().map_or_else(
        || "no key (none is sent)".to_string(),
        |k| format!("key from {}", k.source),
    );
    let found = format!(
        "`diving run` uses {} at {}, {key}",
        s.model,
        s.service.host()
    );
    if !s.service.is_encrypted() && !s.service.is_loopback() {
        return Check::warn(
            NAME,
            format!("{found}; requests are not encrypted (http://)"),
            "Use an https:// address in agent.base_url, unless the network to that computer is trusted.",
        );
    }
    Check::ok(NAME, found)
}

/// Which agent apps start Diving, by their settings files. Claude Code and
/// LM Studio keep lists that Diving does not read.
fn agent_apps(env: &clients::Env, out: &mut Vec<Check>) {
    let mut set_up = Vec::new();
    let mut gone = Vec::new();
    let mut unreadable = Vec::new();
    for c in &clients::CLIENTS {
        match clients::app_status(c.id, env) {
            Some((_, clients::Status::SetUp { command })) => {
                if Path::new(&command).is_file() {
                    set_up.push(c.name);
                } else {
                    gone.push(format!("{} starts {command}, which does not exist", c.name));
                }
            }
            Some((loc, clients::Status::Unreadable(e))) => unreadable.push(format!(
                "{}'s settings cannot be read ({}: {e})",
                c.name,
                loc.file.display()
            )),
            _ => {}
        }
    }
    if !unreadable.is_empty() {
        out.push(Check::note("agent app settings", unreadable.join("; ")));
    }
    out.push(if !gone.is_empty() {
        Check::warn(
            "agent apps",
            gone.join("; "),
            "Run `diving setup APP` again for each, from the diving.exe that agents should start (`diving setup --list` names the apps).",
        )
    } else if set_up.is_empty() {
        Check::note(
            "agent apps",
            "no agent app's settings start Diving yet: `diving setup --list` shows the apps and how to add it",
        )
    } else {
        Check::ok("agent apps", format!("set up in {}", set_up.join(", ")))
    });
}

/// The keys that stop every agent, as the settings define them.
fn stop_key_names(config: &Config) -> Vec<String> {
    let mut keys = Vec::new();
    if config.stop.double_escape {
        keys.push("Esc twice".to_string());
    }
    let hotkey = config.stop.hotkey.trim();
    if !hotkey.is_empty() {
        keys.push(hotkey.to_string());
    }
    keys
}

fn stop_keys(config: &Config, out: &mut Vec<Check>) {
    if stop_key_names(config).is_empty() {
        out.push(Check::warn(
            "stop keys",
            "no emergency stop key is set (stop.double_escape is off and stop.hotkey is empty)",
            "Turn one on in the settings (`diving config edit`): Esc twice is on by default. The tray menu and `diving stop` still stop agents.",
        ));
    }
}

/// What every platform answers, the simulated one included.
fn desktop(p: &dyn Platform, out: &mut Vec<Check>) -> DesktopState {
    let state = p.desktop_state();
    out.push(match state {
        DesktopState::Normal => Check::ok("desktop", "unlocked, ready for agents"),
        DesktopState::Locked => Check::warn(
            "desktop",
            "the computer is locked",
            "Unlock it: agents can act only on an unlocked desktop. Run `diving doctor` again then, to check the rest.",
        ),
        DesktopState::Secure => Check::warn(
            "desktop",
            "a secure screen is showing (a UAC prompt or the Ctrl+Alt+Del screen)",
            "Answer or close it: agents wait until it is gone. Run `diving doctor` again then, to check the rest.",
        ),
    });
    out.push(if p.is_elevated() {
        Check::warn(
            "rights",
            "Diving runs as administrator, so agents act with administrator rights",
            "Start your agent app as an ordinary user, unless agents must operate programs that run as administrator.",
        )
    } else {
        Check::note(
            "rights",
            "ordinary user: programs that run as administrator are out of agents' reach (Windows keeps them apart)",
        )
    });
    let displays = match p.displays() {
        Ok(d) if !d.is_empty() => {
            let list: Vec<String> = d
                .iter()
                .map(|d| {
                    format!(
                        "{}x{} at {}%{}",
                        d.rect.w,
                        d.rect.h,
                        (d.scale * 100.0).round(),
                        if d.primary { " (primary)" } else { "" }
                    )
                })
                .collect();
            out.push(Check::ok(
                "screens",
                format!(
                    "{} screen{}: {}",
                    d.len(),
                    if d.len() == 1 { "" } else { "s" },
                    list.join(", ")
                ),
            ));
            d
        }
        Ok(_) => {
            out.push(Check::fail(
                "screens",
                "no screen found",
                "Diving needs a desktop with a screen: sign in at the computer, or in a remote desktop session.",
            ));
            Vec::new()
        }
        Err(e) => {
            out.push(Check::fail(
                "screens",
                e.summary(),
                "Sign out and back in; if it persists, update the display driver.",
            ));
            Vec::new()
        }
    };
    if state != DesktopState::Normal {
        return state;
    }
    out.push(match p.focused_element() {
        Ok(_) => Check::ok("ui automation", "Windows UI Automation answers"),
        Err(e) => Check::fail(
            "ui automation",
            e.summary(),
            "Agents read apps through UI Automation. Close or restart the program in front (it may be hung); if it persists, sign out and back in.",
        ),
    });
    if let Some(d) = displays.iter().find(|d| d.primary).or(displays.first()) {
        let region = Rect {
            x: d.rect.x,
            y: d.rect.y,
            w: d.rect.w.min(64),
            h: d.rect.h.min(64),
        };
        out.push(match p.capture(region) {
            Ok(img) if img.width > 0 && img.height > 0 => Check::ok("capture", "screenshots work"),
            Ok(_) => Check::fail(
                "capture",
                "the screenshot came back empty",
                "Sign out and back in; if it persists, update the display driver.",
            ),
            Err(e) => Check::fail(
                "capture",
                e.summary(),
                "Sign out and back in; if it persists, update the display driver.",
            ),
        });
    }
    state
}

#[cfg(windows)]
fn windows(
    dpi: &str,
    config: &Config,
    paths: &Paths,
    safety: Arc<SafetyState>,
    out: &mut Vec<Check>,
) {
    use diving_windows::doctor as wd;
    use std::time::Duration;

    match wd::session() {
        Ok(s) if s.is_interactive() => out.push(Check::ok(
            "session",
            format!("your desktop session ({}, {})", s.id, s.station),
        )),
        Ok(s) => out.push(Check::fail(
            "session",
            format!(
                "session {} on window station {}: not a signed-in user's desktop",
                s.id, s.station
            ),
            "Run Diving in your own signed-in session (agent apps start it there). As a service or a scheduled task that runs whether you are signed in or not, it cannot see or use the desktop.",
        )),
        Err(e) => out.push(Check::warn(
            "session",
            e,
            "If agents cannot see the desktop, run Diving in your own signed-in session.",
        )),
    }
    out.push(if dpi == "per-monitor v2" {
        Check::ok(
            "dpi",
            "per-monitor DPI aware (v2): coordinates match the screen at any scaling",
        )
    } else {
        Check::fail(
            "dpi",
            format!("DPI awareness is {dpi}, not per-monitor v2"),
            "This diving.exe lacks its manifest, so clicks can miss on scaled screens. Use diving.exe from a release or the installer, or build it with cargo.",
        )
    });

    let platform = match diving_windows::WindowsPlatform::new(safety, config) {
        Ok(p) => p,
        Err(e) => {
            out.push(Check::fail(
                "start",
                e.summary(),
                "Diving cannot start here. Run `diving doctor` again; if it persists, report the message above.",
            ));
            return;
        }
    };
    let state = desktop(&platform, out);

    let keys = stop_key_names(config).join(" and ");
    if state != DesktopState::Normal {
        out.push(Check::note(
            "emergency stop",
            "not checked: the desktop is not available",
        ));
    } else {
        out.push(match platform.hook_check(Duration::from_secs(2)) {
            Ok(t) if keys.is_empty() => Check::ok(
                "emergency stop",
                format!(
                    "Diving's input hooks see input ({} ms), but no stop key is set",
                    t.as_millis()
                ),
            ),
            Ok(t) => Check::ok(
                "emergency stop",
                format!(
                    "{keys} stop every agent: Diving's input hooks see input ({} ms)",
                    t.as_millis()
                ),
            ),
            Err(e) => Check::fail(
                "emergency stop",
                e,
                "The emergency stop keys will not work (the tray menu and `diving stop` still do). Close programs that block input hooks, such as some games and security tools, and run `diving doctor` again.",
            ),
        });
    }

    out.push(match wd::ocr_languages() {
        Ok(l) if !l.is_empty() => Check::ok(
            "text recognition",
            format!("languages: {}", l.join(", ")),
        ),
        Ok(_) => Check::warn(
            "text recognition",
            "no text recognition (OCR) language is installed",
            "Only `read` with ocr needs it. To add one: Settings > Time & language > Language, then a language with text recognition.",
        ),
        Err(e) => Check::warn(
            "text recognition",
            format!("not available ({e})"),
            "Only `read` with ocr needs it. To add one: Settings > Time & language > Language, then a language with text recognition.",
        ),
    });

    match diving_windows::StopBridge::open() {
        Ok(b) if b.is_signaled() => out.push(Check::warn(
            "stop",
            format!("agents are stopped: {}", b.reason()),
            "To let them act again, choose Resume agents… in the tray menu or run `diving resume`, and answer Diving's question.",
        )),
        Ok(_) => out.push(Check::ok("stop", "agents are not stopped")),
        Err(e) => out.push(Check::fail(
            "stop",
            e.summary(),
            "Diving cannot reach its shared stop. Sign out and back in.",
        )),
    }
    out.push(match diving_windows::Lease::holder() {
        Some(h) => Check::note("acting", format!("acting now: {h}")),
        None => Check::ok("acting", "no agent is acting now"),
    });

    let trays = wd::tray_windows();
    let mine = std::process::id();
    let others: Vec<&(u32, String)> = trays.iter().filter(|(pid, _)| *pid != mine).collect();
    out.push(if !config.ui.tray_icon {
        Check::note("tray icon", "turned off in the settings (ui.tray_icon)")
    } else if let Some((pid, _)) = others
        .iter()
        .find(|(_, text)| text == diving_windows::tray::SHOWING)
    {
        Check::ok("tray icon", format!("shown by Diving process {pid}"))
    } else if others
        .iter()
        .any(|(_, text)| text == diving_windows::tray::NO_TASKBAR)
    {
        Check::warn(
            "tray icon",
            "a Diving process is waiting for the taskbar to show its icon",
            "If the taskbar is missing, restart Windows Explorer (Task Manager, Windows Explorer, Restart).",
        )
    } else {
        Check::note(
            "tray icon",
            "not shown now: it appears with an agent's first action",
        )
    });

    let token = paths.data_dir.join("http-token");
    if token.exists() {
        out.push(match diving_windows::acl_entry_count(&token) {
            Ok(1) => Check::ok(
                "http token",
                format!("{}: only your account can read it", token.display()),
            ),
            Ok(n) => Check::warn(
                "http token",
                format!(
                    "{} has {n} permission entries: other accounts may read it",
                    token.display()
                ),
                "Delete the file: `diving serve` makes a new one that only your account can read (then give agents that connect over HTTP the new token).",
            ),
            Err(e) => Check::warn(
                "http token",
                format!("cannot read the permissions of {}: {e}", token.display()),
                "Delete the file: `diving serve` makes a new one that only your account can read.",
            ),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent_config(toml: &str) -> AgentConfig {
        Config::from_toml(&format!("[agent]\n{toml}"), Path::new("t.toml"))
            .unwrap()
            .agent
    }

    fn check(toml: &str, env: &[(&str, &str)], saved: Option<&str>) -> Check {
        let env = |k: &str| {
            env.iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        };
        let saved = |_: &str| Ok(saved.map(str::to_string));
        agent(&agent_config(toml), &env, &saved)
    }

    #[test]
    fn the_agent_row_names_the_key_source_never_the_key() {
        let c = check("", &[("ANTHROPIC_API_KEY", "sk-ant-secret-1")], None);
        assert_eq!(c.status, Status::Ok, "{}", c.found);
        assert!(c.found.contains("claude-opus-5-5"), "{}", c.found);
        assert!(c.found.contains("api.anthropic.com"), "{}", c.found);
        assert!(
            c.found.contains("key from ANTHROPIC_API_KEY"),
            "{}",
            c.found
        );
        let c = check("", &[], Some("sk-ant-secret-2"));
        assert_eq!(c.status, Status::Ok, "{}", c.found);
        assert!(c.found.contains("the key saved for"), "{}", c.found);
        for c in [
            &c,
            &check("", &[("ANTHROPIC_API_KEY", "sk-ant-secret-1")], None),
        ] {
            assert!(!c.found.contains("secret"), "{}", c.found);
        }
    }

    #[test]
    fn a_missing_key_is_only_a_note() {
        let c = check("", &[], None);
        assert_eq!(c.status, Status::Note, "{}", c.found);
        assert!(c.found.contains("no API key"), "{}", c.found);
        assert!(
            c.found.contains("only `diving run` needs one"),
            "{}",
            c.found
        );
    }

    #[test]
    fn broken_agent_settings_warn() {
        // OpenAI-style services need a model.
        let c = check("provider = \"openai\"", &[("OPENAI_API_KEY", "k")], None);
        assert_eq!(c.status, Status::Warn, "{}", c.found);
        assert!(c.fix.as_deref().unwrap().contains("diving config edit"));
        // A variable named in the settings must be set.
        let c = check("api_key_env = \"MY_KEY\"", &[], None);
        assert_eq!(c.status, Status::Warn, "{}", c.found);
        assert!(c.found.contains("MY_KEY"), "{}", c.found);
    }

    #[test]
    fn local_and_unencrypted_servers() {
        let local =
            "provider = \"openai\"\nmodel = \"m\"\nbase_url = \"http://localhost:11434/v1\"";
        let c = check(local, &[], None);
        assert_eq!(c.status, Status::Ok, "{}", c.found);
        assert!(c.found.contains("no key"), "{}", c.found);
        let remote =
            "provider = \"openai\"\nmodel = \"m\"\nbase_url = \"http://gpu.example.com/v1\"";
        let c = check(remote, &[], None);
        assert_eq!(c.status, Status::Warn, "{}", c.found);
        assert!(c.found.contains("not encrypted"), "{}", c.found);
    }

    #[test]
    fn held_back_settings_are_a_warning_with_the_way_to_accept() {
        assert!(held_back(&[]).is_none());
        let c = held_back(&["policy.profile = \"autonomous\" (was \"assist\")".into()]).unwrap();
        assert_eq!(c.status, Status::Warn);
        assert!(c.found.contains("autonomous"), "{}", c.found);
        assert!(c.fix.as_deref().unwrap().contains("diving config accept"));
    }
}
