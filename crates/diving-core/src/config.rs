//! Configuration: `%APPDATA%\Diving\config.toml` on Windows. Every field has
//! a default, so a missing or partial file works; unknown fields are
//! rejected so a typo cannot silently disable a safety setting.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Profile {
    /// Screenshots and reading only; every action is refused.
    Observe,
    /// Actions run; risky ones need the user's confirmation.
    #[default]
    Assist,
    /// Every action needs the user's confirmation.
    Strict,
    /// No confirmations. Deny rules, the emergency stop and logging still apply.
    Autonomous,
}

impl Profile {
    pub fn as_str(&self) -> &'static str {
        match self {
            Profile::Observe => "observe",
            Profile::Assist => "assist",
            Profile::Strict => "strict",
            Profile::Autonomous => "autonomous",
        }
    }

    pub fn parse(s: &str) -> Option<Profile> {
        match s.trim().to_ascii_lowercase().as_str() {
            "observe" | "read-only" | "readonly" => Some(Profile::Observe),
            "assist" | "default" => Some(Profile::Assist),
            "strict" => Some(Profile::Strict),
            "autonomous" | "auto" => Some(Profile::Autonomous),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PolicyConfig {
    pub profile: Profile,
    /// Validate, show and log actions without performing them.
    pub dry_run: bool,
    /// Allow real mouse and keyboard input. When false, only accessibility
    /// actions (which never move the user's pointer) are allowed.
    pub allow_input: bool,
    /// Seconds a confirmation waits before it counts as "deny".
    pub confirm_timeout_secs: u64,
    pub max_actions_per_minute: u32,
    /// Longest text one `type` call may enter.
    pub max_type_chars: usize,
}

impl Default for PolicyConfig {
    fn default() -> Self {
        Self {
            profile: Profile::Assist,
            dry_run: false,
            allow_input: true,
            confirm_timeout_secs: 60,
            max_actions_per_minute: 120,
            max_type_chars: 10_000,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppRules {
    /// Never seen (masked in screenshots, never read) and never touched.
    pub deny: Vec<String>,
    /// Visible to agents but never acted on.
    pub read_only: Vec<String>,
    /// When non-empty, agents may act only in these apps.
    pub allow: Vec<String>,
}

pub const DEFAULT_DENY_APPS: &[&str] = &[
    // Password managers.
    "1Password.exe",
    "KeePass.exe",
    "KeePassXC.exe",
    "Bitwarden.exe",
    "Dashlane.exe",
    "Enpass.exe",
    "NordPass.exe",
    "Proton Pass.exe",
    "RoboForm.exe",
    "Keeper*.exe",
    // Windows sign-in, credential and security screens.
    "CredentialUIBroker.exe",
    "consent.exe",
    "LogonUI.exe",
    "LockApp.exe",
    "SecHealthUI.exe",
];

impl Default for AppRules {
    fn default() -> Self {
        Self {
            deny: DEFAULT_DENY_APPS.iter().map(|s| s.to_string()).collect(),
            read_only: vec![],
            allow: vec![],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RiskRules {
    /// Clicking or invoking an element whose name contains one of these
    /// words (whole words, any case) needs confirmation in "assist".
    pub confirm_words: Vec<String>,
    /// Key combinations that need confirmation.
    pub confirm_keys: Vec<String>,
    /// Programs whose launch needs confirmation.
    pub confirm_launch: Vec<String>,
    /// Apps where Enter or a typed newline runs a command.
    pub terminals: Vec<String>,
    /// Reading the clipboard needs confirmation (it often holds secrets).
    pub confirm_clipboard_read: bool,
}

impl Default for RiskRules {
    fn default() -> Self {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect();
        Self {
            confirm_words: s(&[
                "send",
                "delete",
                "remove",
                "erase",
                "wipe",
                "format",
                "uninstall",
                "pay",
                "purchase",
                "buy",
                "checkout",
                "place order",
                "transfer",
                "withdraw",
                "donate",
                "submit",
                "publish",
                "post",
                "sign out",
                "log out",
                "shut down",
                "restart",
                "factory reset",
                "empty recycle bin",
                "discard",
                "overwrite",
                "deploy",
            ]),
            confirm_keys: s(&["shift+delete", "win+r", "win+x", "ctrl+shift+esc"]),
            confirm_launch: s(&[
                "cmd.exe",
                "powershell.exe",
                "pwsh.exe",
                "wt.exe",
                "WindowsTerminal.exe",
                "wsl.exe",
                "bash.exe",
                "wscript.exe",
                "cscript.exe",
                "mshta.exe",
                "regedit.exe",
                "reg.exe",
                "rundll32.exe",
                "regsvr32.exe",
                "msiexec.exe",
                "certutil.exe",
                "bitsadmin.exe",
                "schtasks.exe",
                "sc.exe",
                "netsh.exe",
                "diskpart.exe",
                "bcdedit.exe",
                "wmic.exe",
                "*.bat",
                "*.cmd",
                "*.ps1",
                "*.vbs",
                "*.js",
                "*.hta",
                "*.msi",
                "*.reg",
            ]),
            terminals: s(&[
                "cmd.exe",
                "powershell.exe",
                "pwsh.exe",
                "WindowsTerminal.exe",
                "OpenConsole.exe",
                "conhost.exe",
                "wsl.exe",
                "bash.exe",
                "mintty.exe",
                "alacritty.exe",
                "wezterm-gui.exe",
                "putty.exe",
                "ConEmu64.exe",
                "Tabby.exe",
            ]),
            confirm_clipboard_read: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PrivacyConfig {
    /// Black out password fields in screenshots.
    pub mask_passwords: bool,
    /// Write typed text to the audit log (never for password fields).
    pub log_typed_text: bool,
    /// Save a masked screenshot of the desktop after each action that was
    /// let through, in `logs/session-<id>/`, linked from the report.
    pub record_screenshots: bool,
    pub log_retention_days: u32,
}

impl Default for PrivacyConfig {
    fn default() -> Self {
        Self {
            mask_passwords: true,
            log_typed_text: true,
            record_screenshots: false,
            log_retention_days: 14,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StopConfig {
    /// Pressing Esc twice within 0.7 s stops every agent.
    pub double_escape: bool,
    /// A global hotkey that stops every agent ("" to disable).
    pub hotkey: String,
    /// Physical mouse or keyboard input aborts injected input in progress.
    pub pause_on_user_input: bool,
    /// How long the user must be idle before injected input resumes.
    pub user_idle_ms: u64,
}

impl Default for StopConfig {
    fn default() -> Self {
        Self {
            double_escape: true,
            hotkey: "ctrl+alt+end".into(),
            pause_on_user_input: true,
            user_idle_ms: 1500,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InputConfig {
    /// Pause between typed characters (some apps drop characters typed faster).
    pub type_delay_ms: u64,
    /// Wait after each action before reporting its result.
    pub settle_ms: u64,
    /// While the user is using the mouse or keyboard, an action waits this
    /// long for them to pause before it gives up.
    pub idle_wait_ms: u64,
}

impl Default for InputConfig {
    fn default() -> Self {
        Self {
            type_delay_ms: 5,
            settle_ms: 150,
            idle_wait_ms: 2000,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiConfig {
    /// Show the "agent is active" bar with its Stop button.
    pub show_overlay: bool,
    /// Outline the target for this long before acting (0 to disable).
    pub highlight_ms: u64,
    pub tray_icon: bool,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            show_overlay: true,
            highlight_ms: 200,
            tray_icon: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScreenshotConfig {
    /// Longest edge of screenshots sent to agents, in pixels.
    pub max_edge: u32,
    /// Largest screenshot area in megapixels (vision models downscale
    /// larger images themselves, wasting the detail).
    pub max_megapixels: f64,
    pub format: crate::image::Format,
    pub jpeg_quality: u8,
}

impl Default for ScreenshotConfig {
    fn default() -> Self {
        Self {
            max_edge: 1568,
            max_megapixels: 1.15,
            format: crate::image::Format::Png,
            jpeg_quality: 80,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HttpConfig {
    /// Loopback address and port for `diving serve`.
    pub bind: String,
    /// Browser origins allowed to call the server (none by default).
    pub allowed_origins: Vec<String>,
}

impl Default for HttpConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:8766".into(),
            allowed_origins: vec![],
        }
    }
}

/// The model service the built-in agent (`diving run`) talks to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    /// Anthropic's Messages API (Claude).
    #[default]
    Anthropic,
    /// A service with OpenAI's Chat Completions API: OpenAI itself, or a
    /// model server such as Ollama.
    Openai,
}

impl Provider {
    pub fn as_str(&self) -> &'static str {
        match self {
            Provider::Anthropic => "anthropic",
            Provider::Openai => "openai",
        }
    }
}

/// How much an Anthropic model thinks before it answers (the API's
/// `output_config.effort`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl Effort {
    pub fn as_str(&self) -> &'static str {
        match self {
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
            Effort::Xhigh => "xhigh",
            Effort::Max => "max",
        }
    }
}

/// The built-in agent. Settings left out take the provider's defaults,
/// which `diving run` fills in (the defaults differ by provider).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentConfig {
    pub provider: Provider,
    pub model: Option<String>,
    pub base_url: Option<String>,
    /// The environment variable that holds the API key.
    pub api_key_env: Option<String>,
    /// Most model turns in one run.
    pub max_steps: u32,
    /// Longest reply per turn, in tokens (thinking included).
    pub max_tokens: Option<u32>,
    pub effort: Option<Effort>,
    pub refusal_fallback: Option<bool>,
    /// Longest wait for one answer from the service.
    pub timeout_secs: u64,
    /// Retries of a request that failed in a way that may pass.
    pub max_retries: u32,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            provider: Provider::Anthropic,
            model: None,
            base_url: None,
            api_key_env: None,
            max_steps: 50,
            max_tokens: None,
            effort: None,
            refusal_fallback: None,
            timeout_secs: 600,
            max_retries: 2,
        }
    }
}

impl AgentConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=1000).contains(&self.max_steps) {
            return Err("agent.max_steps must be between 1 and 1000".into());
        }
        if let Some(t) = self.max_tokens
            && !(1..=1_000_000).contains(&t)
        {
            return Err("agent.max_tokens must be between 1 and 1000000".into());
        }
        if !(10..=3600).contains(&self.timeout_secs) {
            return Err("agent.timeout_secs must be between 10 and 3600".into());
        }
        if self.max_retries > 10 {
            return Err("agent.max_retries must be at most 10".into());
        }
        if let Some(m) = &self.model
            && (m.trim().is_empty() || m.chars().count() > 200 || m.chars().any(char::is_control))
        {
            return Err(
                "agent.model must be a model name (leave the line out for the default)".into(),
            );
        }
        if let Some(url) = &self.base_url {
            check_base_url(url)?;
        }
        if let Some(var) = &self.api_key_env
            && (var.is_empty()
                || var.len() > 100
                || !var.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        {
            return Err(format!(
                "agent.api_key_env '{var}' is not an environment variable name (letters, digits and _)"
            ));
        }
        if self.provider != Provider::Anthropic {
            if self.effort.is_some() {
                return Err("agent.effort applies to provider = \"anthropic\" only".into());
            }
            if self.refusal_fallback.is_some() {
                return Err(
                    "agent.refusal_fallback applies to provider = \"anthropic\" only".into(),
                );
            }
        }
        Ok(())
    }
}

/// An http:// or https:// address with a host, and nothing that could hide
/// where requests go (user names, passwords, fragments, white space).
fn check_base_url(url: &str) -> Result<(), String> {
    let bad = |why: &str| Err(format!("agent.base_url '{url}' {why}"));
    let rest = if let Some(r) = url.strip_prefix("https://") {
        r
    } else if let Some(r) = url.strip_prefix("http://") {
        r
    } else {
        return bad("must start with https:// (or http:// for a server on this computer)");
    };
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) || url.contains('#') {
        return bad("must not contain spaces or #");
    }
    let host = rest.split(['/', '?']).next().unwrap_or("");
    if host.is_empty() {
        return bad("has no host name");
    }
    if host.contains('@') {
        return bad("must not contain a user name or password (give the key in api_key_env)");
    }
    Ok(())
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub policy: PolicyConfig,
    pub apps: AppRules,
    pub risk: RiskRules,
    pub privacy: PrivacyConfig,
    pub stop: StopConfig,
    pub input: InputConfig,
    pub ui: UiConfig,
    pub screenshot: ScreenshotConfig,
    pub http: HttpConfig,
    pub agent: AgentConfig,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{path}: {message}")]
    Parse { path: PathBuf, message: String },
    #[error("{path}: {message}")]
    Invalid { path: PathBuf, message: String },
}

impl Config {
    pub fn from_toml(text: &str, path: &Path) -> Result<Config, ConfigError> {
        let c: Config = toml::from_str(text).map_err(|e| ConfigError::Parse {
            path: path.into(),
            message: e.to_string(),
        })?;
        c.validate().map_err(|message| ConfigError::Invalid {
            path: path.into(),
            message,
        })?;
        Ok(c)
    }

    /// Load the file, or the defaults when it does not exist.
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        match std::fs::read_to_string(path) {
            Ok(text) => Config::from_toml(&text, path),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(source) => Err(ConfigError::Read {
                path: path.into(),
                source,
            }),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        // A question takes a second in front before it can be answered
        // (diving-windows `ARM_DELAY`): a shorter wait could only deny.
        if !(5..=3600).contains(&self.policy.confirm_timeout_secs) {
            return Err("policy.confirm_timeout_secs must be between 5 and 3600".into());
        }
        if self.policy.max_actions_per_minute == 0 {
            return Err("policy.max_actions_per_minute must be at least 1".into());
        }
        if self.input.type_delay_ms > 1000
            || self.input.settle_ms > 5000
            || self.input.idle_wait_ms > 60_000
        {
            return Err(
                "input: type_delay_ms must be at most 1000, settle_ms at most 5000, idle_wait_ms at most 60000"
                    .into(),
            );
        }
        if self.screenshot.max_edge < 200 || self.screenshot.max_edge > 8192 {
            return Err("screenshot.max_edge must be between 200 and 8192".into());
        }
        if !(0.05..=40.0).contains(&self.screenshot.max_megapixels) {
            return Err("screenshot.max_megapixels must be between 0.05 and 40".into());
        }
        if self.screenshot.jpeg_quality == 0 || self.screenshot.jpeg_quality > 100 {
            return Err("screenshot.jpeg_quality must be between 1 and 100".into());
        }
        for k in &self.risk.confirm_keys {
            crate::keys::parse_combo(k).map_err(|e| format!("risk.confirm_keys: {e}"))?;
        }
        if !self.stop.hotkey.trim().is_empty() {
            let c = crate::keys::parse_combo(&self.stop.hotkey)
                .map_err(|e| format!("stop.hotkey: {e}"))?;
            if c.modifiers.is_empty() {
                return Err(
                    "stop.hotkey needs at least one modifier (Ctrl, Alt, Shift or Win)".into(),
                );
            }
        }
        let bind: std::net::SocketAddr = self
            .http
            .bind
            .parse()
            .map_err(|_| format!("http.bind '{}' is not an address:port", self.http.bind))?;
        if !bind.ip().is_loopback() {
            return Err(format!(
                "http.bind must be a loopback address (127.0.0.1 or [::1]); '{}' would expose desktop control to the network",
                self.http.bind
            ));
        }
        self.agent.validate()
    }
}

/// Where Diving keeps its files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    /// Directory of config.toml (roaming on Windows).
    pub config_dir: PathBuf,
    /// Directory of logs and runtime files (local on Windows).
    pub data_dir: PathBuf,
}

impl Paths {
    /// From the environment: APPDATA and LOCALAPPDATA on Windows, the XDG
    /// directories elsewhere. `DIVING_HOME` overrides both (tests, portable use).
    pub fn from_env(get: &dyn Fn(&str) -> Option<String>) -> Paths {
        if let Some(home) = get("DIVING_HOME").filter(|s| !s.is_empty()) {
            let h = PathBuf::from(home);
            return Paths {
                config_dir: h.clone(),
                data_dir: h,
            };
        }
        if cfg!(windows) {
            let roaming = get("APPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            let local = get("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| roaming.clone());
            return Paths {
                config_dir: roaming.join("Diving"),
                data_dir: local.join("Diving"),
            };
        }
        let home = get("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let config = get("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        let data = get("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share"));
        Paths {
            config_dir: config.join("diving"),
            data_dir: data.join("diving"),
        }
    }

    pub fn current() -> Paths {
        Paths::from_env(&|k| std::env::var(k).ok())
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    /// The settings the user last accepted, sealed (see [`crate::guard`]).
    pub fn accepted_file(&self) -> PathBuf {
        self.data_dir.join("accepted-settings.bin")
    }
}

/// The commented file written on first run. Kept in sync with the defaults
/// by a test.
pub const DEFAULT_CONFIG_TOML: &str = r#"# Diving configuration.
# Changes apply to agents that connect after you save this file (restart your
# AI app to apply them to an agent that is already connected).
# Reference: https://github.com/jardani1x/diving/blob/main/docs/CONFIGURATION.md

[policy]
# observe    = agents can only look (screenshots, reading)
# assist     = agents act; risky actions ask you first (recommended)
# strict     = every action asks you first
# autonomous = no questions; deny rules, the stop key and logging still apply
profile = "assist"
# Show and log what agents would do, without doing it.
dry_run = false
# Allow real mouse and keyboard input. false = accessibility actions only,
# which never move your pointer (some apps then cannot be operated).
allow_input = true
# Seconds a confirmation waits for you before it counts as "deny" (5 to 3600).
confirm_timeout_secs = 60
max_actions_per_minute = 120
max_type_chars = 10000

[apps]
# Program names (or patterns like "Keeper*.exe"). Agents never see these
# apps (they are blacked out in screenshots) and never act in them.
deny = [
  "1Password.exe", "KeePass.exe", "KeePassXC.exe", "Bitwarden.exe", "Dashlane.exe",
  "Enpass.exe", "NordPass.exe", "Proton Pass.exe", "RoboForm.exe", "Keeper*.exe",
  "CredentialUIBroker.exe", "consent.exe", "LogonUI.exe", "LockApp.exe", "SecHealthUI.exe",
]
# Agents may look at these apps but not act in them.
read_only = []
# If not empty, agents may act ONLY in these apps.
allow = []

[risk]
# In "assist", clicking an element whose name contains one of these words
# asks you first.
confirm_words = [
  "send", "delete", "remove", "erase", "wipe", "format", "uninstall", "pay",
  "purchase", "buy", "checkout", "place order", "transfer", "withdraw", "donate",
  "submit", "publish", "post", "sign out", "log out", "shut down", "restart",
  "factory reset", "empty recycle bin", "discard", "overwrite", "deploy",
]
confirm_keys = ["shift+delete", "win+r", "win+x", "ctrl+shift+esc"]
# Starting these programs or files asks you first.
confirm_launch = [
  "cmd.exe", "powershell.exe", "pwsh.exe", "wt.exe", "WindowsTerminal.exe", "wsl.exe",
  "bash.exe", "wscript.exe", "cscript.exe", "mshta.exe", "regedit.exe", "reg.exe",
  "rundll32.exe", "regsvr32.exe", "msiexec.exe", "certutil.exe", "bitsadmin.exe",
  "schtasks.exe", "sc.exe", "netsh.exe", "diskpart.exe", "bcdedit.exe", "wmic.exe",
  "*.bat", "*.cmd", "*.ps1", "*.vbs", "*.js", "*.hta", "*.msi", "*.reg",
]
# In these apps, pressing Enter or typing a line break runs a command, so it
# asks you first.
terminals = [
  "cmd.exe", "powershell.exe", "pwsh.exe", "WindowsTerminal.exe", "OpenConsole.exe",
  "conhost.exe", "wsl.exe", "bash.exe", "mintty.exe", "alacritty.exe",
  "wezterm-gui.exe", "putty.exe", "ConEmu64.exe", "Tabby.exe",
]
confirm_clipboard_read = true

[privacy]
mask_passwords = true
# Keep typed text in the audit log (never text typed into password fields).
log_typed_text = true
# Save a screenshot of the desktop after each action that was let through,
# masked like any screenshot, in a folder next to the audit log
# (`diving report` links them). Off by default: it costs a capture per action.
record_screenshots = false
log_retention_days = 14

[stop]
# Press Esc twice quickly to stop every agent.
double_escape = true
# Global stop hotkey ("" to turn off).
hotkey = "ctrl+alt+end"
# When you use the mouse or keyboard, the agent's typing and clicking stops.
pause_on_user_input = true
user_idle_ms = 1500

[input]
# Pause between typed characters (some apps drop characters typed faster).
type_delay_ms = 5
# Wait after each action before reporting its result.
settle_ms = 150
# While you use the mouse or keyboard, an action waits this long for you to
# pause before it gives up.
idle_wait_ms = 2000

[ui]
show_overlay = true
highlight_ms = 200
tray_icon = true

[screenshot]
# Size of the screenshots agents get. A model service shrinks images that
# are larger than its model takes, and the positions the model then clicks
# no longer match the screen. These defaults fit every Claude model.
max_edge = 1568
max_megapixels = 1.15
format = "png"
jpeg_quality = 80

[http]
# Used by `diving serve` (MCP over HTTP). Loopback addresses only.
bind = "127.0.0.1:8766"
allowed_origins = []

[agent]
# The built-in agent: `diving run "task"`.
# anthropic = Claude, through Anthropic's API
# openai    = a service with OpenAI's Chat Completions API: OpenAI, or a
#             model server such as Ollama (base_url = "http://localhost:11434/v1")
provider = "anthropic"
# Lines left commented out take the provider's default.
# The model: claude-opus-5-5 for anthropic. Required for openai.
# model = "claude-opus-5-5"
# The service's address: https://api.anthropic.com or https://api.openai.com/v1.
# base_url = "https://api.anthropic.com"
# Where the API key comes from: this environment variable (ANTHROPIC_API_KEY
# or OPENAI_API_KEY), else the key saved with `diving config set-key`.
# api_key_env = "ANTHROPIC_API_KEY"
# Most model turns in one run (one turn can call several tools).
max_steps = 50
# Longest reply per turn in tokens, thinking included: 16000 for anthropic;
# for openai, the server's own limit (sent as max_completion_tokens).
# max_tokens = 16000
# anthropic only: how hard the model thinks: low, medium, high, xhigh or max.
# Left out, the model's own default (medium for claude-opus-5-5).
# effort = "medium"
# anthropic only: when Claude's safeguards decline a turn, the API runs it
# again on another Claude model. On by default with the default model and
# address; turn it on for another model only if that model supports it.
# refusal_fallback = true
# Seconds to wait for one answer, and retries of a request that may pass
# when sent again (rate limits, overloaded or unreachable service).
timeout_secs = 600
max_retries = 2
"#;

#[cfg(test)]
mod tests {
    use super::*;

    /// docs/CONFIGURATION.md, which the template links to, names every
    /// section and setting in it (commented-out ones too).
    #[test]
    fn the_reference_documents_every_setting() {
        let doc = include_str!("../../../docs/CONFIGURATION.md");
        let mut missing = Vec::new();
        let mut checked = 0;
        for line in DEFAULT_CONFIG_TOML.lines() {
            let line = line.trim_start_matches("# ");
            if let Some(section) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                if !doc.contains(&format!("## `[{section}]`")) {
                    missing.push(format!("[{section}]"));
                }
            } else if let Some((key, _)) = line.split_once(" = ")
                && !key.is_empty()
                && key.chars().all(|c| c.is_ascii_lowercase() || c == '_')
            {
                checked += 1;
                if !doc.contains(&format!("`{key}`")) {
                    missing.push(key.to_string());
                }
            }
        }
        assert!(
            missing.is_empty(),
            "not in docs/CONFIGURATION.md: {missing:?}"
        );
        assert!(
            checked >= 45,
            "only {checked} settings found in the template"
        );
    }

    #[test]
    fn default_file_matches_default_config() {
        let parsed = Config::from_toml(DEFAULT_CONFIG_TOML, Path::new("config.toml")).unwrap();
        assert_eq!(parsed, Config::default());
    }

    #[test]
    fn partial_file_keeps_defaults() {
        let c = Config::from_toml("[policy]\nprofile = \"strict\"\n", Path::new("c.toml")).unwrap();
        assert_eq!(c.policy.profile, Profile::Strict);
        assert!(c.policy.allow_input);
        assert_eq!(c.apps, AppRules::default());
    }

    #[test]
    fn typos_and_bad_values_are_rejected() {
        let typo = Config::from_toml("[policy]\nprofle = \"strict\"\n", Path::new("c.toml"));
        assert!(matches!(typo, Err(ConfigError::Parse { .. })));
        let exposed = Config::from_toml("[http]\nbind = \"0.0.0.0:8766\"\n", Path::new("c.toml"));
        assert!(exposed.unwrap_err().to_string().contains("loopback"));
        let hotkey = Config::from_toml("[stop]\nhotkey = \"x\"\n", Path::new("c.toml"));
        assert!(hotkey.unwrap_err().to_string().contains("modifier"));
        let key = Config::from_toml(
            "[risk]\nconfirm_keys = [\"ctrl+bogus\"]\n",
            Path::new("c.toml"),
        );
        assert!(key.is_err());
        let off = Config::from_toml("[stop]\nhotkey = \"\"\n", Path::new("c.toml"));
        assert!(off.is_ok(), "an empty hotkey turns it off");
        // Too short to answer: the question needs a second in front first.
        for secs in [0, 4, 3601] {
            let t = Config::from_toml(
                &format!("[policy]\nconfirm_timeout_secs = {secs}\n"),
                Path::new("c.toml"),
            );
            assert!(
                t.unwrap_err().to_string().contains("between 5 and 3600"),
                "{secs}"
            );
        }
        let five = Config::from_toml("[policy]\nconfirm_timeout_secs = 5\n", Path::new("c.toml"));
        assert!(five.is_ok());
    }

    #[test]
    fn agent_settings_are_checked() {
        let ok = |t: &str| Config::from_toml(t, Path::new("c.toml")).map(|c| c.agent);
        let err = |t: &str| ok(t).unwrap_err().to_string();
        let a = ok("[agent]\nprovider = \"openai\"\nmodel = \"qwen3-vl\"\nbase_url = \"http://localhost:11434/v1\"\n").unwrap();
        assert_eq!(a.provider, Provider::Openai);
        assert_eq!(a.model.as_deref(), Some("qwen3-vl"));
        let e = ok("[agent]\neffort = \"xhigh\"\nrefusal_fallback = false\n").unwrap();
        assert_eq!(e.effort, Some(Effort::Xhigh));
        assert!(err("[agent]\neffort = \"extreme\"\n").contains("unknown variant"));
        assert!(
            err("[agent]\nprovider = \"openai\"\neffort = \"low\"\n").contains("anthropic\" only")
        );
        assert!(err("[agent]\nmax_steps = 0\n").contains("max_steps"));
        assert!(err("[agent]\nmodel = \" \"\n").contains("agent.model"));
        assert!(err("[agent]\napi_key_env = \"MY-KEY\"\n").contains("api_key_env"));
        for (url, why) in [
            ("ftp://example.com", "must start with"),
            ("https://", "no host"),
            ("https://user:pw@example.com", "user name"),
            ("https://example.com/v1 x", "spaces"),
        ] {
            let e = err(&format!("[agent]\nbase_url = \"{url}\"\n"));
            assert!(e.contains(why), "{url}: {e}");
        }
        assert!(ok("[agent]\nbase_url = \"https://gateway.example.com/anthropic\"\n").is_ok());
    }

    #[test]
    fn missing_file_is_defaults() {
        let c = Config::load(Path::new("/definitely/not/here/config.toml")).unwrap();
        assert_eq!(c, Config::default());
    }

    #[test]
    fn profiles_parse() {
        assert_eq!(Profile::parse("Autonomous"), Some(Profile::Autonomous));
        assert_eq!(Profile::parse("read-only"), Some(Profile::Observe));
        assert_eq!(Profile::parse("yolo"), None);
    }

    #[test]
    fn paths_follow_the_environment() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(a, _)| *a == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        let p = Paths::from_env(&env(&[("DIVING_HOME", "/tmp/dv")]));
        assert_eq!(p.config_file(), PathBuf::from("/tmp/dv/config.toml"));
        assert_eq!(p.logs_dir(), PathBuf::from("/tmp/dv/logs"));
        if !cfg!(windows) {
            let p = Paths::from_env(&env(&[("HOME", "/home/u")]));
            assert_eq!(p.config_dir, PathBuf::from("/home/u/.config/diving"));
        }
    }
}
