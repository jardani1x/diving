//! Helpers shared by the integration tests.
#![allow(dead_code)]

use std::path::PathBuf;

use rmcp::ClientHandler;
use rmcp::model::{ClientCapabilities, ClientConfig, Implementation};

#[derive(Clone)]
pub struct TestClient;

impl ClientHandler for TestClient {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new("diving-test", "1.0"),
        )
    }
}

/// A client that calls itself `name`, to tell agents apart.
#[derive(Clone)]
pub struct Named(pub &'static str);

impl ClientHandler for Named {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new(self.0, "1.0"),
        )
    }
}

/// Every record of the one session log in `home`/logs.
pub fn log_records(home: &std::path::Path) -> Vec<serde_json::Value> {
    let log = std::fs::read_dir(home.join("logs"))
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .expect("a session log");
    std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .collect()
}

/// The tool-call records of the one session log in `home`/logs.
pub fn call_records(home: &std::path::Path) -> Vec<serde_json::Value> {
    log_records(home)
        .into_iter()
        .filter(|l| l.get("tool").is_some())
        .collect()
}

/// A temporary DIVING_HOME (config and logs), removed when dropped.
pub struct Home(pub PathBuf);

impl Home {
    pub fn new(name: &str) -> Home {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("diving-mcp-{name}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Home(dir)
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The first element ref (`e12`) in a line such as `button "OK" [ref=e12]`.
pub fn ref_in(line: &str) -> Option<String> {
    let mut rest = line;
    while let Some(i) = rest.find('[') {
        let after = &rest[i + 1..];
        let after = after.strip_prefix("ref=").unwrap_or(after);
        let r: String = after
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        if r.len() > 1 && r.starts_with('e') && r[1..].chars().all(|c| c.is_ascii_digit()) {
            return Some(r);
        }
        rest = &rest[i + 1..];
    }
    None
}
