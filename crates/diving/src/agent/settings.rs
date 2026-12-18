//! What `diving run` talks to: the `[agent]` settings with the command's
//! flags applied, the provider's defaults filled in, and the API key found.
//!
//! A key goes only where it belongs. `ANTHROPIC_API_KEY` and
//! `OPENAI_API_KEY` are sent only to their provider's own address; a key
//! saved with `diving config set-key` only to the host it was saved for;
//! any other address gets a key only from the variable that
//! `agent.api_key_env` names.

use std::fmt;
use std::net::IpAddr;
use std::time::Duration;

use diving_core::config::{AgentConfig, Effort, Provider};
use reqwest::Url;

pub const ANTHROPIC_URL: &str = "https://api.anthropic.com";
pub const OPENAI_URL: &str = "https://api.openai.com/v1";
/// The model `diving run` uses with Anthropic unless told otherwise.
pub const ANTHROPIC_MODEL: &str = "claude-opus-5-5";
/// Longest reply per turn with Anthropic, thinking included.
pub const ANTHROPIC_MAX_TOKENS: u32 = 16_000;
/// The most a key can be: Credential Manager holds 1280 UTF-16 units.
const MAX_KEY_CHARS: usize = 1280;

/// The command line's changes to the `[agent]` settings.
#[derive(Clone, Debug, Default)]
pub struct Overrides {
    pub provider: Option<Provider>,
    pub model: Option<String>,
    pub base_url: Option<String>,
    pub max_steps: Option<u32>,
}

impl Overrides {
    /// Apply to `agent`. Another provider than the file's drops the file's
    /// settings that belong to its provider (model, address, key variable,
    /// effort, refusal fallback): they would be wrong for the new one.
    pub fn apply(&self, agent: &mut AgentConfig) {
        if let Some(p) = self.provider
            && p != agent.provider
        {
            agent.provider = p;
            agent.model = None;
            agent.base_url = None;
            agent.api_key_env = None;
            agent.effort = None;
            agent.refusal_fallback = None;
        }
        if let Some(m) = &self.model {
            agent.model = Some(m.clone());
        }
        if let Some(u) = &self.base_url {
            agent.base_url = Some(u.clone());
        }
        if let Some(n) = self.max_steps {
            agent.max_steps = n;
        }
    }
}

/// A model service: which API, at which address.
#[derive(Clone, Debug, PartialEq)]
pub struct Service {
    pub provider: Provider,
    /// The address without a trailing slash (and, for Anthropic, without
    /// /v1, which the requests' own path adds).
    pub base: Url,
    /// Whether this is the provider's own address.
    pub is_default: bool,
}

impl Service {
    /// The service of valid `[agent]` settings.
    pub fn of(agent: &AgentConfig) -> Result<Service, String> {
        let default = match agent.provider {
            Provider::Anthropic => ANTHROPIC_URL,
            Provider::Openai => OPENAI_URL,
        };
        let base = normalize(agent.provider, agent.base_url.as_deref().unwrap_or(default))?;
        let is_default = base == normalize(agent.provider, default)?;
        Ok(Service {
            provider: agent.provider,
            base,
            is_default,
        })
    }

    /// Where the requests go.
    pub fn endpoint(&self) -> Url {
        let tail = match self.provider {
            Provider::Anthropic => "/v1/messages",
            Provider::Openai => "/chat/completions",
        };
        let mut url = self.base.clone();
        url.set_path(&format!("{}{tail}", self.base.path().trim_end_matches('/')));
        url
    }

    /// The host, with its port when it is not the usual one.
    pub fn host(&self) -> String {
        let host = self.base.host_str().unwrap_or_default();
        match self.base.port() {
            Some(p) => format!("{host}:{p}"),
            None => host.to_string(),
        }
    }

    /// Whether the service runs on this computer.
    pub fn is_loopback(&self) -> bool {
        let host = self.base.host_str().unwrap_or_default();
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        bare.eq_ignore_ascii_case("localhost")
            || bare.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
    }

    pub fn is_encrypted(&self) -> bool {
        self.base.scheme() == "https"
    }

    /// The variable that usually holds the provider's key.
    pub fn usual_variable(&self) -> &'static str {
        match self.provider {
            Provider::Anthropic => "ANTHROPIC_API_KEY",
            Provider::Openai => "OPENAI_API_KEY",
        }
    }

    /// The Credential Manager entry of the key saved for this service.
    pub fn key_target(&self) -> String {
        format!("Diving/{}", self.host())
    }

    /// The `diving config set-key` command for this service.
    pub fn set_key_command(&self) -> String {
        let mut cmd = String::from("diving config set-key");
        if self.provider != Provider::Anthropic {
            cmd.push_str(" --provider ");
            cmd.push_str(self.provider.as_str());
        }
        if !self.is_default {
            cmd.push_str(" --base-url ");
            cmd.push_str(self.base.as_str().trim_end_matches('/'));
        }
        cmd
    }
}

fn normalize(provider: Provider, url: &str) -> Result<Url, String> {
    let mut parsed =
        Url::parse(url).map_err(|e| format!("agent.base_url '{url}' is not an address ({e})"))?;
    let mut path = parsed.path().trim_end_matches('/');
    if provider == Provider::Anthropic {
        path = path.strip_suffix("/v1").unwrap_or(path);
    }
    let path = path.to_string();
    parsed.set_path(&path);
    Ok(parsed)
}

/// An API key. Never shown: `{:?}` prints only where it came from.
#[derive(Clone, PartialEq)]
pub struct Key {
    value: String,
    /// Where it came from, for messages.
    pub source: String,
}

impl Key {
    pub fn value(&self) -> &str {
        &self.value
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Key(from {})", self.source)
    }
}

/// A key's text, trimmed, if it can be one: visible ASCII only, so it
/// cannot break the request it goes in. `what` names it for messages
/// ("the key in ANTHROPIC_API_KEY"); the key itself is never in them.
pub fn check_key(value: &str, what: &str) -> Result<String, String> {
    let v = value.trim();
    if v.is_empty() {
        return Err(format!("{what} is empty"));
    }
    if v.chars().count() > MAX_KEY_CHARS {
        return Err(format!("{what} is too long to be an API key"));
    }
    if !v.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(format!(
            "{what} has spaces or characters an API key cannot have"
        ));
    }
    Ok(v.to_string())
}

/// The key for `service`: from the variable `api_key_env` names; else, at
/// the provider's own address, from its usual variable; else the key saved
/// for the service's host. `None` when there is none and the service may
/// need none (an address of the user's own); an error at a provider's own
/// address, which always needs one.
pub fn find_key(
    service: &Service,
    api_key_env: Option<&str>,
    env: &dyn Fn(&str) -> Option<String>,
    saved: &dyn Fn(&str) -> Result<Option<String>, String>,
) -> Result<Option<Key>, String> {
    let from_env = |var: &str| env(var).filter(|v| !v.trim().is_empty());
    if let Some(var) = api_key_env {
        let Some(v) = from_env(var) else {
            return Err(format!(
                "agent.api_key_env is {var}, but {var} is not set: set it, or take the \
                 api_key_env line out to use the key saved with `{}`",
                service.set_key_command()
            ));
        };
        return Ok(Some(Key {
            value: check_key(&v, &format!("the key in {var}"))?,
            source: var.to_string(),
        }));
    }
    if service.is_default {
        let var = service.usual_variable();
        if let Some(v) = from_env(var) {
            return Ok(Some(Key {
                value: check_key(&v, &format!("the key in {var}"))?,
                source: var.to_string(),
            }));
        }
    }
    let host = service.host();
    let stored = saved(&service.key_target())
        .map_err(|e| format!("cannot read the key saved for {host}: {e}"))?;
    match stored {
        Some(v) => {
            let what = format!("the key saved for {host}");
            Ok(Some(Key {
                value: check_key(&v, &what)?,
                source: format!("{what} (`{}`)", service.set_key_command()),
            }))
        }
        None if service.is_default => Err(missing_key(service)),
        None => Ok(None),
    }
}

fn missing_key(service: &Service) -> String {
    let var = service.usual_variable();
    if cfg!(windows) {
        format!(
            "no API key for {}: set {var}, or save a key with `{}`",
            service.host(),
            service.set_key_command()
        )
    } else {
        format!("no API key for {}: set {var}", service.host())
    }
}

/// Everything `diving run` needs to know about the service.
#[derive(Debug)]
pub struct Settings {
    pub service: Service,
    pub model: String,
    pub key: Option<Key>,
    pub max_steps: u32,
    pub max_tokens: Option<u32>,
    pub effort: Option<Effort>,
    /// Ask Anthropic to run a declined turn again on another model.
    pub refusal_fallback: bool,
    pub timeout: Duration,
    pub max_retries: u32,
}

impl Settings {
    /// From valid `[agent]` settings: `env` reads environment variables,
    /// `saved` the keys saved with `diving config set-key`.
    pub fn resolve(
        agent: &AgentConfig,
        env: &dyn Fn(&str) -> Option<String>,
        saved: &dyn Fn(&str) -> Result<Option<String>, String>,
    ) -> Result<Settings, String> {
        let service = Service::of(agent)?;
        let anthropic = agent.provider == Provider::Anthropic;
        let model = match &agent.model {
            Some(m) => m.trim().to_string(),
            None if anthropic => ANTHROPIC_MODEL.to_string(),
            None => {
                return Err(
                    "name the model to use: model = \"...\" under [agent] in the settings \
                     file, or --model (for Ollama, a model that `ollama list` shows)"
                        .into(),
                );
            }
        };
        let key = find_key(&service, agent.api_key_env.as_deref(), env, saved)?;
        let refusal_fallback = agent
            .refusal_fallback
            .unwrap_or(anthropic && service.is_default && model == ANTHROPIC_MODEL);
        Ok(Settings {
            model,
            key,
            max_steps: agent.max_steps,
            max_tokens: agent
                .max_tokens
                .or(anthropic.then_some(ANTHROPIC_MAX_TOKENS)),
            effort: agent.effort,
            refusal_fallback,
            timeout: Duration::from_secs(agent.timeout_secs),
            max_retries: agent.max_retries,
            service,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(toml: &str) -> AgentConfig {
        let c = diving_core::config::Config::from_toml(
            &format!("[agent]\n{toml}"),
            std::path::Path::new("t.toml"),
        )
        .unwrap();
        c.agent
    }

    fn service(toml: &str) -> Service {
        Service::of(&agent(toml)).unwrap()
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    fn nothing_saved(_: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    #[test]
    fn addresses_and_endpoints() {
        let a = service("");
        assert!(a.is_default && a.is_encrypted() && !a.is_loopback());
        assert_eq!(
            a.endpoint().as_str(),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(a.host(), "api.anthropic.com");
        assert_eq!(a.key_target(), "Diving/api.anthropic.com");
        // The same address written differently is still the default.
        for same in [
            "https://api.anthropic.com/",
            "https://API.anthropic.com:443/v1/",
            "https://api.anthropic.com/v1",
        ] {
            let s = service(&format!("base_url = \"{same}\""));
            assert!(s.is_default, "{same}");
            assert_eq!(
                s.endpoint().as_str(),
                "https://api.anthropic.com/v1/messages"
            );
        }
        let gw = service("base_url = \"https://gw.example.com:8443/anthropic/?team=a\"");
        assert!(!gw.is_default);
        assert_eq!(
            gw.endpoint().as_str(),
            "https://gw.example.com:8443/anthropic/v1/messages?team=a"
        );
        assert_eq!(gw.host(), "gw.example.com:8443");

        let o = service("provider = \"openai\"");
        assert!(o.is_default);
        assert_eq!(
            o.endpoint().as_str(),
            "https://api.openai.com/v1/chat/completions"
        );
        let ollama = service("provider = \"openai\"\nbase_url = \"http://localhost:11434/v1/\"");
        assert!(!ollama.is_default && ollama.is_loopback() && !ollama.is_encrypted());
        assert_eq!(
            ollama.endpoint().as_str(),
            "http://localhost:11434/v1/chat/completions"
        );
        assert_eq!(ollama.key_target(), "Diving/localhost:11434");
        for (url, local) in [
            ("http://127.0.0.7:1234", true),
            ("http://[::1]:8080", true),
            ("http://LOCALHOST", true),
            ("http://10.0.0.5:8000", false),
            ("http://localhost.example.com", false),
        ] {
            let s = service(&format!("provider = \"openai\"\nbase_url = \"{url}\""));
            assert_eq!(s.is_loopback(), local, "{url}");
        }
    }

    #[test]
    fn a_key_goes_only_where_it_belongs() {
        let env = |v: &str| (v == "ANTHROPIC_API_KEY").then(|| " sk-ant-123 ".to_string());
        let k = find_key(&service(""), None, &env, &nothing_saved)
            .unwrap()
            .unwrap();
        assert_eq!(k.value(), "sk-ant-123");
        assert_eq!(k.source, "ANTHROPIC_API_KEY");
        assert_eq!(format!("{k:?}"), "Key(from ANTHROPIC_API_KEY)");

        // Another address: the provider's variable is not sent there.
        let gw = service("base_url = \"https://gw.example.com\"");
        assert_eq!(find_key(&gw, None, &env, &nothing_saved).unwrap(), None);
        // ... unless api_key_env says so.
        let k = find_key(&gw, Some("ANTHROPIC_API_KEY"), &env, &nothing_saved)
            .unwrap()
            .unwrap();
        assert_eq!(k.value(), "sk-ant-123");
        // A saved key is used for the host it was saved for.
        let saved = |t: &str| Ok((t == "Diving/gw.example.com").then(|| "gw-key".to_string()));
        let k = find_key(&gw, None, &env, &saved).unwrap().unwrap();
        assert_eq!(k.value(), "gw-key");
        assert!(
            k.source.contains("--base-url https://gw.example.com"),
            "{}",
            k.source
        );
        // ... and for no other.
        assert!(find_key(&service(""), None, &no_env, &saved).is_err());
    }

    #[test]
    fn missing_and_broken_keys_are_errors() {
        let e = find_key(&service(""), None, &no_env, &nothing_saved).unwrap_err();
        assert!(
            e.contains("no API key for api.anthropic.com: set ANTHROPIC_API_KEY"),
            "{e}"
        );
        let o = service("provider = \"openai\"");
        let e = find_key(&o, None, &no_env, &nothing_saved).unwrap_err();
        assert!(e.contains("OPENAI_API_KEY"), "{e}");
        if cfg!(windows) {
            assert!(e.contains("diving config set-key --provider openai"), "{e}");
        }
        let e = find_key(&service(""), Some("MY_KEY"), &no_env, &nothing_saved).unwrap_err();
        assert!(
            e.contains("agent.api_key_env is MY_KEY, but MY_KEY is not set"),
            "{e}"
        );
        let env = |_: &str| Some("sk ant\r\nx-evil: 1".to_string());
        let e = find_key(&service(""), None, &env, &nothing_saved).unwrap_err();
        assert!(e.contains("characters an API key cannot have"), "{e}");
        assert!(!e.contains("evil"), "{e}");
        let broken = |_: &str| Err("access denied".to_string());
        let e = find_key(&service(""), None, &no_env, &broken).unwrap_err();
        assert_eq!(
            e,
            "cannot read the key saved for api.anthropic.com: access denied"
        );
        assert!(check_key(&"k".repeat(MAX_KEY_CHARS + 1), "X").is_err());
    }

    #[test]
    fn defaults_follow_the_provider() {
        let env = |_: &str| Some("key".to_string());
        let s = Settings::resolve(&agent(""), &env, &nothing_saved).unwrap();
        assert_eq!(s.model, ANTHROPIC_MODEL);
        assert_eq!(s.max_tokens, Some(ANTHROPIC_MAX_TOKENS));
        assert!(s.refusal_fallback);
        assert_eq!(s.timeout, Duration::from_secs(600));
        assert_eq!(s.max_retries, 2);

        let other = Settings::resolve(
            &agent("model = \"claude-sonnet-5-5\""),
            &env,
            &nothing_saved,
        )
        .unwrap();
        assert!(!other.refusal_fallback);
        let on = Settings::resolve(
            &agent("model = \"claude-sonnet-5-5\"\nrefusal_fallback = true\nmax_tokens = 4000"),
            &env,
            &nothing_saved,
        )
        .unwrap();
        assert!(on.refusal_fallback);
        assert_eq!(on.max_tokens, Some(4000));

        let e =
            Settings::resolve(&agent("provider = \"openai\""), &env, &nothing_saved).unwrap_err();
        assert!(e.contains("--model"), "{e}");
        let o = Settings::resolve(
            &agent("provider = \"openai\"\nmodel = \"llama3.2-vision\"\nbase_url = \"http://localhost:11434/v1\""),
            &no_env,
            &nothing_saved,
        )
        .unwrap();
        assert_eq!(o.key, None);
        assert_eq!(o.max_tokens, None);
        assert!(!o.refusal_fallback);
    }

    #[test]
    fn another_provider_on_the_command_line_drops_the_files_provider_settings() {
        let mut a = agent(
            "model = \"claude-sonnet-5-5\"\nbase_url = \"https://gw.example.com\"\n\
             api_key_env = \"GW_KEY\"\neffort = \"high\"\nmax_steps = 7",
        );
        Overrides {
            provider: Some(Provider::Openai),
            model: Some("gpt-test".into()),
            ..Overrides::default()
        }
        .apply(&mut a);
        assert_eq!(a.provider, Provider::Openai);
        assert_eq!(a.model.as_deref(), Some("gpt-test"));
        assert_eq!(
            (&a.base_url, &a.api_key_env, a.effort),
            (&None, &None, None)
        );
        assert_eq!(a.max_steps, 7);
        assert!(a.validate().is_ok());

        // The same provider keeps them.
        let mut b = agent("effort = \"high\"");
        Overrides {
            provider: Some(Provider::Anthropic),
            max_steps: Some(3),
            ..Overrides::default()
        }
        .apply(&mut b);
        assert_eq!((b.effort, b.max_steps), (Some(Effort::High), 3));
    }
}
