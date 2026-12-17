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

/// A `diving mcp` process with no fixture: an agent connection.
struct Agent {
    client: RunningService<RoleClient, TestClient>,
    pid: u32,
    _server: Child,
    _home: Home,
}

impl Agent {
    async fn start(name: &str) -> Agent {
        let home = Home::new(name);
        std::fs::write(home.0.join("config.toml"), CONFIG).unwrap();
        let mut server = Command::new(env!("CARGO_BIN_EXE_diving"))
            .arg("mcp")
            .env("DIVING_HOME", &home.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .expect("start diving mcp");
        let pid = server.id().expect("its process id");
        let client = TestClient
            .serve((server.stdout.take().unwrap(), server.stdin.take().unwrap()))
            .await
            .expect("an MCP session");
        Agent {
            client,
            pid,
            _server: server,
            _home: home,
        }
    }

    async fn call(&self, tool: &str, args: Value) -> CallToolResult {
        let r = self
            .client
            .call_tool(params(tool, args.clone()))
            .await
            .expect("an answer");
        println!("> [{}] {tool} {args}\n{}\n", self.pid, text(&r));
        r
    }

    /// Close the connection, as an agent app does when it quits, and wait
    /// for `diving mcp` to exit by itself.
    async fn end(mut self) -> std::process::ExitStatus {
        let _ = self.client.cancel().await;
        tokio::time::timeout(Duration::from_secs(20), self._server.wait())
            .await
            .expect("diving mcp did not exit after its input closed")
            .expect("its exit status")
    }
}

/// Where the shell shows the tray icon of this window, if it has one (a
/// process that ended without removing its icon leaves one behind).
fn icon_rect(h: isize) -> Option<(i32, i32, i32, i32)> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::{NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect};
    let id = NOTIFYICONIDENTIFIER {
        cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: HWND(h as *mut core::ffi::c_void),
        uID: diving_windows::tray::TRAY_UID,
        ..Default::default()
    };
    // SAFETY: a valid identifier.
    unsafe { Shell_NotifyIconGetRect(&id) }
        .ok()
        .map(|r| (r.left, r.top, r.right, r.bottom))
}

fn has_taskbar() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
    // SAFETY: a plain query.
    unsafe {
        FindWindowW(
            windows::core::w!("Shell_TrayWnd"),
            windows::core::PCWSTR::null(),
        )
    }
    .is_ok()
}

/// The tray window of a process (hidden; its text says what it does with
/// the icon), if it has one.
fn tray_window_of(pid: u32) -> Option<(isize, String)> {
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, GetWindowTextW, GetWindowThreadProcessId,
    };
    let class: Vec<u16> = diving_windows::tray::TRAY_CLASS
        .encode_utf16()
        .chain([0])
        .collect();
    let mut after = None;
    for _ in 0..500 {
        // SAFETY: plain queries with valid buffers.
        unsafe {
            let h = FindWindowExW(None, after, windows::core::PCWSTR(class.as_ptr()), None).ok()?;
            after = Some(h);
            let mut owner = 0;
            GetWindowThreadProcessId(h, Some(&mut owner));
            if owner == pid {
                let mut buf = [0u16; 256];
                let n = GetWindowTextW(h, &mut buf).max(0) as usize;
                return Some((h.0 as isize, String::from_utf16_lossy(&buf[..n])));
            }
        }
    }
    None
}

async fn wait_tray(pid: u32, want: &[&str]) -> isize {
    let t = Instant::now();
    loop {
        let found = tray_window_of(pid);
        if let Some((h, text)) = &found
            && want.contains(&text.as_str())
        {
            return *h;
        }
        assert!(
            t.elapsed() < Duration::from_secs(15),
            "process {pid}: tray {found:?}, wanted one of {want:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// 4.4: two Diving processes show one tray icon between them; "Stop all
/// agents" from its menu (the message the menu sends) stops both; when the
/// owner's agent app closes the connection, the owner removes its icon on
/// the way out and the other process shows it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "drives the real desktop; run on the CI runner"]
async fn two_diving_processes_share_one_tray_icon_whose_stop_reaches_both() {
    use diving_windows::tray::{ID_STOP, NO_TASKBAR, SHOWING, STANDING_BY};
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_COMMAND};
    let _reset = ResetStop;
    let owner_states = [SHOWING, NO_TASKBAR];
    // The first tool call (other than status) arms Diving, tray included.
    let a = Agent::start("tray-a").await;
    a.call("windows", json!({})).await;
    let wa = wait_tray(a.pid, &owner_states).await;
    let b = Agent::start("tray-b").await;
    b.call("windows", json!({})).await;
    let wb = wait_tray(b.pid, &[STANDING_BY]).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        tray_window_of(b.pid).map(|(_, t)| t).as_deref(),
        Some(STANDING_BY),
        "both processes show an icon"
    );
    let taskbar = has_taskbar();
    println!("taskbar: {taskbar}; icon of the first: {:?}", icon_rect(wa));
    if taskbar {
        assert!(icon_rect(wa).is_some() && icon_rect(wb).is_none());
    }

    // SAFETY: posting a menu command to another process's window.
    unsafe {
        PostMessageW(
            Some(HWND(wa as *mut core::ffi::c_void)),
            WM_COMMAND,
            WPARAM(ID_STOP as usize),
            LPARAM(0),
        )
        .expect("post the menu command");
    }
    for agent in [&a, &b] {
        let t = Instant::now();
        loop {
            let r = agent.call("observe", json!({})).await;
            if r.is_error == Some(true) && text(&r).contains("stopped_by_user") {
                assert!(text(&r).contains("tray"), "{}", text(&r));
                break;
            }
            assert!(t.elapsed() < Duration::from_secs(5), "not stopped");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    // The user resumes; this test stands in for them.
    diving_windows::StopBridge::open().unwrap().reset();

    // The owner's agent app quits; the other process takes over.
    let exit = a.end().await;
    assert!(exit.success(), "{exit:?}");
    let now = wait_tray(b.pid, &owner_states).await;
    assert_eq!(now, wb);
    if taskbar {
        assert!(icon_rect(wa).is_none(), "the old icon stayed behind");
        assert!(icon_rect(wb).is_some(), "the new owner shows no icon");
    }
}
