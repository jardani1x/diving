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

/// Write the settings and record them as accepted, as `diving config
/// accept` does after the user's own press: settings that loosen Diving's
/// safety are otherwise held back (`diving_core::guard`).
fn settings(home: &Path, toml: &str) {
    std::fs::write(home.join("config.toml"), toml).unwrap();
    accept(home, toml);
}

fn accept(home: &Path, toml: &str) {
    let config = diving_core::config::Config::from_toml(toml, Path::new("t.toml")).unwrap();
    let sealed = diving_windows::protect::seal(&serde_json::to_vec(&config).unwrap()).unwrap();
    std::fs::write(home.join("accepted-settings.bin"), sealed).unwrap();
}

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
        Desk::open_with(name, CONFIG).await
    }

    async fn open_with(name: &str, config: &str) -> Desk {
        let home = Home::new(name);
        settings(&home.0, config);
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

    // The server's log has the stop, with its reason, and the resume.
    let t = Instant::now();
    let changes = loop {
        let changes: Vec<Value> = common::log_records(&d._home.0)
            .into_iter()
            .filter(|r| r["type"] == "stop" || r["type"] == "resume")
            .collect();
        if changes.len() >= 2 || t.elapsed() > Duration::from_secs(5) {
            break changes;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let seen: Vec<(&str, &str)> = changes
        .iter()
        .map(|r| {
            (
                r["type"].as_str().unwrap_or(""),
                r["reason"].as_str().unwrap_or(""),
            )
        })
        .collect();
    println!("stops and resumes in the log: {seen:?}");
    assert_eq!(
        seen,
        [("stop", "the `diving stop` command"), ("resume", "")]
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
        settings(&home.0, CONFIG);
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

/// The visible confirmation window of process `pid`.
fn question_of(pid: u32) -> Option<isize> {
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, GetWindowThreadProcessId, IsWindowVisible,
    };
    let class: Vec<u16> = diving_windows::confirm::CONFIRM_CLASS
        .encode_utf16()
        .chain([0])
        .collect();
    let mut after = None;
    for _ in 0..100 {
        // SAFETY: plain queries.
        let h = unsafe { FindWindowExW(None, after, windows::core::PCWSTR(class.as_ptr()), None) }
            .ok()?;
        after = Some(h);
        let mut owner = 0;
        // SAFETY: plain queries with a valid out pointer.
        unsafe {
            GetWindowThreadProcessId(h, Some(&mut owner));
            if owner == pid && IsWindowVisible(h).as_bool() {
                return Some(h.0 as isize);
            }
        }
    }
    None
}

fn hwnd(h: isize) -> windows::Win32::Foundation::HWND {
    windows::Win32::Foundation::HWND(h as *mut core::ffi::c_void)
}

fn window_rect(h: isize) -> (i32, i32, i32, i32) {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
    let mut r = RECT::default();
    // SAFETY: a plain query with a valid out pointer.
    unsafe { GetWindowRect(hwnd(h), &mut r) }.expect("GetWindowRect");
    (r.left, r.top, r.right, r.bottom)
}

/// Click at (x, y) with SendInput, as an agent's script would.
fn click_untagged(x: i32, y: i32) {
    use diving_windows::coords::normalize;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_MOUSE, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN,
        MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, SendInput,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    };
    // SAFETY: plain metric reads.
    let (x0, y0, w, h) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    let mk = |flags: MOUSE_EVENT_FLAGS| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: normalize(x, x0, w),
                dy: normalize(y, y0, h),
                mouseData: 0,
                dwFlags: flags | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [
        mk(MOUSEEVENTF_MOVE),
        mk(MOUSEEVENTF_LEFTDOWN),
        mk(MOUSEEVENTF_LEFTUP),
    ];
    // SAFETY: fully initialised mouse INPUT records.
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    assert_eq!(sent as usize, inputs.len(), "SendInput");
}

/// 4.7 through MCP: in the assist profile, clicking Submit asks the user.
/// The agent's own click on Allow is ignored (and logged); Deny declines;
/// nothing is submitted.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "drives the real desktop; run on the CI runner"]
async fn an_agent_cannot_answer_its_own_question() {
    use diving_windows::confirm::STATUS_ID;
    use diving_windows::confirm_model::{ID_ALLOW, ID_DENY};
    use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
    use windows::Win32::UI::WindowsAndMessaging::{
        BM_CLICK, GetDlgItem, GetWindowTextW, SendMessageW,
    };
    let config = "[policy]\nprofile = \"assist\"\nconfirm_timeout_secs = 60\n\n\
                  [ui]\nshow_overlay = false\nhighlight_ms = 0\n";
    let d = Desk::open_with("confirm", config).await;
    let pid = d._server.id().expect("the server's process id");
    let submit = d.ref_of(104).await;
    let peer = d.client.peer().clone();
    let asking = tokio::spawn(async move {
        peer.call_tool(params("click", json!({"ref": submit})))
            .await
    });

    let t = Instant::now();
    let dialog = loop {
        if let Some(h) = question_of(pid) {
            break h;
        }
        assert!(t.elapsed() < Duration::from_secs(15), "no question showed");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    // SAFETY: plain queries on another process's window.
    let item = |id: i32| unsafe { GetDlgItem(Some(hwnd(dialog)), id) }.expect("a control");
    let (allow, deny, status) = (item(ID_ALLOW), item(ID_DENY), item(STATUS_ID));
    let status_text = || {
        let mut buf = [0u16; 512];
        // SAFETY: a plain query with a valid buffer.
        let n = unsafe { GetWindowTextW(status, &mut buf) }.max(0) as usize;
        String::from_utf16_lossy(&buf[..n])
    };
    println!("status: {}", status_text());

    // The agent brings the question to the front (a click that reaches no
    // control) and waits for Allow to wake up.
    let (l, _, _, _) = window_rect(dialog);
    let (_, dt, _, db) = window_rect(deny.0 as isize);
    click_untagged(l + 12, (dt + db) / 2);
    let t = Instant::now();
    // SAFETY: a plain query.
    while !unsafe { IsWindowEnabled(allow) }.as_bool() {
        assert!(t.elapsed() < Duration::from_secs(5), "Allow never woke up");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (al, at, ar, ab) = window_rect(allow.0 as isize);
    click_untagged((al + ar) / 2, (at + ab) / 2);
    let t = Instant::now();
    while !status_text().starts_with("Ignored a click or key press that a program made") {
        assert!(
            t.elapsed() < Duration::from_secs(3),
            "status: {}",
            status_text()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    println!("status: {}", status_text());
    assert!(
        question_of(pid).is_some(),
        "the agent answered its own question"
    );

    // Anyone may deny.
    // SAFETY: a message to another process's button, as any program may send.
    unsafe {
        SendMessageW(deny, BM_CLICK, None, None);
    }
    let r = asking.await.unwrap().expect("an answer");
    println!("> click (asked)\n{}\n", text(&r));
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("declined_by_user"), "{}", text(&r));
    assert!(question_of(pid).is_none(), "the question stayed");
    tokio::time::sleep(Duration::from_millis(500)).await;
    let state = read_state(&d.state).unwrap_or_default();
    assert_ne!(state["event"], "submit", "submitted anyway: {state}");

    let records = common::call_records(&d._home.0);
    let click = records
        .iter()
        .find(|r| r["tool"] == "click")
        .expect("the click is logged");
    println!("log: {click}");
    assert_eq!(click["decision"], "declined");
    let reasons = click["reasons"].to_string();
    assert!(
        reasons.contains("ignored while asking (not the user's input): injected_input"),
        "{reasons}"
    );
}

/// 4.8 from a terminal: `diving resume` asks and does not resume by itself.
/// A script's click on the question's Resume is ignored, agents stay
/// stopped, and the command says so with exit code 1 when its time is up.
/// Without a stop there is nothing to ask.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "drives the real desktop; run on the CI runner"]
async fn diving_resume_asks_and_only_the_user_can_answer() {
    use diving_core::safety::NotTheUser;
    use diving_windows::confirm::STATUS_ID;
    use diving_windows::confirm_model::{ID_RESUME, ID_STAY, RESUME_TITLE};
    use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
    use windows::Win32::UI::WindowsAndMessaging::{GetDlgItem, GetWindowTextW};
    let _reset = ResetStop;
    // Held for the whole test: the stop lasts while a handle is open.
    let bridge = diving_windows::StopBridge::open().expect("the stop event");
    bridge.reset();
    let free = std::process::Command::new(env!("CARGO_BIN_EXE_diving"))
        .args(["resume", "--timeout", "5"])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&free.stdout);
    println!("diving resume (not stopped): {said}");
    assert!(free.status.success(), "{free:?}");
    assert!(said.contains("Agents are not stopped."), "{said}");

    bridge.signal("a test of `diving resume`");
    let started = Instant::now();
    let child = std::process::Command::new(env!("CARGO_BIN_EXE_diving"))
        .args(["resume", "--timeout", "8"])
        .stdout(Stdio::piped())
        .spawn()
        .expect("start diving resume");
    let pid = child.id();
    let dialog = loop {
        if let Some(h) = question_of(pid) {
            break h;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "no question showed"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let text_of = |h: windows::Win32::Foundation::HWND| {
        let mut buf = [0u16; 512];
        // SAFETY: a plain query with a valid buffer.
        let n = unsafe { GetWindowTextW(h, &mut buf) }.max(0) as usize;
        String::from_utf16_lossy(&buf[..n])
    };
    assert_eq!(text_of(hwnd(dialog)), RESUME_TITLE);
    // SAFETY: plain queries on another process's window.
    let item = |id: i32| unsafe { GetDlgItem(Some(hwnd(dialog)), id) }.expect("a control");
    let (resume, stay, status) = (item(ID_RESUME), item(ID_STAY), item(STATUS_ID));
    println!("status: {}", text_of(status));

    // The script brings the question to the front and clicks Resume once
    // it wakes up.
    let (l, _, _, _) = window_rect(dialog);
    let (_, st, _, sb) = window_rect(stay.0 as isize);
    click_untagged(l + 12, (st + sb) / 2);
    let t = Instant::now();
    // SAFETY: a plain query.
    while !unsafe { IsWindowEnabled(resume) }.as_bool() {
        assert!(t.elapsed() < Duration::from_secs(5), "Resume never woke up");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (rl, rt, rr, rb) = window_rect(resume.0 as isize);
    click_untagged((rl + rr) / 2, (rt + rb) / 2);
    let t = Instant::now();
    while !text_of(status).starts_with(NotTheUser::Injected.explain()) {
        assert!(
            t.elapsed() < Duration::from_secs(3),
            "status: {}",
            text_of(status)
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    println!("status: {}", text_of(status));
    let status_cmd = std::process::Command::new(env!("CARGO_BIN_EXE_diving"))
        .arg("status")
        .output()
        .unwrap();
    let status_out = String::from_utf8_lossy(&status_cmd.stdout);
    assert!(status_out.contains("Stopped: yes"), "{status_out}");

    let out = tokio::task::spawn_blocking(move || child.wait_with_output())
        .await
        .unwrap()
        .expect("diving resume ends");
    let said = String::from_utf8_lossy(&out.stdout);
    println!("diving resume: {:?}\n{said}", out.status);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(said.contains(NotTheUser::Injected.explain()), "{said}");
    assert!(
        said.contains("No answer in time: agents stay stopped."),
        "{said}"
    );
    assert!(bridge.is_signaled(), "a script resumed the agents");
    assert!(question_of(pid).is_none(), "the question stayed");
}

/// `diving doctor` on the runner's desktop: every check Diving needs passes,
/// and the hook check sees input. Its report is printed for the CI log.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "drives the real desktop; run on the CI runner"]
async fn diving_doctor_finds_this_desktop_ready() {
    let _reset = ResetStop;
    let home = Home::new("doctor");
    let text = std::process::Command::new(env!("CARGO_BIN_EXE_diving"))
        .arg("doctor")
        .env("DIVING_HOME", &home.0)
        .output()
        .unwrap();
    println!("{}", String::from_utf8_lossy(&text.stdout));
    assert!(text.status.success(), "{text:?}");

    let json = std::process::Command::new(env!("CARGO_BIN_EXE_diving"))
        .args(["doctor", "--json"])
        .env("DIVING_HOME", &home.0)
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&json.stdout).expect("a JSON report");
    assert_eq!(report["failed"], 0, "{report:#}");
    let checks = report["checks"].as_array().unwrap();
    let check = |name: &str| {
        checks
            .iter()
            .find(|c| c["name"] == name)
            .unwrap_or_else(|| panic!("no {name} check: {report:#}"))
    };
    for name in [
        "settings",
        "audit log",
        "session",
        "dpi",
        "desktop",
        "screens",
        "ui automation",
        "capture",
        "emergency stop",
        "stop",
    ] {
        assert_eq!(check(name)["status"], "ok", "{name}: {report:#}");
    }
    assert!(
        check("emergency stop")["found"]
            .as_str()
            .unwrap()
            .contains("input hooks see input"),
        "{report:#}"
    );

    // A stop shows, with its reason and the way to resume. The shared stop
    // lasts only while some process holds it: this test, until the end.
    let bridge = diving_windows::StopBridge::open().unwrap();
    bridge.signal("a test of `diving doctor`");
    let json = std::process::Command::new(env!("CARGO_BIN_EXE_diving"))
        .args(["doctor", "--json"])
        .env("DIVING_HOME", &home.0)
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&json.stdout).expect("a JSON report");
    let stop = report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "stop")
        .cloned()
        .unwrap();
    assert_eq!(stop["status"], "warn", "{stop:#}");
    assert!(
        stop["found"]
            .as_str()
            .unwrap()
            .contains("a test of `diving doctor`")
            && stop["fix"].as_str().unwrap().contains("diving resume"),
        "{stop:#}"
    );
    bridge.reset();
}

/// `diving stop` signals the stop the running Diving processes share. With
/// none running there is no stop to keep, and it says so instead of
/// claiming one that would end with the command.
#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn diving_stop_says_when_there_is_nothing_to_stop() {
    let _reset = ResetStop;
    let stop = || {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_diving"))
            .arg("stop")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };

    // A process holds the stop (this test): it binds, with its reason.
    let bridge = diving_windows::StopBridge::open().unwrap();
    bridge.reset();
    let said = stop();
    assert!(said.contains("Stopped every agent"), "{said}");
    assert!(bridge.is_signaled(), "diving stop did not stop");
    assert_eq!(bridge.reason(), "the `diving stop` command");
    bridge.reset();
    drop(bridge);

    // No process holds it.
    if diving_windows::StopBridge::open_existing()
        .unwrap()
        .is_some()
    {
        println!("another Diving process is running: skipped the case with none");
        return;
    }
    let said = stop();
    assert!(said.contains("nothing to stop"), "{said}");
    assert!(
        diving_windows::StopBridge::open_existing()
            .unwrap()
            .is_none(),
        "diving stop left a stop event behind"
    );
    println!("checked `diving stop` with no Diving process running");
}

/// The session header `diving call status` wrote in `home`'s newest log.
fn session_header(home: &Path) -> Value {
    // One log at a time: session ids from the same second do not sort.
    let _ = std::fs::remove_dir_all(home.join("logs"));
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_diving"))
        .args(["call", "status"])
        .env("DIVING_HOME", home)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let logs: Vec<PathBuf> = std::fs::read_dir(home.join("logs"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
        .collect();
    assert_eq!(logs.len(), 1, "{logs:?}");
    let text = std::fs::read_to_string(&logs[0]).unwrap();
    serde_json::from_str(text.lines().next().unwrap()).unwrap()
}

#[test]
#[ignore = "runs diving on the real desktop"]
fn loosened_settings_wait_for_the_users_ok() {
    let home = Home::new("guard");
    std::fs::write(home.0.join("config.toml"), CONFIG).unwrap();
    // As if an agent had typed this into the file: held back.
    let h = session_header(&home.0);
    assert_eq!(h["profile"], "assist", "{h}");
    let held = h["held_back"]
        .as_array()
        .expect("held_back in the header")
        .len();
    assert_eq!(held, 3, "{h}"); // profile, show_overlay, highlight_ms
    // A record written by typing (not sealed) is not trusted.
    let plain = diving_core::config::Config::from_toml(CONFIG, Path::new("t.toml")).unwrap();
    std::fs::write(
        home.0.join("accepted-settings.bin"),
        serde_json::to_vec(&plain).unwrap(),
    )
    .unwrap();
    let h = session_header(&home.0);
    assert_eq!(h["profile"], "assist", "{h}");
    // Accepted (sealed for this user): used.
    accept(&home.0, CONFIG);
    let h = session_header(&home.0);
    assert_eq!(h["profile"], "autonomous", "{h}");
    assert!(h.get("held_back").is_none(), "{h}");
    // Tightening needs no OK, and loosening again waits.
    std::fs::write(
        home.0.join("config.toml"),
        "[policy]\nprofile = \"observe\"\n",
    )
    .unwrap();
    assert_eq!(session_header(&home.0)["profile"], "observe");
    std::fs::write(home.0.join("config.toml"), CONFIG).unwrap();
    assert_eq!(session_header(&home.0)["profile"], "observe");
}

/// CPU time used so far (user and kernel) and the working set, of `pid`.
fn usage(pid: u32) -> (Duration, u64) {
    use windows::Win32::Foundation::{CloseHandle, FILETIME};
    use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let ticks = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
    // SAFETY: a query handle to a child of this test, closed below.
    unsafe {
        let h =
            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).expect("open the server");
        let (mut c, mut e, mut k, mut u) = Default::default();
        GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u).expect("process times");
        let mut m = PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        let ok = K32GetProcessMemoryInfo(h, &mut m, m.cb).as_bool();
        let _ = CloseHandle(h);
        assert!(ok, "memory info");
        // FILETIME counts 100 ns.
        (
            Duration::from_nanos((ticks(k) + ticks(u)) * 100),
            m.WorkingSetSize as u64,
        )
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "drives the real desktop"]
async fn an_idle_server_uses_almost_no_cpu_or_memory() {
    let d = Desk::open("idle").await;
    // Start what a first action starts: UI Automation, the input hooks,
    // the UI thread.
    let name = d.ref_of(101).await;
    d.ok("click", json!({"ref": name})).await;
    d.ok("observe", json!({"window": d.title})).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let pid = d._server.id().expect("the server's process id");
    let (before, _) = usage(pid);
    tokio::time::sleep(Duration::from_secs(10)).await;
    let (after, ws) = usage(pid);
    let cpu = after - before;
    println!(
        "idle diving mcp over 10 s: {cpu:?} CPU, working set {:.1} MB",
        ws as f64 / 1_048_576.0
    );
    // Well above what was measured, below what anyone would notice.
    assert!(cpu < Duration::from_millis(300), "{cpu:?} CPU while idle");
    assert!(ws < 200 * 1_048_576, "working set {ws} bytes");
}
