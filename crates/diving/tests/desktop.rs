//! The real desktop through MCP: a `diving mcp` process drives the fixture
//! app, and `diving stop` stops a running call. These move the mouse and type,
//! so they only run when asked, on the CI runner:
//! cargo test -p diving --test desktop -- --ignored --test-threads=1
#![cfg(windows)]

mod common;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use common::{Home, TestClient, ref_in};
use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::RunningService;
use rmcp::{RoleClient, ServiceExt};
use serde_json::{Value, json};
use tokio::process::{Child, Command};

const CONFIG: &str = "[policy]\nprofile = \"autonomous\"\n\n[input]\ntype_delay_ms = 15\n\n\
                      [ui]\nshow_overlay = false\nhighlight_ms = 0\n";

/// `cargo build --workspace --all-targets` puts the fixture next to the
/// test's own folder: target/<profile>/deps/<test>.exe.
fn fixture_exe() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let dir = exe.parent().and_then(Path::parent).unwrap();
    let fixture = dir.join("diving-fixture.exe");
    assert!(
        fixture.exists(),
        "build the fixture first (cargo build --workspace --all-targets): {}",
        fixture.display()
    );
    fixture
}

fn params(tool: &str, args: Value) -> CallToolRequestParams {
    let p = CallToolRequestParams::new(tool.to_string());
    match args {
        Value::Object(m) => p.with_arguments(m),
        _ => p,
    }
}

fn text(r: &CallToolResult) -> String {
    serde_json::to_value(&r.content).unwrap()[0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

fn read_state(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

struct Desk {
    client: RunningService<RoleClient, TestClient>,
    fixture: std::process::Child,
    title: String,
    state: PathBuf,
    _server: Child,
    _home: Home,
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = self.fixture.kill();
    }
}

impl Desk {
    async fn open(name: &str) -> Desk {
        let home = Home::new(name);
        std::fs::write(home.0.join("config.toml"), CONFIG).unwrap();
        let title = format!("Diving MCP Fixture {}-{name}", std::process::id());
        let state = home.0.join("fixture-state.json");
        let fixture = std::process::Command::new(fixture_exe())
            .args(["--title", &title, "--state"])
            .arg(&state)
            .args(["--topmost", "--exit-after", "120"])
            .spawn()
            .expect("start the fixture");
        let t = Instant::now();
        while read_state(&state).is_none() {
            assert!(
                t.elapsed() < Duration::from_secs(15),
                "the fixture did not start"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let mut server = Command::new(env!("CARGO_BIN_EXE_diving"))
            .arg("mcp")
            .env("DIVING_HOME", &home.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .expect("start diving mcp");
        let client = TestClient
            .serve((server.stdout.take().unwrap(), server.stdin.take().unwrap()))
            .await
            .expect("an MCP session");
        let desk = Desk {
            client,
            fixture,
            title,
            state,
            _server: server,
            _home: home,
        };
        desk.ok("window", json!({"window": desk.title, "action": "focus"}))
            .await;
        desk
    }

    async fn call(&self, tool: &str, args: Value) -> CallToolResult {
        let r = self
            .client
            .call_tool(params(tool, args.clone()))
            .await
            .expect("an answer");
        println!("> {tool} {args}\n{}\n", text(&r));
        r
    }

    async fn ok(&self, tool: &str, args: Value) -> String {
        let r = self.call(tool, args).await;
        assert_eq!(r.is_error, Some(false), "{tool} failed: {}", text(&r));
        text(&r)
    }

    async fn ref_of(&self, control_id: u32) -> String {
        let found = self
            .ok(
                "find",
                json!({"automation_id": control_id.to_string(), "window": self.title, "exact": true}),
            )
            .await;
        found
            .lines()
            .find_map(ref_in)
            .unwrap_or_else(|| panic!("no ref for control {control_id} in:\n{found}"))
    }
}

/// Resets the shared stop when dropped, so a failed test does not leave
/// every later test stopped.
struct ResetStop;

impl Drop for ResetStop {
    fn drop(&mut self) {
        if let Ok(b) = diving_windows::StopBridge::open() {
            b.reset();
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "drives the real desktop; run on the CI runner"]
async fn an_agent_fills_the_form_through_mcp() {
    let d = Desk::open("form").await;
    let name = d.ref_of(101).await;
    d.ok("type", json!({"ref": name, "text": "Ada Lovelace"}))
        .await;
    let submit = d.ref_of(104).await;
    d.ok("click", json!({"ref": submit})).await;
    let t = Instant::now();
    let state = loop {
        if let Some(s) = read_state(&d.state)
            && s["event"] == "submit"
        {
            break s;
        }
        assert!(t.elapsed() < Duration::from_secs(10), "no submit recorded");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(state["name"], "Ada Lovelace", "{state}");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "drives the real desktop; run on the CI runner"]
async fn diving_stop_ends_a_running_call() {
    let _reset = ResetStop;
    let d = Desk::open("stop").await;
    let notes = d.ref_of(105).await;
    // 300 characters at 15 ms each: about 4.5 s of typing.
    let long = "abcdefghij".repeat(30);
    let peer = d.client.peer().clone();
    let (r, l) = (notes.clone(), long.clone());
    let typing = tokio::spawn(async move {
        peer.call_tool(params("type", json!({"ref": r, "text": l})))
            .await
    });
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let stop = std::process::Command::new(env!("CARGO_BIN_EXE_diving"))
        .arg("stop")
        .output()
        .unwrap();
    assert!(stop.status.success(), "{stop:?}");

    let ended = typing.await.unwrap().expect("an answer");
    println!("> type (interrupted)\n{}\n", text(&ended));
    assert_eq!(ended.is_error, Some(true));
    assert!(text(&ended).contains("stopped_by_user"), "{}", text(&ended));

    let status = std::process::Command::new(env!("CARGO_BIN_EXE_diving"))
        .arg("status")
        .output()
        .unwrap();
    let status = String::from_utf8_lossy(&status.stdout).to_string();
    println!("diving status:\n{status}");
    assert!(status.contains("Stopped: yes"), "{status}");
    let refused = d.call("observe", json!({})).await;
    assert_eq!(
        refused.is_error,
        Some(true),
        "agents are refused while stopped"
    );

    // The user resumes; this test stands in for them.
    diving_windows::StopBridge::open().unwrap().reset();
    let t = Instant::now();
    loop {
        let r = d.call("observe", json!({"window": d.title})).await;
        if r.is_error == Some(false) {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(10), "still stopped");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let typed = d.ok("read", json!({"ref": notes})).await;
    assert!(typed.contains("abcdefghij"), "typing had started: {typed}");
    assert!(
        !typed.contains(&long),
        "typing went on after the stop: {typed}"
    );
}
