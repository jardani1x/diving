//! The permission decision for each action: allow, ask the user, or deny,
//! with the reasons. Pure: the engine gathers the facts (which app, which
//! element, what text) and acts on the decision.

use crate::config::{Config, Profile};
use crate::keys::{self, Combo};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

/// What an action does, at the granularity the policy cares about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActionKind {
    Click,
    DoubleClick,
    RightClick,
    MiddleClick,
    Hover,
    Type,
    Key,
    Scroll,
    Drag,
    Invoke,
    Toggle,
    Select,
    Expand,
    Collapse,
    SetValue,
    Focus,
    ScrollIntoView,
    WindowFocus,
    WindowClose,
    WindowMinimize,
    WindowMaximize,
    WindowRestore,
    WindowMove,
    Launch,
    ClipboardRead,
    ClipboardWrite,
}

impl ActionKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ActionKind::Click => "click",
            ActionKind::DoubleClick => "double-click",
            ActionKind::RightClick => "right-click",
            ActionKind::MiddleClick => "middle-click",
            ActionKind::Hover => "move the pointer to",
            ActionKind::Type => "type into",
            ActionKind::Key => "press keys in",
            ActionKind::Scroll => "scroll",
            ActionKind::Drag => "drag in",
            ActionKind::Invoke => "activate",
            ActionKind::Toggle => "toggle",
            ActionKind::Select => "select",
            ActionKind::Expand => "expand",
            ActionKind::Collapse => "collapse",
            ActionKind::SetValue => "set the value of",
            ActionKind::Focus => "focus",
            ActionKind::ScrollIntoView => "scroll to",
            ActionKind::WindowFocus => "bring to front",
            ActionKind::WindowClose => "close",
            ActionKind::WindowMinimize => "minimize",
            ActionKind::WindowMaximize => "maximize",
            ActionKind::WindowRestore => "restore",
            ActionKind::WindowMove => "move or resize",
            ActionKind::Launch => "start",
            ActionKind::ClipboardRead => "read the clipboard",
            ActionKind::ClipboardWrite => "replace the clipboard",
        }
    }

    /// Actions that activate the element (where a "Send" button matters).
    pub fn activates(&self) -> bool {
        matches!(
            self,
            ActionKind::Click
                | ActionKind::DoubleClick
                | ActionKind::Invoke
                | ActionKind::Toggle
                | ActionKind::Select
        )
    }
}

/// Diving's own programs. Their windows (the tray menu, the activity pill,
/// the confirmation and resume dialogs) are never shown to agents or acted
/// on, whichever Diving process owns them: with one process per agent, agent
/// B must not answer agent A's dialog or press its Stop.
pub const DIVING_PROGRAMS: [&str; 2] = ["diving.exe", "diving-app.exe"];

/// Every window class Diving registers starts with this, so that its windows
/// are recognised even in a renamed copy of the program.
pub const WINDOW_CLASS_PREFIX: &str = "Diving.";

/// The app an action lands in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppFacts {
    /// Executable file name, e.g. "notepad.exe".
    pub process: String,
    pub pid: u32,
    pub elevated: bool,
    pub window_class: String,
    pub window_title: String,
}

/// The element an action lands on, when known.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ElementFacts {
    pub role: String,
    pub name: String,
    pub password: bool,
}

/// Everything the policy needs to know about one intended action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Intent {
    pub kind: ActionKind,
    pub app: Option<AppFacts>,
    pub element: Option<ElementFacts>,
    /// Text to be typed or set.
    pub text: Option<String>,
    pub keys: Vec<Combo>,
    /// Program or file to start, and its arguments.
    pub program: Option<String>,
    pub arguments: Option<String>,
    /// Real mouse or keyboard input (as opposed to an accessibility action).
    pub uses_input: bool,
}

impl Intent {
    pub fn new(kind: ActionKind) -> Self {
        Intent {
            kind,
            app: None,
            element: None,
            text: None,
            keys: vec![],
            program: None,
            arguments: None,
            uses_input: false,
        }
    }

    /// "click button "Send" in OUTLOOK.EXE" and the like.
    pub fn describe(&self) -> String {
        let mut s = self.kind.as_str().to_string();
        if let Some(e) = &self.element {
            if e.name.trim().is_empty() {
                s.push_str(&format!(
                    " a {}",
                    if e.role.is_empty() {
                        "control"
                    } else {
                        &e.role
                    }
                ));
            } else {
                s.push_str(&format!(" {} \"{}\"", e.role, e.name.trim()));
            }
        }
        if !self.keys.is_empty() {
            let k: Vec<String> = self.keys.iter().map(|c| c.canonical()).collect();
            s.push_str(&format!(" {}", k.join(", ")));
        }
        if let Some(p) = &self.program {
            s.push_str(&format!(" {p}"));
            if let Some(a) = self.arguments.as_deref().filter(|a| !a.trim().is_empty()) {
                s.push_str(&format!(" {a}"));
            }
        }
        if let Some(app) = &self.app
            && !app.process.is_empty()
        {
            s.push_str(&format!(" in {}", app.process));
        }
        s
    }

    /// The key under which an "allow for this session" answer is remembered.
    pub fn grant_key(&self) -> String {
        let app = self
            .app
            .as_ref()
            .map(|a| a.process.to_ascii_lowercase())
            .unwrap_or_default();
        let el = self
            .element
            .as_ref()
            .map(|e| format!("{}:{}", e.role, e.name.trim().to_lowercase()));
        let keys: Vec<String> = self.keys.iter().map(|c| c.canonical()).collect();
        format!(
            "{:?}|{app}|{}|{}|{}",
            self.kind,
            el.unwrap_or_default(),
            keys.join(","),
            self.program.as_deref().unwrap_or("").to_lowercase()
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Allow,
    /// Ask the user; the reasons say why.
    Confirm(Vec<String>),
    Deny(String),
}

/// Case-insensitive wildcard match of a program pattern ("Keeper*.exe",
/// "notepad", "*.ps1") against a file name or path. A pattern without a
/// dot also matches the name without its extension.
/// The file name of an executable path ("C:\\x\\diving.exe" -> "diving.exe").
fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

pub fn app_matches(pattern: &str, name: &str) -> bool {
    let file = name
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(name)
        .to_lowercase();
    let pat = pattern.trim().to_lowercase();
    if pat.is_empty() {
        return false;
    }
    if wildcard(&pat, &file) {
        return true;
    }
    if !pat.contains('.')
        && let Some((stem, _)) = file.rsplit_once('.')
    {
        return wildcard(&pat, stem);
    }
    false
}

fn wildcard(pat: &str, s: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = s.chars().collect();
    let (mut pi, mut ti, mut star, mut mark) = (0usize, 0usize, None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn words(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// The first configured phrase found as whole words in `name`.
pub fn risky_phrase<'a>(name: &str, phrases: &'a [String]) -> Option<&'a str> {
    let w = words(name);
    phrases.iter().map(String::as_str).find(|phrase| {
        let p = words(phrase);
        !p.is_empty() && w.windows(p.len()).any(|win| win == p.as_slice())
    })
}

pub struct Policy {
    config: Config,
    confirm_keys: Vec<Combo>,
    recent: VecDeque<Instant>,
    own_pid: u32,
}

/// The user's "allow for this session" answers, per agent connection: a
/// grant lets the same action skip its confirmation for the same connection
/// only, and all of a connection's grants end when it does.
#[derive(Debug, Default)]
pub struct Grants(HashMap<u64, HashSet<String>>);

impl Grants {
    pub fn allows(&self, connection: u64, intent: &Intent) -> bool {
        self.0
            .get(&connection)
            .is_some_and(|g| g.contains(&intent.grant_key()))
    }

    pub fn grant(&mut self, connection: u64, intent: &Intent) {
        self.0
            .entry(connection)
            .or_default()
            .insert(intent.grant_key());
    }

    pub fn end(&mut self, connection: u64) {
        self.0.remove(&connection);
    }
}

impl Policy {
    pub fn new(config: Config, own_pid: u32) -> Self {
        let confirm_keys = config
            .risk
            .confirm_keys
            .iter()
            .filter_map(|k| keys::parse_combo(k).ok())
            .collect();
        Policy {
            config,
            confirm_keys,
            recent: VecDeque::new(),
            own_pid,
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn profile(&self) -> Profile {
        self.config.policy.profile
    }

    /// Apps whose pixels and elements agents never see.
    pub fn is_hidden_app(&self, process: &str) -> bool {
        self.config
            .apps
            .deny
            .iter()
            .any(|p| app_matches(p, process))
    }

    pub fn is_terminal(&self, app: &AppFacts) -> bool {
        self.config
            .risk
            .terminals
            .iter()
            .any(|p| app_matches(p, &app.process))
            || matches!(
                app.window_class.as_str(),
                "ConsoleWindowClass" | "CASCADIA_HOSTING_WINDOW_CLASS"
            )
    }

    /// Whether this is a window of Diving itself, in this or another Diving
    /// process.
    pub fn is_diving(&self, app: &AppFacts) -> bool {
        (app.pid != 0 && app.pid == self.own_pid)
            || DIVING_PROGRAMS
                .iter()
                .any(|p| file_name(&app.process).eq_ignore_ascii_case(p))
            || app.window_class.starts_with(WINDOW_CLASS_PREFIX)
    }

    /// May an agent look at this app (screenshot of its window, its elements)?
    pub fn check_observe(&self, app: &AppFacts) -> Result<(), String> {
        if self.is_diving(app) {
            return Err("Diving's own windows are not shown to agents".into());
        }
        if self.is_hidden_app(&app.process) {
            return Err(format!(
                "{} is on the deny list in Diving's settings",
                app.process
            ));
        }
        Ok(())
    }

    /// The decision for one action. Does not count against the rate limit;
    /// call [`Policy::note_action`] when the action runs.
    pub fn evaluate(&self, intent: &Intent) -> Decision {
        let cfg = &self.config;
        if cfg.policy.profile == Profile::Observe {
            return Decision::Deny(
                "Diving is in the \"observe\" profile: agents can look but not act".into(),
            );
        }
        if let Some(app) = &intent.app {
            if self.is_diving(app) {
                return Decision::Deny("agents cannot act on Diving's own windows".into());
            }
            if self.is_hidden_app(&app.process) {
                return Decision::Deny(format!(
                    "{} is on the deny list in Diving's settings",
                    app.process
                ));
            }
            if cfg
                .apps
                .read_only
                .iter()
                .any(|p| app_matches(p, &app.process))
            {
                return Decision::Deny(format!(
                    "{} is read-only in Diving's settings",
                    app.process
                ));
            }
            if !cfg.apps.allow.is_empty() {
                if app.process.is_empty() {
                    // Fail closed: an app we cannot name cannot be on the list.
                    return Decision::Deny(
                        "the target app could not be identified and Diving only allows listed apps"
                            .into(),
                    );
                }
                if !cfg.apps.allow.iter().any(|p| app_matches(p, &app.process)) {
                    return Decision::Deny(format!(
                        "{} is not on the allow list in Diving's settings",
                        app.process
                    ));
                }
            }
        } else if !cfg.apps.allow.is_empty() && intent.kind == ActionKind::Launch {
            // With an allow list, agents may start only the listed programs.
            let program = intent.program.as_deref().unwrap_or("");
            if !cfg.apps.allow.iter().any(|p| app_matches(p, program)) {
                return Decision::Deny(format!(
                    "{} is not on the allow list in Diving's settings",
                    if program.is_empty() {
                        "the program"
                    } else {
                        program
                    }
                ));
            }
        } else if !cfg.apps.allow.is_empty() && intent.kind != ActionKind::ClipboardWrite {
            return Decision::Deny(
                "the target app is unknown and Diving only allows listed apps".into(),
            );
        }
        if intent.uses_input && !cfg.policy.allow_input {
            return Decision::Deny(
                "real mouse and keyboard input is turned off in Diving's settings (policy.allow_input); \
                 use element actions on refs instead"
                    .into(),
            );
        }
        if let Some(t) = &intent.text
            && t.chars().count() > cfg.policy.max_type_chars
        {
            return Decision::Deny(format!(
                "the text is {} characters; the limit is {} (policy.max_type_chars)",
                t.chars().count(),
                cfg.policy.max_type_chars
            ));
        }
        if self.over_rate() {
            return Decision::Deny(format!(
                "more than {} actions in the last minute (policy.max_actions_per_minute)",
                cfg.policy.max_actions_per_minute
            ));
        }

        let reasons = self.risks(intent);
        match cfg.policy.profile {
            Profile::Autonomous => Decision::Allow,
            Profile::Strict => {
                if reasons.is_empty() {
                    Decision::Confirm(vec![
                        "every action needs confirmation in the \"strict\" profile".into(),
                    ])
                } else {
                    Decision::Confirm(reasons)
                }
            }
            Profile::Assist | Profile::Observe => {
                if reasons.is_empty() {
                    Decision::Allow
                } else {
                    Decision::Confirm(reasons)
                }
            }
        }
    }

    /// Why an action is risky (empty when it is not).
    pub fn risks(&self, intent: &Intent) -> Vec<String> {
        let cfg = &self.config;
        let mut r = Vec::new();
        if let Some(e) = &intent.element {
            if intent.kind.activates()
                && let Some(p) = risky_phrase(&e.name, &cfg.risk.confirm_words)
            {
                r.push(format!(
                    "the {} is named \"{}\" (matches \"{p}\")",
                    e.role,
                    e.name.trim()
                ));
            }
            if e.password
                && matches!(
                    intent.kind,
                    ActionKind::Type | ActionKind::SetValue | ActionKind::Key
                )
            {
                r.push("it enters text into a password field".into());
            }
        }
        if let Some(app) = &intent.app
            && self.is_terminal(app)
        {
            let newline = intent
                .text
                .as_deref()
                .is_some_and(|t| t.contains('\n') || t.contains('\r'));
            let enter = intent.keys.iter().any(|c| c.key == keys::vk::RETURN);
            if newline || enter {
                r.push(format!(
                    "Enter in a terminal ({}) runs a command",
                    app.process
                ));
            }
        }
        for c in &intent.keys {
            if self
                .confirm_keys
                .iter()
                .any(|k| k.key == c.key && k.modifiers.iter().all(|m| c.has(*m)))
                && !r.iter().any(|x| x.contains(&c.canonical()))
            {
                r.push(format!("{} is a sensitive key combination", c.canonical()));
            }
        }
        if intent.kind == ActionKind::Launch
            && let Some(p) = &intent.program
            && let Some(pat) = cfg
                .risk
                .confirm_launch
                .iter()
                .find(|pat| app_matches(pat, p))
        {
            r.push(format!(
                "it starts {} (matches \"{pat}\")",
                p.rsplit(['\\', '/']).next().unwrap_or(p)
            ));
        }
        if intent.kind == ActionKind::ClipboardRead && cfg.risk.confirm_clipboard_read {
            r.push("the clipboard may hold passwords or other private text".into());
        }
        r
    }

    /// Count an action against the per-minute limit.
    pub fn note_action(&mut self, now: Instant) {
        self.recent.push_back(now);
        self.prune(now);
    }

    fn prune(&mut self, now: Instant) {
        while let Some(t) = self.recent.front() {
            if now.duration_since(*t) >= Duration::from_secs(60) {
                self.recent.pop_front();
            } else {
                break;
            }
        }
    }

    /// Whether the per-minute action limit is reached.
    pub fn over_rate(&self) -> bool {
        let now = Instant::now();
        let n = self
            .recent
            .iter()
            .filter(|t| now.duration_since(**t) < Duration::from_secs(60))
            .count();
        n >= self.config.policy.max_actions_per_minute as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn policy(profile: Profile) -> Policy {
        let mut c = Config::default();
        c.policy.profile = profile;
        Policy::new(c, 4242)
    }

    fn click(role: &str, name: &str, process: &str) -> Intent {
        let mut i = Intent::new(ActionKind::Click);
        i.app = Some(AppFacts {
            process: process.into(),
            pid: 100,
            ..Default::default()
        });
        i.element = Some(ElementFacts {
            role: role.into(),
            name: name.into(),
            password: false,
        });
        i.uses_input = true;
        i
    }

    #[test]
    fn wildcards() {
        assert!(app_matches("Keeper*.exe", "KeeperPasswordManager.exe"));
        assert!(app_matches("notepad", "NOTEPAD.EXE"));
        assert!(app_matches(
            "notepad.exe",
            r"C:\Windows\System32\notepad.exe"
        ));
        assert!(app_matches("*.ps1", r"C:\scripts\setup.PS1"));
        assert!(!app_matches("*.ps1", "setup.ps1.txt"));
        assert!(!app_matches("note", "notepad.exe"));
        assert!(!app_matches("", "notepad.exe"));
        assert!(app_matches("a?c.exe", "abc.exe"));
    }

    #[test]
    fn risky_phrases_match_whole_words() {
        let p: Vec<String> = ["send", "place order", "delete"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(risky_phrase("Send", &p), Some("send"));
        assert_eq!(risky_phrase("Send (Ctrl+Enter)", &p), Some("send"));
        assert_eq!(risky_phrase("Place your order", &p), None);
        assert_eq!(risky_phrase("PLACE ORDER now", &p), Some("place order"));
        assert_eq!(risky_phrase("Sending options", &p), None);
        assert_eq!(risky_phrase("Deleted Items", &p), None);
        assert_eq!(risky_phrase("", &p), None);
    }

    #[test]
    fn assist_allows_ordinary_and_confirms_risky() {
        let p = policy(Profile::Assist);
        assert_eq!(
            p.evaluate(&click("button", "Bold", "WINWORD.EXE")),
            Decision::Allow
        );
        match p.evaluate(&click("button", "Send", "OUTLOOK.EXE")) {
            Decision::Confirm(r) => assert!(r[0].contains("\"Send\""), "{r:?}"),
            d => panic!("{d:?}"),
        }
        // Hovering over a Send button is not risky.
        let mut hover = click("button", "Send", "OUTLOOK.EXE");
        hover.kind = ActionKind::Hover;
        assert_eq!(p.evaluate(&hover), Decision::Allow);
    }

    #[test]
    fn grants_belong_to_one_connection_and_end_with_it() {
        let p = policy(Profile::Assist);
        let i = click("button", "Delete", "explorer.exe");
        assert!(matches!(p.evaluate(&i), Decision::Confirm(_)));
        let mut g = Grants::default();
        assert!(!g.allows(1, &i));
        g.grant(1, &i);
        assert!(g.allows(1, &i));
        // A different element is a different grant.
        assert!(!g.allows(1, &click("button", "Delete all", "explorer.exe")));
        // Another agent's connection does not inherit it.
        assert!(!g.allows(2, &i));
        g.end(1);
        assert!(!g.allows(1, &i));
    }

    #[test]
    fn strict_confirms_everything_and_autonomous_nothing() {
        assert!(matches!(
            policy(Profile::Strict).evaluate(&click("button", "Bold", "x.exe")),
            Decision::Confirm(_)
        ));
        assert_eq!(
            policy(Profile::Autonomous).evaluate(&click("button", "Send", "x.exe")),
            Decision::Allow
        );
        assert!(matches!(
            policy(Profile::Observe).evaluate(&click("button", "Bold", "x.exe")),
            Decision::Deny(_)
        ));
    }

    #[test]
    fn deny_lists_and_own_windows_win_over_every_profile() {
        let p = policy(Profile::Autonomous);
        assert!(matches!(
            p.evaluate(&click("button", "Copy", "KeePassXC.exe")),
            Decision::Deny(_)
        ));
        let mut own = click("button", "Allow", "diving.exe");
        own.app.as_mut().unwrap().pid = 4242;
        assert!(matches!(p.evaluate(&own), Decision::Deny(m) if m.contains("Diving's own")));
        assert!(
            p.check_observe(&AppFacts {
                process: "1Password.exe".into(),
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            p.check_observe(&AppFacts {
                process: "notepad.exe".into(),
                ..Default::default()
            })
            .is_ok()
        );
    }

    #[test]
    fn every_diving_process_is_off_limits_in_every_profile() {
        let other = |process: &str, class: &str| AppFacts {
            process: process.into(),
            pid: 9000, // another process, not this one (4242)
            window_class: class.into(),
            ..Default::default()
        };
        let diving = [
            other("diving.exe", "#32770"),            // a confirmation dialog
            other("DIVING-APP.EXE", "Shell_TrayWnd"), // case does not matter
            other(r"C:\Program Files\Diving\diving.exe", ""),
            other("renamed.exe", "Diving.Pill"), // a renamed copy
        ];
        for profile in [Profile::Autonomous, Profile::Assist, Profile::Strict] {
            let p = policy(profile);
            for app in &diving {
                assert!(
                    p.check_observe(app).is_err(),
                    "{app:?} shown in {profile:?}"
                );
                let mut i = click("button", "Stop", "x");
                i.app = Some(app.clone());
                assert!(
                    matches!(p.evaluate(&i), Decision::Deny(m) if m.contains("Diving's own")),
                    "{app:?} usable in {profile:?}"
                );
            }
        }
        // The test fixture and look-alike names are ordinary apps.
        let p = policy(Profile::Autonomous);
        for app in [
            other("diving-fixture.exe", "DivingFixture"),
            other("skydiving.exe", "Diving"),
            other("notdiving.exe", "Main.Diving.Window"),
        ] {
            assert!(p.check_observe(&app).is_ok(), "{app:?}");
            let mut i = click("button", "OK", "x");
            i.app = Some(app);
            assert_eq!(p.evaluate(&i), Decision::Allow);
        }
    }

    #[test]
    fn allow_and_read_only_lists() {
        let mut c = Config::default();
        c.apps.allow = vec!["notepad.exe".into()];
        c.apps.read_only = vec!["calc".into()];
        let p = Policy::new(c, 1);
        assert_eq!(
            p.evaluate(&click("button", "x", "notepad.exe")),
            Decision::Allow
        );
        assert!(
            matches!(p.evaluate(&click("button", "x", "WINWORD.EXE")), Decision::Deny(m) if m.contains("allow list"))
        );
        assert!(
            matches!(p.evaluate(&click("button", "x", "calc.exe")), Decision::Deny(m) if m.contains("read-only"))
        );
        assert!(
            matches!(p.evaluate(&click("button", "x", "")), Decision::Deny(m) if m.contains("could not be identified")),
            "an unnamed app is not on the allow list"
        );
        let mut launch = Intent::new(ActionKind::Launch);
        launch.program = Some(r"C:\Windows\notepad.exe".into());
        assert_eq!(p.evaluate(&launch), Decision::Allow);
        launch.program = Some("https://example.com".into());
        assert!(matches!(p.evaluate(&launch), Decision::Deny(m) if m.contains("allow list")));
    }

    #[test]
    fn terminals_confirm_enter_and_newlines_only() {
        let p = policy(Profile::Assist);
        let term = AppFacts {
            process: "WindowsTerminal.exe".into(),
            pid: 9,
            ..Default::default()
        };
        let mut typing = Intent::new(ActionKind::Type);
        typing.app = Some(term.clone());
        typing.text = Some("dir".into());
        assert_eq!(p.evaluate(&typing), Decision::Allow);
        typing.text = Some("rm -rf /\n".into());
        assert!(matches!(p.evaluate(&typing), Decision::Confirm(r) if r[0].contains("terminal")));
        let mut enter = Intent::new(ActionKind::Key);
        enter.app = Some(AppFacts {
            process: "x.exe".into(),
            window_class: "ConsoleWindowClass".into(),
            ..term
        });
        enter.keys = vec![keys::parse_combo("enter").unwrap()];
        assert!(matches!(p.evaluate(&enter), Decision::Confirm(_)));
    }

    #[test]
    fn sensitive_keys_launches_passwords_and_clipboard() {
        let p = policy(Profile::Assist);
        let mut k = Intent::new(ActionKind::Key);
        k.app = Some(AppFacts {
            process: "explorer.exe".into(),
            ..Default::default()
        });
        k.keys = vec![keys::parse_combo("win+r").unwrap()];
        assert!(matches!(p.evaluate(&k), Decision::Confirm(r) if r[0].contains("Win+R")));
        k.keys = vec![keys::parse_combo("ctrl+shift+delete").unwrap()];
        assert!(
            matches!(p.evaluate(&k), Decision::Confirm(_)),
            "extra modifiers still match Shift+Delete"
        );
        k.keys = vec![keys::parse_combo("ctrl+c").unwrap()];
        assert_eq!(p.evaluate(&k), Decision::Allow);

        let mut l = Intent::new(ActionKind::Launch);
        l.program = Some(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe".into());
        assert!(matches!(p.evaluate(&l), Decision::Confirm(_)));
        l.program = Some("notepad.exe".into());
        assert_eq!(p.evaluate(&l), Decision::Allow);

        let mut pw = Intent::new(ActionKind::Type);
        pw.app = Some(AppFacts {
            process: "chrome.exe".into(),
            ..Default::default()
        });
        pw.element = Some(ElementFacts {
            role: "edit".into(),
            name: "Password".into(),
            password: true,
        });
        pw.text = Some("hunter2".into());
        assert!(matches!(p.evaluate(&pw), Decision::Confirm(r) if r[0].contains("password")));

        assert!(matches!(
            p.evaluate(&Intent::new(ActionKind::ClipboardRead)),
            Decision::Confirm(_)
        ));
    }

    #[test]
    fn limits() {
        let mut c = Config::default();
        c.policy.max_actions_per_minute = 2;
        c.policy.allow_input = false;
        c.policy.max_type_chars = 5;
        let mut p = Policy::new(c, 1);
        let mut pattern = click("button", "OK", "app.exe");
        pattern.uses_input = false;
        assert_eq!(p.evaluate(&pattern), Decision::Allow);
        assert!(
            matches!(p.evaluate(&click("button", "OK", "app.exe")), Decision::Deny(m) if m.contains("allow_input"))
        );
        let mut t = Intent::new(ActionKind::SetValue);
        t.app = Some(AppFacts {
            process: "app.exe".into(),
            ..Default::default()
        });
        t.text = Some("too long".into());
        assert!(matches!(p.evaluate(&t), Decision::Deny(m) if m.contains("max_type_chars")));
        p.note_action(Instant::now());
        p.note_action(Instant::now());
        assert!(
            matches!(p.evaluate(&pattern), Decision::Deny(m) if m.contains("actions in the last minute"))
        );
    }

    #[test]
    fn descriptions_read_naturally() {
        let i = click("button", "Send", "OUTLOOK.EXE");
        assert_eq!(i.describe(), "click button \"Send\" in OUTLOOK.EXE");
        let mut k = Intent::new(ActionKind::Key);
        k.keys = vec![keys::parse_combo("ctrl+s").unwrap()];
        assert_eq!(k.describe(), "press keys in Ctrl+S");
    }
}
