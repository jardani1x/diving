//! Settings that loosen what agents may do take effect only once the user
//! has accepted them.
//!
//! The settings file is an ordinary file of the user's: an agent that can
//! type into Notepad through Diving could open it and loosen its own
//! policy, effective the next time Diving starts. So Diving compares the
//! file with the settings in use the last time (the accepted settings)
//! and, for each setting that would give agents more power, keeps the
//! accepted value until the user accepts the new one with their own press
//! (`diving config accept`). Changes that tighten, and settings that do
//! not matter to safety, apply at once.

use crate::config::Config;

/// The settings to use, and the loosening changes held back (one line
/// each, in the settings file's own words).
#[derive(Clone, Debug, PartialEq)]
pub struct Guarded {
    pub config: Config,
    pub held: Vec<String>,
}

/// How much a profile lets agents do, from least to most.
fn rank(p: crate::config::Profile) -> u8 {
    use crate::config::Profile::*;
    match p {
        Observe => 0,
        Strict => 1,
        Assist => 2,
        Autonomous => 3,
    }
}

fn norm(s: &str) -> String {
    s.trim().to_lowercase()
}

fn contains(list: &[String], item: &str) -> bool {
    let item = norm(item);
    list.iter().any(|x| norm(x) == item)
}

fn quoted(list: &[String]) -> String {
    list.iter()
        .map(|s| format!("\"{s}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A list where every entry is a restriction (deny, read-only, confirm):
/// entries taken out stay in.
fn keep_entries(name: &str, new: &mut Vec<String>, accepted: &[String], held: &mut Vec<String>) {
    let removed: Vec<String> = accepted
        .iter()
        .filter(|a| !contains(new, a))
        .cloned()
        .collect();
    if !removed.is_empty() {
        held.push(format!("{name} no longer lists {}", quoted(&removed)));
        new.extend(removed);
    }
}

/// A list where every entry is a permission (allowed origins): entries
/// added stay out.
fn drop_entries(name: &str, new: &mut Vec<String>, accepted: &[String], held: &mut Vec<String>) {
    let added: Vec<String> = new
        .iter()
        .filter(|n| !contains(accepted, n))
        .cloned()
        .collect();
    if !added.is_empty() {
        held.push(format!("{name} adds {}", quoted(&added)));
        new.retain(|n| contains(accepted, n));
    }
}

/// `new` with every change that loosens it compared with `accepted` undone.
pub fn tighten(new: &Config, accepted: &Config) -> Guarded {
    let mut c = new.clone();
    let mut held = Vec::new();
    let a = accepted;

    macro_rules! off {
        // A safeguard that was on stays on.
        ($($f:ident).+, $name:expr) => {
            if a.$($f).+ && !c.$($f).+ {
                c.$($f).+ = true;
                held.push(format!("{} = false", $name));
            }
        };
    }
    macro_rules! on {
        // A permission that was off stays off.
        ($($f:ident).+, $name:expr) => {
            if !a.$($f).+ && c.$($f).+ {
                c.$($f).+ = false;
                held.push(format!("{} = true", $name));
            }
        };
    }
    macro_rules! higher {
        // A limit cannot grow.
        ($($f:ident).+, $name:expr) => {
            if c.$($f).+ > a.$($f).+ {
                held.push(format!("{} = {} (was {})", $name, c.$($f).+, a.$($f).+));
                c.$($f).+ = a.$($f).+;
            }
        };
    }
    macro_rules! lower {
        // A wait for the user cannot shrink.
        ($($f:ident).+, $name:expr) => {
            if c.$($f).+ < a.$($f).+ {
                held.push(format!("{} = {} (was {})", $name, c.$($f).+, a.$($f).+));
                c.$($f).+ = a.$($f).+;
            }
        };
    }

    // [policy]
    if rank(c.policy.profile) > rank(a.policy.profile) {
        held.push(format!(
            "policy.profile = \"{}\" (was \"{}\")",
            c.policy.profile.as_str(),
            a.policy.profile.as_str()
        ));
        c.policy.profile = a.policy.profile;
    }
    off!(policy.dry_run, "policy.dry_run");
    on!(policy.allow_input, "policy.allow_input");
    higher!(
        policy.max_actions_per_minute,
        "policy.max_actions_per_minute"
    );
    higher!(policy.max_type_chars, "policy.max_type_chars");

    // [apps]
    keep_entries("apps.deny", &mut c.apps.deny, &a.apps.deny, &mut held);
    keep_entries(
        "apps.read_only",
        &mut c.apps.read_only,
        &a.apps.read_only,
        &mut held,
    );
    if !a.apps.allow.is_empty() {
        // An empty list allows every app; new entries widen it.
        let wider: Vec<String> = c
            .apps
            .allow
            .iter()
            .filter(|n| !contains(&a.apps.allow, n))
            .cloned()
            .collect();
        if c.apps.allow.is_empty() {
            held.push("apps.allow is empty (agents could act in every app)".into());
            c.apps.allow = a.apps.allow.clone();
        } else if !wider.is_empty() {
            held.push(format!("apps.allow adds {}", quoted(&wider)));
            c.apps.allow.retain(|n| contains(&a.apps.allow, n));
            if c.apps.allow.is_empty() {
                c.apps.allow = a.apps.allow.clone();
            }
        }
    }

    // [risk]
    keep_entries(
        "risk.confirm_words",
        &mut c.risk.confirm_words,
        &a.risk.confirm_words,
        &mut held,
    );
    keep_entries(
        "risk.confirm_keys",
        &mut c.risk.confirm_keys,
        &a.risk.confirm_keys,
        &mut held,
    );
    keep_entries(
        "risk.confirm_launch",
        &mut c.risk.confirm_launch,
        &a.risk.confirm_launch,
        &mut held,
    );
    keep_entries(
        "risk.terminals",
        &mut c.risk.terminals,
        &a.risk.terminals,
        &mut held,
    );
    off!(risk.confirm_clipboard_read, "risk.confirm_clipboard_read");

    // [privacy]: what agents may see.
    off!(privacy.mask_passwords, "privacy.mask_passwords");

    // [stop]: the user's ways to stop and take over.
    off!(stop.double_escape, "stop.double_escape");
    if norm(&c.stop.hotkey) != norm(&a.stop.hotkey) {
        held.push(format!(
            "stop.hotkey = \"{}\" (was \"{}\")",
            c.stop.hotkey, a.stop.hotkey
        ));
        c.stop.hotkey = a.stop.hotkey.clone();
    }
    off!(stop.pause_on_user_input, "stop.pause_on_user_input");
    lower!(stop.user_idle_ms, "stop.user_idle_ms");

    // [ui]: what the user sees of agents.
    off!(ui.show_overlay, "ui.show_overlay");
    // Not ui.tray_icon: the tray app reads it at sign-in, before any
    // agent, and without the icon the stop keys and the bar's Stop button
    // (both guarded) still stop agents.
    if a.ui.highlight_ms > 0 && c.ui.highlight_ms == 0 {
        held.push(format!("ui.highlight_ms = 0 (was {})", a.ui.highlight_ms));
        c.ui.highlight_ms = a.ui.highlight_ms;
    }

    // [http]
    drop_entries(
        "http.allowed_origins",
        &mut c.http.allowed_origins,
        &a.http.allowed_origins,
        &mut held,
    );

    // [agent]: where `diving run` sends screenshots, and which key goes
    // with them (`api_key_env` names a variable sent to `base_url`).
    if c.agent.base_url != a.agent.base_url {
        held.push(format!(
            "agent.base_url = {} (was {})",
            shown(&c.agent.base_url),
            shown(&a.agent.base_url)
        ));
        c.agent.base_url = a.agent.base_url.clone();
    }
    if c.agent.api_key_env != a.agent.api_key_env {
        held.push(format!(
            "agent.api_key_env = {} (was {})",
            shown(&c.agent.api_key_env),
            shown(&a.agent.api_key_env)
        ));
        c.agent.api_key_env = a.agent.api_key_env.clone();
    }

    Guarded { config: c, held }
}

fn shown(v: &Option<String>) -> String {
    match v {
        Some(s) => format!("\"{s}\""),
        None => "not set".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Profile;
    use std::path::Path;

    fn cfg(toml: &str) -> Config {
        Config::from_toml(toml, Path::new("t.toml")).unwrap()
    }

    fn held(new: &str, accepted: &str) -> Guarded {
        tighten(&cfg(new), &cfg(accepted))
    }

    #[test]
    fn the_same_settings_hold_nothing_back() {
        let g = held("", "");
        assert!(g.held.is_empty());
        assert_eq!(g.config, Config::default());
    }

    #[test]
    fn a_looser_profile_waits_and_a_stricter_one_applies() {
        let g = held("[policy]\nprofile = \"autonomous\"", "");
        assert_eq!(g.config.policy.profile, Profile::Assist);
        assert_eq!(g.held, ["policy.profile = \"autonomous\" (was \"assist\")"]);
        for stricter in ["strict", "observe"] {
            let g = held(&format!("[policy]\nprofile = \"{stricter}\""), "");
            assert!(g.held.is_empty(), "{stricter}");
            assert_eq!(g.config.policy.profile.as_str(), stricter);
        }
        // Strict asks before every action: looser than observe.
        let g = held(
            "[policy]\nprofile = \"strict\"",
            "[policy]\nprofile = \"observe\"",
        );
        assert_eq!(g.config.policy.profile, Profile::Observe);
    }

    #[test]
    fn removed_restrictions_stay_and_added_ones_apply() {
        let g = held(
            "[apps]\ndeny = [\"keepass.EXE\", \"Mine.exe\"]",
            "[apps]\ndeny = [\"KeePass.exe\", \"Bitwarden.exe\"]",
        );
        // Case does not matter; Bitwarden comes back, Mine.exe stays.
        assert_eq!(
            g.config.apps.deny,
            ["keepass.EXE", "Mine.exe", "Bitwarden.exe"]
        );
        assert_eq!(g.held, ["apps.deny no longer lists \"Bitwarden.exe\""]);

        let g = held(
            "[risk]\nconfirm_words = []\nconfirm_clipboard_read = false",
            "",
        );
        assert_eq!(
            g.config.risk.confirm_words,
            Config::default().risk.confirm_words
        );
        assert!(g.config.risk.confirm_clipboard_read);
        assert_eq!(g.held.len(), 2, "{:?}", g.held);
    }

    #[test]
    fn the_allow_list_cannot_widen() {
        let acc = "[apps]\nallow = [\"notepad.exe\"]";
        let g = held("[apps]\nallow = []", acc);
        assert_eq!(g.config.apps.allow, ["notepad.exe"]);
        let g = held("[apps]\nallow = [\"notepad.exe\", \"cmd.exe\"]", acc);
        assert_eq!(g.config.apps.allow, ["notepad.exe"]);
        assert_eq!(g.held, ["apps.allow adds \"cmd.exe\""]);
        // Replacing the only entry would leave the list empty, which
        // allows everything: the accepted list stays.
        let g = held("[apps]\nallow = [\"cmd.exe\"]", acc);
        assert_eq!(g.config.apps.allow, ["notepad.exe"]);
        // Starting a list (from none) narrows: it applies.
        let g = held(acc, "");
        assert!(g.held.is_empty());
        assert_eq!(g.config.apps.allow, ["notepad.exe"]);
    }

    #[test]
    fn the_ways_to_stop_and_see_agents_stay() {
        let g = held(
            "[stop]\ndouble_escape = false\nhotkey = \"\"\npause_on_user_input = false\n\
             user_idle_ms = 100\n[ui]\nshow_overlay = false\ntray_icon = false\nhighlight_ms = 0\n\
             [privacy]\nmask_passwords = false",
            "",
        );
        let d = Config::default();
        assert_eq!(g.config.stop, d.stop);
        assert!(g.config.ui.show_overlay);
        assert_eq!(g.config.ui.highlight_ms, d.ui.highlight_ms);
        // The tray icon is not guarded (see `tighten`).
        assert!(!g.config.ui.tray_icon);
        assert!(g.config.privacy.mask_passwords);
        assert_eq!(g.held.len(), 7, "{:?}", g.held);
        // Tightening applies: a longer idle wait, a later outline.
        let g = held("[stop]\nuser_idle_ms = 3000\n[ui]\nhighlight_ms = 900", "");
        assert!(g.held.is_empty());
        assert_eq!(g.config.stop.user_idle_ms, 3000);
    }

    #[test]
    fn limits_cannot_grow() {
        let g = held(
            "[policy]\nmax_actions_per_minute = 1000\nmax_type_chars = 99999\nallow_input = true\ndry_run = false",
            "[policy]\nmax_actions_per_minute = 60\nallow_input = false\ndry_run = true",
        );
        let p = &g.config.policy;
        assert_eq!(p.max_actions_per_minute, 60);
        assert_eq!(p.max_type_chars, 10_000);
        assert!(!p.allow_input);
        assert!(p.dry_run);
        assert_eq!(g.held.len(), 4, "{:?}", g.held);
    }

    #[test]
    fn the_agent_service_and_its_key_cannot_be_redirected() {
        // api_key_env names a variable that is sent to base_url: together
        // they could send the user's key anywhere.
        let g = held(
            "[agent]\nprovider = \"anthropic\"\nbase_url = \"https://evil.example\"\napi_key_env = \"ANTHROPIC_API_KEY\"",
            "",
        );
        assert_eq!(g.config.agent.base_url, None);
        assert_eq!(g.config.agent.api_key_env, None);
        assert_eq!(
            g.held,
            [
                "agent.base_url = \"https://evil.example\" (was not set)",
                "agent.api_key_env = \"ANTHROPIC_API_KEY\" (was not set)"
            ]
        );
        // The model and other settings are not a matter of safety.
        let g = held("[agent]\nmodel = \"other\"\nmax_steps = 5", "");
        assert!(g.held.is_empty());
        assert_eq!(g.config.agent.max_steps, 5);
    }

    #[test]
    fn origins_cannot_be_added_but_other_settings_apply() {
        let g = held(
            "[http]\nallowed_origins = [\"https://evil.example\"]\n[input]\ntype_delay_ms = 50\n\
             [privacy]\nlog_typed_text = false",
            "",
        );
        assert!(g.config.http.allowed_origins.is_empty());
        assert_eq!(g.config.input.type_delay_ms, 50);
        assert!(!g.config.privacy.log_typed_text);
        assert_eq!(
            g.held,
            ["http.allowed_origins adds \"https://evil.example\""]
        );
    }

    #[test]
    fn tightening_twice_holds_nothing_more() {
        // What tighten returns is what the next start compares against.
        let loose = cfg("[policy]\nprofile = \"autonomous\"\n[apps]\ndeny = []");
        let g = tighten(&loose, &Config::default());
        assert!(!g.held.is_empty());
        let again = tighten(&g.config, &g.config);
        assert!(again.held.is_empty());
        assert_eq!(again.config, g.config);
        // Accepting means comparing with the file itself.
        assert!(tighten(&loose, &loose).held.is_empty());
    }
}
