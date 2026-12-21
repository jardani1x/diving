//! End-to-end tests on a real Windows desktop: the engine with the Windows
//! platform drives the `diving-fixture` form, and helper processes play
//! the user, a second agent and the `diving stop` command.
//!
//! They move the real mouse and type real keys, so they are ignored by
//! default. Run them on a desktop nobody is using (the CI runner):
//!
//!   cargo test -p diving-windows --test e2e -- --ignored --test-threads=1 --nocapture
#![cfg(windows)]

use diving_core::audit::AuditLog;
use diving_core::config::{Config, Profile};
use diving_core::geometry::{Point, Rect};
use diving_core::platform::{DesktopState, InputEvent, Platform, TreeRequest, WindowAction};
use diving_core::safety::SafetyState;
use diving_core::tree::ElementNode;
use diving_core::{Engine, ToolOutput};
use diving_windows::WindowsPlatform;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const FIXTURE: &str = env!("CARGO_BIN_EXE_diving-fixture");
const SECRET: &str = "hunter2-Secret!";

static NEXT: AtomicU32 = AtomicU32::new(1);

fn config() -> Config {
    let mut c = Config::default();
    // No one is there to confirm anything on the runner.
    c.policy.profile = Profile::Autonomous;
    c.ui.highlight_ms = 0;
    c.ui.show_overlay = false;
    c
}

fn wait_for<T>(timeout: Duration, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let start = Instant::now();
    loop {
        if let Some(v) = f() {
            return Some(v);
        }
        if start.elapsed() > timeout {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The first `eN` ref in a line of tool output (`[e3]` or `[ref=e3]`).
fn ref_in(line: &str) -> Option<String> {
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

/// The text after the header line of a `read` answer.
fn body(text: &str) -> &str {
    text.split_once(":\n").map_or("", |(_, b)| b)
}

fn read_state(path: &PathBuf) -> Option<Value> {
    let s = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&s).ok()
}

/// Run the fixture in a helper mode and wait for it to finish.
fn helper(args: &[&str]) -> bool {
    Command::new(FIXTURE)
        .args(args)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

struct Rig {
    engine: Engine,
    platform: Arc<WindowsPlatform>,
    safety: Arc<SafetyState>,
    fixture: Child,
    title: String,
    state: PathBuf,
    window: i64,
}

impl Rig {
    fn new() -> Rig {
        Rig::with(config())
    }

    fn with(cfg: Config) -> Rig {
        Rig::build(cfg, true, &[])
    }

    /// A fixture that is not always on top (so other windows can cover it).
    fn plain() -> Rig {
        Rig::build(config(), false, &[])
    }

    fn build(cfg: Config, topmost: bool, extra: &[&str]) -> Rig {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let title = format!("Diving Fixture {}-{n}", std::process::id());
        let state =
            std::env::temp_dir().join(format!("diving-e2e-{}-{n}.json", std::process::id()));
        let _ = std::fs::remove_file(&state);
        let fixture = Command::new(FIXTURE)
            .args(["--title", &title, "--state"])
            .arg(&state)
            .args(if topmost { &["--topmost"][..] } else { &[][..] })
            .args(extra)
            .args(["--exit-after", "120"])
            .spawn()
            .expect("start diving-fixture");
        let safety = Arc::new(SafetyState::new());
        let platform = Arc::new(
            WindowsPlatform::new(safety.clone(), &cfg).expect("create the Windows platform"),
        );
        let engine = Engine::new(
            platform.clone(),
            safety.clone(),
            cfg,
            AuditLog::disabled("e2e"),
        );
        engine.set_client("e2e");
        let window = wait_for(Duration::from_secs(15), || {
            platform
                .windows()
                .ok()?
                .into_iter()
                .find(|w| w.title == title)
                .map(|w| w.id)
        })
        .unwrap_or_else(|| panic!("the fixture window \"{title}\" did not appear"));
        wait_for(Duration::from_secs(10), || read_state(&state))
            .expect("the fixture did not write its start state");
        let rig = Rig {
            engine,
            platform,
            safety,
            fixture,
            title,
            state,
            window,
        };
        rig.focus();
        rig
    }

    fn focus(&self) {
        self.platform
            .window_action(self.window, WindowAction::Focus)
            .expect("focus the fixture");
        let fg = wait_for(Duration::from_secs(3), || {
            self.platform
                .windows()
                .ok()?
                .into_iter()
                .find(|w| w.id == self.window && w.foreground)
        });
        assert!(
            fg.is_some(),
            "the fixture did not become the foreground window"
        );
    }

    fn call(&self, tool: &str, args: Value) -> ToolOutput {
        let out = self.engine.call(tool, args.clone());
        println!(
            "--- {tool} {args}\n{}{}",
            if out.is_error { "ERROR " } else { "" },
            out.text
        );
        out
    }

    fn ok(&self, tool: &str, args: Value) -> ToolOutput {
        let out = self.call(tool, args.clone());
        assert!(!out.is_error, "{tool} {args} failed: {}", out.text);
        out
    }

    fn err(&self, tool: &str, args: Value) -> String {
        let out = self.call(tool, args.clone());
        assert!(
            out.is_error,
            "{tool} {args} should fail but said: {}",
            out.text
        );
        out.text
    }

    /// The ref of the fixture control with this control id (Win32 controls
    /// expose their id as the UI Automation AutomationId).
    fn ref_of(&self, control_id: u32) -> String {
        let out = self.ok(
            "find",
            json!({"automation_id": control_id.to_string(), "window": self.title, "exact": true}),
        );
        out.text
            .lines()
            .find_map(ref_in)
            .unwrap_or_else(|| panic!("no ref for control {control_id} in:\n{}", out.text))
    }

    fn text_of(&self, r: &str) -> String {
        let out = self.ok("read", json!({"ref": r}));
        body(&out.text).to_string()
    }

    /// Wait for the fixture's state file to show this many submits.
    fn submitted(&self, n: u64) -> Value {
        wait_for(Duration::from_secs(5), || {
            read_state(&self.state).filter(|v| v["submits"].as_u64() >= Some(n))
        })
        .unwrap_or_else(|| {
            panic!(
                "the fixture did not report submit #{n}; state: {:?}",
                read_state(&self.state)
            )
        })
    }

    fn node(&self, control_id: u32) -> ElementNode {
        let tree = self
            .platform
            .element_tree(&TreeRequest {
                window: self.window,
                max_nodes: 500,
                max_depth: 64,
            })
            .expect("read the fixture's element tree");
        fn find(n: &ElementNode, id: &str) -> Option<ElementNode> {
            if n.automation_id == id {
                return Some(n.clone());
            }
            n.children.iter().find_map(|c| find(c, id))
        }
        find(&tree, &control_id.to_string())
            .unwrap_or_else(|| panic!("control {control_id} is not in the element tree"))
    }

    fn wait_stopped(&self, stopped: bool) -> bool {
        wait_for(Duration::from_secs(3), || {
            (self.safety.is_stopped() == stopped).then_some(())
        })
        .is_some()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        // Never leave the session's shared stop signaled for the next test.
        self.safety.resume();
        let _ = self.fixture.kill();
        let _ = self.fixture.wait();
        let _ = std::fs::remove_file(&self.state);
    }
}

const NAME: u32 = 101;
const PASSWORD: u32 = 102;
const SUBSCRIBE: u32 = 103;
const SUBMIT: u32 = 104;
const NOTES: u32 = 105;

#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn platform_reports_the_desktop() {
    let rig = Rig::new();
    let p = &rig.platform;
    assert_eq!(p.desktop_state(), DesktopState::Normal);
    let displays = p.displays().expect("displays");
    println!("displays: {displays:?}");
    assert!(!displays.is_empty());
    assert!(displays.iter().any(|d| d.primary));
    let w = p
        .windows()
        .expect("windows")
        .into_iter()
        .find(|w| w.id == rig.window)
        .expect("the fixture is listed");
    println!("fixture window: {w:?}");
    assert_eq!(w.process.to_lowercase(), "diving-fixture.exe");
    assert_eq!(w.pid, rig.fixture.id());
    assert!(!w.elevated);
    assert!(w.topmost);
    assert!(w.rect.w >= 400 && w.rect.h >= 300, "frame {:?}", w.rect);
    assert_eq!(
        p.window_at(w.rect.center()).expect("window_at"),
        Some(rig.window)
    );

    let img = p.capture(w.rect).expect("capture");
    assert_eq!((img.width as i32, img.height as i32), (w.rect.w, w.rect.h));
    let mut colors = std::collections::HashSet::new();
    for px in img.bgra.chunks(4) {
        colors.insert((px[0], px[1], px[2]));
    }
    println!("distinct colors in the capture: {}", colors.len());
    assert!(colors.len() > 8, "the capture looks blank");

    let modules = p.process_modules(w.pid);
    assert!(modules.iter().any(|m| m == "user32.dll"), "{modules:?}");
}

/// An untitled tool window (the fixture's drop-down-like popup) is a popup:
/// the platform lists it, agents are not shown it as a window, and acting
/// on it and capturing it follow its app's rules (on the deny list here).
#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn popups_follow_their_apps_rules() {
    let mut cfg = config();
    cfg.apps.deny.push("diving-fixture.exe".into());
    let rig = Rig::build(cfg, true, &["--popup"]);
    let p = &rig.platform;
    let popup = wait_for(Duration::from_secs(5), || {
        p.windows()
            .ok()?
            .into_iter()
            .find(|w| w.pid == rig.fixture.id() && w.popup)
    })
    .expect("the fixture's popup is listed, marked as a popup");
    println!("popup: {popup:?}");
    assert!(popup.title.is_empty());
    assert!(!popup.uncaptured);
    let c = popup.rect.center();
    assert_eq!(p.window_at(c).expect("window_at"), Some(popup.id));

    let listed = rig.ok("windows", json!({})).text;
    assert_eq!(
        listed.matches("(private: diving-fixture.exe)").count(),
        1,
        "{listed}"
    );
    let r = popup.rect;
    let shot = rig.ok(
        "screenshot",
        json!({"region": {"x": r.x, "y": r.y, "width": r.w, "height": r.h}}),
    );
    assert!(
        shot.text
            .contains("blacked out private apps: diving-fixture.exe"),
        "{}",
        shot.text
    );
    let msg = rig.err("click", json!({"x": c.x, "y": c.y, "space": "screen"}));
    assert!(msg.contains("deny list"), "{msg}");
}

#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn pointer_lands_on_the_exact_pixel() {
    let rig = Rig::new();
    let p = &rig.platform;
    p.activate().expect("arm the hooks");
    let displays = p.displays().expect("displays");
    let mut misses = Vec::new();
    for d in &displays {
        let r = d.rect;
        let xs = [
            r.x,
            r.x + 1,
            r.x + r.w / 3,
            r.x + r.w / 2 + 1,
            r.x + r.w - 2,
            r.x + r.w - 1,
        ];
        let ys = [
            r.y,
            r.y + 1,
            r.y + r.h / 3,
            r.y + r.h / 2 + 1,
            r.y + r.h - 2,
            r.y + r.h - 1,
        ];
        for &x in &xs {
            for &y in &ys {
                let target = Point::new(x, y);
                p.send_input(&InputEvent::MouseMove(target)).expect("move");
                let at = p.cursor_pos().expect("cursor");
                if at != target {
                    misses.push((target, at));
                }
            }
        }
    }
    assert!(misses.is_empty(), "the pointer missed: {misses:?}");
}

#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn fills_and_submits_the_form() {
    let rig = Rig::new();
    let outline = rig.ok("observe", json!({"window": rig.title}));
    assert!(!outline.text.contains(SECRET));

    let name = rig.ref_of(NAME);
    let password = rig.ref_of(PASSWORD);
    let subscribe = rig.ref_of(SUBSCRIBE);
    let notes = rig.ref_of(NOTES);
    let submit = rig.ref_of(SUBMIT);

    let mut outputs = Vec::new();
    outputs.push(rig.ok("type", json!({"ref": name, "text": "Ada Lovelace"})));
    outputs.push(rig.ok("type", json!({"ref": password, "text": SECRET})));
    outputs.push(rig.ok("click", json!({"ref": subscribe})));
    outputs.push(rig.ok(
        "type",
        json!({"ref": notes, "text": "Line one\nLine two ✓ 😀"}),
    ));
    outputs.push(rig.ok("click", json!({"ref": submit})));

    let s = rig.submitted(1);
    assert_eq!(s["name"], "Ada Lovelace");
    assert_eq!(s["password"], SECRET);
    assert_eq!(s["subscribed"], true);
    assert_eq!(s["notes"], "Line one\r\nLine two ✓ 😀");

    // The password never comes back out.
    let after = rig.ok("observe", json!({"window": rig.title}));
    outputs.push(after.clone());
    let pw_line = after
        .text
        .lines()
        .find(|l| l.contains(&format!("[ref={password}]")) || l.contains(&format!("[{password}]")))
        .unwrap_or_else(|| panic!("the password field is not in the outline:\n{}", after.text));
    assert!(pw_line.contains("password"), "{pw_line}");
    let denied = rig.err("read", json!({"ref": password}));
    assert!(denied.starts_with("denied_by_policy"), "{denied}");
    let full = rig.ok("read", json!({"window": rig.title}));
    outputs.push(full);
    let shot = rig.ok("screenshot", json!({"window": rig.title}));
    assert!(shot.image.is_some());
    assert!(
        shot.text.contains("blacked out password fields"),
        "the screenshot did not mask the password field: {}",
        shot.text
    );
    outputs.push(shot);
    for o in &outputs {
        assert!(!o.text.contains(SECRET), "the password leaked: {}", o.text);
    }

    // Values read back through UI Automation.
    assert_eq!(rig.text_of(&name), "Ada Lovelace");
    assert_eq!(
        rig.text_of(&notes).replace("\r\n", "\n"),
        "Line one\nLine two ✓ 😀"
    );

    // Replace, then submit with Enter from a one-line field.
    rig.ok(
        "type",
        json!({"ref": name, "text": "Grace Hopper", "replace": true, "submit": true}),
    );
    let s = rig.submitted(2);
    assert_eq!(s["name"], "Grace Hopper");
}

#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn element_actions_work_without_the_mouse() {
    let rig = Rig::new();
    let name = rig.ref_of(NAME);
    let subscribe = rig.ref_of(SUBSCRIBE);
    let submit = rig.ref_of(SUBMIT);

    rig.ok("element", json!({"ref": subscribe, "action": "toggle"}));
    let n = rig.node(SUBSCRIBE);
    assert_eq!(n.state.toggle, Some(diving_core::tree::Toggle::On), "{n:?}");

    rig.ok(
        "element",
        json!({"ref": name, "action": "set_value", "value": "Set by UIA ✓"}),
    );
    assert_eq!(rig.text_of(&name), "Set by UIA ✓");

    rig.ok("element", json!({"ref": submit, "action": "invoke"}));
    let s = rig.submitted(1);
    assert_eq!(s["name"], "Set by UIA ✓");
    assert_eq!(s["subscribed"], true);

    // The tree has the controls with their roles and states.
    let pw = rig.node(PASSWORD);
    assert!(pw.state.password, "{pw:?}");
    assert!(pw.value.is_none(), "a password field's value was read");
    let focused = rig.platform.focused_element().expect("focused element");
    println!("focused: {focused:?}");
    let at = rig
        .platform
        .element_at(rig.node(NAME).rect.center())
        .expect("element_at")
        .expect("an element under the name field");
    assert_eq!(at.automation_id, NAME.to_string(), "{at:?}");
}

#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn escape_twice_from_another_process_stops_everything() {
    let rig = Rig::new();
    let name = rig.ref_of(NAME);
    rig.ok("click", json!({"ref": name})); // arms the hooks
    assert!(rig.safety.hooks_alive());
    assert!(!rig.safety.is_stopped());

    assert!(
        helper(&["--inject-escape"]),
        "the helper could not press Esc"
    );
    assert!(rig.wait_stopped(true), "Esc Esc did not stop Diving");
    assert!(
        rig.safety.stop_reason().contains("Esc"),
        "{}",
        rig.safety.stop_reason()
    );
    assert!(
        wait_for(Duration::from_secs(2), || rig
            .platform
            .stop_signaled()
            .then_some(()))
        .is_some(),
        "the stop did not reach the shared stop event"
    );
    let e = rig.err("click", json!({"ref": name}));
    assert!(e.starts_with("stopped_by_user"), "{e}");
    let e = rig.err("type", json!({"ref": name, "text": "nope"}));
    assert!(e.starts_with("stopped_by_user"), "{e}");
    let st = rig.ok("status", json!({}));
    assert!(st.text.contains("Stopped: YES"), "{}", st.text);
    // A stop is total: the agent cannot even look until the user resumes.
    let e = rig.err("observe", json!({"window": rig.title}));
    assert!(e.starts_with("stopped_by_user"), "{e}");

    rig.safety.resume();
    assert!(
        wait_for(Duration::from_secs(2), || (!rig.platform.stop_signaled())
            .then_some(()))
        .is_some(),
        "resume did not clear the shared stop event"
    );
    assert!(rig.wait_stopped(false));
    rig.ok("type", json!({"ref": name, "text": "after resume"}));
}

#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn the_agents_own_escape_does_not_stop() {
    let rig = Rig::new();
    let name = rig.ref_of(NAME);
    rig.ok("key", json!({"ref": name, "keys": "escape", "repeat": 3}));
    std::thread::sleep(Duration::from_millis(400));
    assert!(
        !rig.safety.is_stopped(),
        "the agent's own Esc stopped Diving"
    );
    rig.ok("key", json!({"keys": "escape, escape"}));
    std::thread::sleep(Duration::from_millis(400));
    assert!(
        !rig.safety.is_stopped(),
        "the agent's own Esc stopped Diving"
    );
}

#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn a_stop_from_another_process_reaches_this_one() {
    let rig = Rig::new();
    let name = rig.ref_of(NAME);
    assert!(
        helper(&["--signal-stop"]),
        "the helper could not signal the stop"
    );
    assert!(
        rig.wait_stopped(true),
        "the shared stop did not reach this process"
    );
    assert_eq!(rig.safety.stop_reason(), "stop signaled by the e2e fixture");
    let e = rig.err("click", json!({"ref": name}));
    assert!(e.starts_with("stopped_by_user"), "{e}");
    rig.safety.resume();
    assert!(rig.wait_stopped(false));
    rig.ok("click", json!({"ref": name}));
}

/// The "user" (a helper process, untagged input) acts 600 ms into a long
/// typing action: the typing stops part-way and resumes once they are idle.
fn takeover_interrupts_typing(user_action: &[&str]) {
    let mut cfg = config();
    cfg.input.type_delay_ms = 15;
    let rig = Rig::with(cfg);
    let notes = rig.ref_of(NOTES);
    rig.ok("click", json!({"ref": notes})); // arms the hooks
    // 300 characters at 15 ms or more each take at least 4.5 s.
    let long = "abcdefghij".repeat(30);
    let mut user = Command::new(FIXTURE)
        .args(user_action)
        .spawn()
        .expect("start the helper");
    let e = rig.err("type", json!({"ref": notes, "text": long}));
    let _ = user.wait();
    assert!(e.starts_with("user_active"), "{e}");
    let typed = rig.text_of(&notes);
    println!(
        "typed {} of {} characters before the takeover",
        typed.len(),
        long.len()
    );
    assert!(!typed.is_empty() && typed.len() < long.len(), "{typed:?}");
    assert!(
        long.starts_with(&typed),
        "typed text is not a prefix: {typed:?}"
    );
    // Once the user has been idle long enough, typing works again.
    std::thread::sleep(Duration::from_millis(1600));
    rig.ok("type", json!({"ref": notes, "text": "!"}));
}

#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn a_key_press_by_the_user_interrupts_typing() {
    takeover_interrupts_typing(&["--inject-key", "600"]);
}

#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn the_mouse_wheel_by_the_user_interrupts_typing() {
    takeover_interrupts_typing(&["--inject-wheel", "600"]);
}

#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn the_stop_hotkey_from_another_process_stops() {
    let rig = Rig::new();
    let name = rig.ref_of(NAME);
    rig.ok("click", json!({"ref": name})); // arms the hooks
    assert!(
        helper(&["--inject-hotkey"]),
        "the helper could not press the hotkey"
    );
    assert!(rig.wait_stopped(true), "Ctrl+Alt+End did not stop Diving");
    assert!(
        rig.safety.stop_reason().contains("hotkey"),
        "{}",
        rig.safety.stop_reason()
    );
    let e = rig.err("click", json!({"ref": name}));
    assert!(e.starts_with("stopped_by_user"), "{e}");
    rig.safety.resume();
    assert!(rig.wait_stopped(false));
}

#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn a_covered_window_is_raised_before_clicking() {
    let rig = Rig::plain();
    let subscribe = rig.ref_of(SUBSCRIBE);
    // A second fixture opens at the same place, on top of the first.
    let title = format!("{} cover", rig.title);
    let mut cover = Command::new(FIXTURE)
        .args(["--title", &title, "--exit-after", "60"])
        .spawn()
        .expect("start the covering fixture");
    let cover_id = wait_for(Duration::from_secs(15), || {
        rig.platform
            .windows()
            .ok()?
            .into_iter()
            .find(|w| w.title == title)
            .map(|w| w.id)
    })
    .expect("the covering window did not appear");
    rig.platform
        .window_action(cover_id, WindowAction::Focus)
        .expect("focus the covering window");
    let p = rig.node(SUBSCRIBE).rect.center();
    assert_eq!(
        rig.platform.window_at(p).expect("window_at"),
        Some(cover_id),
        "the cover does not cover the checkbox"
    );
    rig.ok("click", json!({"ref": subscribe}));
    assert_eq!(
        rig.node(SUBSCRIBE).state.toggle,
        Some(diving_core::tree::Toggle::On),
        "the click did not reach the covered window"
    );
    let cover_tree = rig
        .platform
        .element_tree(&TreeRequest {
            window: cover_id,
            max_nodes: 500,
            max_depth: 64,
        })
        .expect("the cover's tree");
    fn toggle_of(n: &ElementNode) -> Option<diving_core::tree::Toggle> {
        if n.automation_id == "103" {
            return n.state.toggle;
        }
        n.children.iter().find_map(toggle_of)
    }
    assert_eq!(
        toggle_of(&cover_tree),
        Some(diving_core::tree::Toggle::Off),
        "the click landed on the covering window"
    );
    let _ = cover.kill();
    let _ = cover.wait();
}

#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn scroll_and_drag_reach_the_app() {
    let rig = Rig::new();
    let notes = rig.ref_of(NOTES);
    let lines: Vec<String> = (1..=80).map(|i| format!("line {i}")).collect();
    rig.ok(
        "element",
        json!({"ref": notes, "action": "set_value", "value": lines.join("\r\n")}),
    );
    let scrollbar_value = || {
        let n = rig.node(NOTES);
        fn bar(n: &ElementNode) -> Option<String> {
            if n.role == diving_core::tree::Role::ScrollBar {
                return n.value.clone();
            }
            n.children.iter().find_map(bar)
        }
        bar(&n)
    };
    let before = scrollbar_value();
    println!("scroll bar before: {before:?}");
    rig.ok(
        "scroll",
        json!({"ref": notes, "direction": "down", "amount": 10}),
    );
    let after = wait_for(Duration::from_secs(3), || {
        scrollbar_value().filter(|v| Some(v) != before.as_ref())
    });
    println!("scroll bar after: {after:?}");
    assert!(after.is_some(), "scrolling did not move the scroll bar");

    // Drag the window by its title bar.
    let frame = |id| {
        rig.platform
            .windows()
            .expect("windows")
            .into_iter()
            .find(|w| w.id == id)
            .expect("listed")
            .rect
    };
    let r0 = frame(rig.window);
    let from = (r0.x + r0.w / 2, r0.y + 12);
    let to = (from.0 + 80, from.1 + 50);
    rig.ok(
        "drag",
        json!({"from_x": from.0, "from_y": from.1, "to_x": to.0, "to_y": to.1, "space": "screen"}),
    );
    let moved = wait_for(Duration::from_secs(3), || {
        let r = frame(rig.window);
        ((r.x - (r0.x + 80)).abs() <= 2 && (r.y - (r0.y + 50)).abs() <= 2).then_some(r)
    });
    assert!(
        moved.is_some(),
        "the window did not follow the drag: before {r0:?}, after {:?}",
        frame(rig.window)
    );
}

#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn a_second_agent_waits_for_the_lease() {
    let rig = Rig::new();
    let name = rig.ref_of(NAME);
    let mut other = Command::new(FIXTURE)
        .args(["--hold-lease", "4000"])
        .stdout(Stdio::piped())
        .spawn()
        .expect("start the helper");
    let mut line = String::new();
    BufReader::new(other.stdout.take().expect("stdout"))
        .read_line(&mut line)
        .expect("read the helper's output");
    assert_eq!(line.trim(), "held", "the helper did not take the lease");
    let e = rig.err("click", json!({"ref": name}));
    assert!(e.starts_with("busy"), "{e}");
    assert!(e.contains("e2e fixture"), "{e}");
    // Element actions do not need the lease.
    rig.ok(
        "element",
        json!({"ref": name, "action": "set_value", "value": "x"}),
    );
    assert!(other.wait().expect("helper").success());
    rig.ok("click", json!({"ref": name}));
}

#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn clipboard_round_trip_and_paste() {
    let rig = Rig::new();
    let name = rig.ref_of(NAME);
    let text = "Diving clipboard ✓ 😀 \"quoted\"";
    rig.ok("clipboard", json!({"action": "write", "text": text}));
    let r = rig.ok("clipboard", json!({"action": "read"}));
    assert!(r.text.contains(text), "{}", r.text);
    rig.ok(
        "type",
        json!({"ref": name, "text": "Pasted ✓", "method": "paste"}),
    );
    assert_eq!(rig.text_of(&name), "Pasted ✓");
    // Pasting puts the previous clipboard back.
    let r = rig.ok("clipboard", json!({"action": "read"}));
    assert!(r.text.contains(text), "{}", r.text);
}

#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn launch_passes_arguments_exactly() {
    let rig = Rig::new();
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let title = format!("Diving Launched {}-{n}", std::process::id());
    let state =
        std::env::temp_dir().join(format!("diving-e2e-launch-{}-{n}.json", std::process::id()));
    let _ = std::fs::remove_file(&state);
    let mut args: Vec<String> = vec![
        "--title".into(),
        title.clone(),
        "--state".into(),
        state.to_string_lossy().into_owned(),
        "--exit-after".into(),
        "30".into(),
    ];
    let tricky = [
        "a b",
        "quote\"inside",
        "trailing\\",
        "",
        "x\\\"y",
        "back\\\\slashes\\\\",
        "ünïcödé ✓ 😀",
        "%PATH%",
    ];
    args.extend(tricky.iter().map(|s| s.to_string()));
    let out = rig.ok("launch", json!({"program": FIXTURE, "args": args}));
    assert!(out.text.contains(&title), "{}", out.text);
    let s = wait_for(Duration::from_secs(10), || read_state(&state)).expect("launched state");
    let got: Vec<String> = s["args"]
        .as_array()
        .expect("args")
        .iter()
        .map(|v| v.as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(got, args);
    rig.ok("window", json!({"window": title, "action": "close"}));
    let gone = wait_for(Duration::from_secs(5), || {
        let wins = rig.platform.windows().ok()?;
        (!wins.iter().any(|w| w.title == title)).then_some(())
    });
    assert!(gone.is_some(), "the launched fixture did not close");
    let _ = std::fs::remove_file(&state);
}

#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn window_actions_change_the_window() {
    let rig = Rig::new();
    let info = |id| {
        rig.platform
            .windows()
            .expect("windows")
            .into_iter()
            .find(|w| w.id == id)
            .expect("listed")
    };
    let target = Rect::new(200, 150, 600, 440);
    rig.platform
        .window_action(rig.window, WindowAction::Move(target))
        .expect("move");
    let moved = wait_for(Duration::from_secs(3), || {
        let r = info(rig.window).rect;
        ((r.x - target.x).abs() <= 1
            && (r.y - target.y).abs() <= 1
            && (r.w - target.w).abs() <= 1
            && (r.h - target.h).abs() <= 1)
            .then_some(r)
    });
    assert!(
        moved.is_some(),
        "frame after move: {:?}",
        info(rig.window).rect
    );

    rig.ok("window", json!({"window": rig.title, "action": "minimize"}));
    assert!(
        wait_for(Duration::from_secs(3), || info(rig.window)
            .minimized
            .then_some(()))
        .is_some(),
        "not minimized"
    );
    rig.ok("window", json!({"window": rig.title, "action": "focus"}));
    assert!(
        wait_for(Duration::from_secs(3), || {
            let w = info(rig.window);
            (!w.minimized && w.foreground).then_some(())
        })
        .is_some(),
        "not restored to the foreground: {:?}",
        info(rig.window)
    );
    rig.ok("window", json!({"window": rig.title, "action": "maximize"}));
    assert!(
        wait_for(Duration::from_secs(3), || info(rig.window)
            .maximized
            .then_some(()))
        .is_some(),
        "not maximized"
    );
    rig.ok("window", json!({"window": rig.title, "action": "restore"}));
    assert!(
        wait_for(Duration::from_secs(3), || (!info(rig.window).maximized)
            .then_some(()))
        .is_some(),
        "not restored"
    );
}

#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn ocr_reads_the_status_line() {
    let rig = Rig::new();
    let out = rig.call("read", json!({"window": rig.title, "ocr": true}));
    if out.is_error && out.text.starts_with("unsupported") {
        println!(
            "OCR is not available on this machine; skipped: {}",
            out.text
        );
        return;
    }
    assert!(!out.is_error, "{}", out.text);
    assert!(
        out.text.contains("Status"),
        "OCR did not read the status line: {}",
        out.text
    );
}

// ------------------------------------------------------------- safety UI

/// The engine's settings with the pill and the outline turned on.
fn overlay_config() -> Config {
    let mut c = config();
    c.ui.show_overlay = true;
    c.ui.highlight_ms = 200;
    c
}

fn acting(target: Option<Rect>) -> diving_core::platform::Activity {
    diving_core::platform::Activity::Acting {
        client: "Agent A\u{202e}".into(),
        action: "click button \"Submit\"\r\nin diving-fixture.exe".into(),
        target,
    }
}

/// This process's USER and GDI objects (windows, menus, fonts, brushes…).
fn gui_objects() -> (u32, u32) {
    use windows::Win32::System::Threading::{
        GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetGuiResources,
    };
    // SAFETY: counts for this process; no pointers.
    unsafe {
        (
            GetGuiResources(GetCurrentProcess(), GR_USEROBJECTS),
            GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS),
        )
    }
}

/// This process's visible windows of a class, from the platform's list.
fn own_windows(p: &WindowsPlatform, class: &str) -> Vec<diving_core::platform::WindowInfo> {
    p.windows()
        .expect("windows")
        .into_iter()
        .filter(|w| w.class_name == class && w.pid == std::process::id())
        .collect()
}

/// A child control, as the user sees it.
struct Control {
    text: String,
    rect: Rect,
    enabled: bool,
}

/// The first child of `parent` with window class `class`.
fn child(parent: i64, class: &str) -> Control {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetWindowRect, GetWindowTextW};
    use windows::core::PCWSTR;
    let class: Vec<u16> = class.encode_utf16().chain([0]).collect();
    // SAFETY: plain queries on a window of this process, with valid buffers.
    unsafe {
        let h = FindWindowExW(
            Some(HWND(parent as isize as *mut core::ffi::c_void)),
            None,
            PCWSTR(class.as_ptr()),
            PCWSTR::null(),
        )
        .expect("the child control");
        let mut buf = [0u16; 512];
        let n = GetWindowTextW(h, &mut buf).max(0) as usize;
        let mut r = RECT::default();
        GetWindowRect(h, &mut r).expect("its rectangle");
        Control {
            text: String::from_utf16_lossy(&buf[..n]),
            rect: Rect::from_ltrb(r.left, r.top, r.right, r.bottom),
            enabled: IsWindowEnabled(h).as_bool(),
        }
    }
}

/// Move to `p` and click there with SendInput, as any other program would
/// (untagged: not Diving's own input).
fn click_untagged(p: Point) {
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
                dx: normalize(p.x, x0, w),
                dy: normalize(p.y, y0, h),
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

/// 4.3: the UI thread starts and stops again and again without leaving
/// threads, windows, fonts or brushes behind.
#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn the_ui_thread_starts_and_stops_without_leaks() {
    use diving_windows::ui::{Settings, Ui};
    let safety = Arc::new(SafetyState::new());
    let settings = Settings {
        pill: true,
        outline: true,
        tray: None,
    };
    let cycle = |n: usize| {
        let ui = Ui::start(safety.clone(), settings.clone()).expect("start the UI thread");
        ui.show(&acting(Some(Rect::new(200 + n as i32, 300, 80, 30))));
        assert!(ui.pill().is_some(), "the pill shows");
        ui.show(&diving_core::platform::Activity::Idle);
        assert!(ui.close(), "the UI thread ended in time");
    };
    cycle(0); // one-time costs: window classes, the font cache
    let before = gui_objects();
    for n in 1..=20 {
        cycle(n);
    }
    let after = gui_objects();
    println!("USER and GDI objects: before {before:?}, after 20 cycles {after:?}");
    assert!(
        after.0 <= before.0 + 2,
        "USER objects leak: {before:?} -> {after:?}"
    );
    assert!(
        after.1 <= before.1 + 2,
        "GDI objects leak: {before:?} -> {after:?}"
    );
}

/// How many pixels of two same-sized BGRA captures differ.
fn differing(a: &[u8], b: &[u8]) -> usize {
    if a.len() != b.len() {
        return usize::MAX;
    }
    a.chunks(4).zip(b.chunks(4)).filter(|(x, y)| x != y).count()
}

/// 4.5: the pill names the agent on one line, is a popup left out of
/// captures, and screenshots show what is behind it.
#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn the_pill_names_the_agent_and_stays_out_of_screenshots() {
    use diving_core::platform::Activity;
    use diving_windows::ui::PILL_CLASS;
    let safety = Arc::new(SafetyState::new());
    let p = WindowsPlatform::new(safety, &overlay_config()).expect("the Windows platform");
    let action = acting(Some(Rect::new(200, 500, 80, 30)));
    let hides = || {
        p.show_activity(&Activity::Idle);
        wait_for(Duration::from_secs(5), || p.pill().is_none().then_some(())).is_some()
    };
    // Where the pill goes, and what is there without it.
    p.show_activity(&action);
    let at = p.pill().expect("the pill shows");
    assert!(hides(), "the pill hides after the agent is idle");
    assert!(
        own_windows(&p, PILL_CLASS).is_empty(),
        "hidden, so not listed"
    );
    let before = p.capture(at).expect("capture before").bgra;

    p.show_activity(&action);
    assert_eq!(p.pill(), Some(at), "the same action, the same place");
    let pill = own_windows(&p, PILL_CLASS);
    assert_eq!(pill.len(), 1, "{pill:?}");
    let pill = &pill[0];
    println!("pill: {pill:?}");
    assert!(pill.popup && pill.uncaptured, "{pill:?}");
    assert!(pill.topmost && !pill.foreground, "{pill:?}");
    assert!(pill.rect.intersects(&at), "{at:?} vs {pill:?}");
    assert_eq!(
        child(pill.id, "Static").text,
        "Agent A: click button \"Submit\" in diving-fixture.exe"
    );
    let stop = child(pill.id, "Button");
    assert!(stop.text == "Stop" && stop.enabled);
    let shown = p.capture(at).expect("capture with the pill").bgra;
    assert!(hides(), "the pill hides again");
    let after = p.capture(at).expect("capture after").bgra;
    // The background may change on its own; the pill must not be in it.
    println!(
        "pixels that differ: shown/before {}, shown/after {}",
        differing(&shown, &before),
        differing(&shown, &after)
    );
    assert!(
        shown == before || shown == after,
        "the pill appears in screen captures"
    );
}

/// 4.5: a real click on the pill's Stop button stops every agent, and the
/// pill says so; its button then offers to resume (4.8), which only asks.
#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn the_pill_stop_button_stops_agents() {
    use diving_windows::ui::{PILL_CLASS, RESUME_TEXT, STOP_TEXT, STOPPED_TEXT};
    let rig = Rig::with(overlay_config());
    rig.platform.show_activity(&acting(None));
    let pill = own_windows(&rig.platform, PILL_CLASS);
    let pill = pill.first().expect("the pill").id;
    let stop = child(pill, "Button");
    assert!(stop.enabled && !rig.safety.is_stopped());
    click_untagged(stop.rect.center());
    assert!(
        rig.wait_stopped(true),
        "the Stop button did not stop agents"
    );
    assert!(
        rig.safety.stop_reason().contains("Stop button"),
        "{}",
        rig.safety.stop_reason()
    );
    let said = wait_for(Duration::from_secs(2), || {
        let label = child(pill, "Static");
        (label.text == STOPPED_TEXT).then_some(label)
    });
    assert!(said.is_some(), "{:?}", child(pill, "Static").text);
    let button = child(pill, "Button");
    assert_eq!(
        button.text, RESUME_TEXT,
        "the spent Stop offers the way back"
    );
    assert!(button.enabled);
    let msg = rig.err("observe", json!({}));
    assert!(msg.contains("stopped"), "{msg}");
    // The action the stop cut short ends (Idle), but the pill keeps
    // offering Resume for longer than its usual linger (2.5 s).
    rig.platform
        .show_activity(&diving_core::platform::Activity::Idle);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(
        own_windows(&rig.platform, PILL_CLASS).len(),
        1,
        "the pill went with the action"
    );

    // 4.8: the pill's Resume only asks. The question takes the pill's
    // place, and a program's click on its Resume button is ignored.
    click_untagged(button.rect.center());
    let q = Asking::opened(RESUME_TITLE);
    assert!(
        own_windows(&rig.platform, PILL_CLASS).is_empty(),
        "the pill stayed"
    );
    q.arm(ID_RESUME, ID_STAY);
    let r = window_rect(q.item(ID_RESUME));
    click_untagged(Point::new(r.x + r.w / 2, r.y + r.h / 2));
    q.shows(NotTheUser::Injected, "a SendInput click on Resume");
    drop(q); // closing the question: agents stay stopped
    let gone = wait_for(Duration::from_secs(3), || {
        visible_own(CONFIRM_CLASS).is_empty().then_some(())
    });
    assert!(gone.is_some(), "the question stayed");
    assert!(rig.safety.is_stopped(), "agents were resumed");

    // Once the user has resumed them, the next action brings Stop back.
    rig.safety.resume();
    rig.platform.show_activity(&acting(None));
    let button = child(pill, "Button");
    assert_eq!(button.text, STOP_TEXT);
    assert!(button.enabled);
}

/// 4.5: the pill never hides a target from the policy or catches an
/// agent's click: asked what is under it, the platform moves it first.
#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn the_pill_moves_out_of_the_way_of_a_click() {
    use diving_windows::ui::PILL_CLASS;
    let rig = Rig::with(overlay_config());
    rig.platform.show_activity(&acting(None));
    let before = rig.platform.pill().expect("the pill shows");
    let p = before.center();
    let under = rig.platform.window_at(p).expect("window_at");
    let after = rig.platform.pill().expect("the pill still shows");
    println!("pill {before:?} -> {after:?}; under {p:?}: {under:?}");
    assert!(!after.contains(p), "the pill is still at {p:?}");
    let pill = own_windows(&rig.platform, PILL_CLASS);
    assert_eq!(pill.len(), 1);
    assert!(pill[0].rect.intersects(&after) && !pill[0].rect.contains(p));
    assert_ne!(under, Some(pill[0].id), "the hit test found the pill");
}

/// 4.6: the outline surrounds its target without covering it, is left
/// out of captures, and hit tests (so clicks) go through it.
#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn the_outline_surrounds_the_target_and_lets_clicks_through() {
    use diving_windows::ui::OUTLINE_CLASS;
    let rig = Rig::with(overlay_config());
    let submit = rig.node(SUBMIT).rect;
    let around = submit.inflate(12);
    rig.platform.show_activity(&acting(Some(submit)));
    let bars = own_windows(&rig.platform, OUTLINE_CLASS);
    println!(
        "target {submit:?}; bars {:?}",
        bars.iter().map(|b| b.rect).collect::<Vec<_>>()
    );
    assert_eq!(bars.len(), 4);
    for b in &bars {
        assert!(b.popup && b.uncaptured, "{b:?}");
        assert!(!b.rect.intersects(&submit), "{b:?} covers the target");
        assert!(around.intersects(&b.rect), "{b:?} is not around the target");
        let on_bar = b.rect.center();
        assert_eq!(
            rig.platform.window_at(on_bar).expect("window_at"),
            Some(rig.window),
            "a click at {on_bar:?} would not reach the fixture"
        );
    }
    // Where the bars are, a capture shows the fixture with or without them.
    let idle = diving_core::platform::Activity::Idle;
    let shots = || -> Vec<Vec<u8>> {
        bars.iter()
            .map(|b| rig.platform.capture(b.rect).expect("capture").bgra)
            .collect()
    };
    rig.platform.show_activity(&idle);
    assert!(
        own_windows(&rig.platform, OUTLINE_CLASS).is_empty(),
        "the outline hides when the agent is idle"
    );
    let before = shots();
    rig.platform.show_activity(&acting(Some(submit)));
    let again = own_windows(&rig.platform, OUTLINE_CLASS);
    assert!(
        again.len() == 4 && again.iter().all(|a| bars.iter().any(|b| b.rect == a.rect)),
        "the same target, the same outline: {again:?}"
    );
    let during = shots();
    rig.platform.show_activity(&idle);
    let after = shots();
    assert!(
        during == before || during == after,
        "the outline appears in captures"
    );
}

// ------------------------------------------------------------------ tray

fn tray_settings(name: &str) -> diving_windows::ui::Settings {
    let dir = std::env::temp_dir().join(format!("diving-e2e-tray-{}-{name}", std::process::id()));
    diving_windows::ui::Settings {
        pill: false,
        outline: false,
        tray: Some(diving_windows::tray::TrayInfo {
            logs_dir: dir.join("logs"),
            config_file: dir.join("config.toml"),
            stop_keys: "press Esc twice".into(),
            // As in an agent's own process (diving-app's tray, with Quit,
            // is tested in crates/diving-app/tests/app.rs).
            doctor: None,
            quit: false,
        }),
    }
}

fn hwnd(h: isize) -> windows::Win32::Foundation::HWND {
    windows::Win32::Foundation::HWND(h as *mut core::ffi::c_void)
}

/// A window's text (the tray window's says what it does with the icon).
fn window_text(h: isize) -> String {
    use windows::Win32::UI::WindowsAndMessaging::GetWindowTextW;
    let mut buf = [0u16; 256];
    // SAFETY: a plain query with a valid buffer.
    let n = unsafe { GetWindowTextW(hwnd(h), &mut buf) }.max(0) as usize;
    String::from_utf16_lossy(&buf[..n])
}

fn wait_text(h: isize, want: &str) -> bool {
    wait_for(Duration::from_secs(10), || {
        (window_text(h) == want).then_some(())
    })
    .is_some()
}

/// Where the shell shows the tray icon of this window, if it has one.
fn icon_rect(h: isize) -> Option<Rect> {
    use windows::Win32::UI::Shell::{NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect};
    let id = NOTIFYICONIDENTIFIER {
        cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: hwnd(h),
        uID: diving_windows::tray::TRAY_UID,
        ..Default::default()
    };
    // SAFETY: a valid identifier.
    unsafe { Shell_NotifyIconGetRect(&id) }
        .ok()
        .map(|r| Rect::from_ltrb(r.left, r.top, r.right, r.bottom))
}

/// Whether the session has a taskbar with a notification area.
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

/// The visible windows of a class that belong to this process.
fn visible_own(class: &str) -> Vec<isize> {
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, GetWindowThreadProcessId, IsWindowVisible,
    };
    let class: Vec<u16> = class.encode_utf16().chain([0]).collect();
    let mut found = Vec::new();
    let mut after = None;
    for _ in 0..500 {
        // SAFETY: plain queries.
        let Ok(h) =
            (unsafe { FindWindowExW(None, after, windows::core::PCWSTR(class.as_ptr()), None) })
        else {
            break;
        };
        after = Some(h);
        let mut pid = 0;
        // SAFETY: plain queries with a valid out pointer.
        unsafe {
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid == std::process::id() && IsWindowVisible(h).as_bool() {
                found.push(h.0 as isize);
            }
        }
    }
    found
}

/// 4.4: one icon per session. The first UI thread with a tray shows it, a
/// second stands by, and takes over the moment the first ends.
#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn one_tray_icon_per_session_and_the_next_takes_over() {
    use diving_windows::tray::{NO_TASKBAR, SHOWING, STANDING_BY};
    use diving_windows::ui::Ui;
    let taskbar = has_taskbar();
    let shows = if taskbar { SHOWING } else { NO_TASKBAR };
    println!("taskbar: {taskbar}");
    let safety = Arc::new(SafetyState::new());
    let a = Ui::start(safety.clone(), tray_settings("a")).expect("the first UI thread");
    let wa = a.tray_window().expect("the first tray window");
    assert!(wait_text(wa, shows), "first: {}", window_text(wa));
    let b = Ui::start(safety.clone(), tray_settings("b")).expect("the second UI thread");
    let wb = b.tray_window().expect("the second tray window");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(window_text(wb), STANDING_BY);
    if taskbar {
        println!("the icon: {:?}", icon_rect(wa));
        assert!(
            icon_rect(wa).is_some(),
            "the shell has no icon for the owner"
        );
        assert!(icon_rect(wb).is_none(), "the second also shows an icon");
    }
    assert!(a.close(), "the first UI thread ended");
    assert!(wait_text(wb, shows), "no takeover: {}", window_text(wb));
    if taskbar {
        assert!(
            icon_rect(wb).is_some(),
            "the shell has no icon for the new owner"
        );
        assert!(icon_rect(wa).is_none(), "the old icon stayed");
    }
    assert!(b.close());
}

/// The items of the menu a tray window opens when its icon is
/// right-clicked; the menu is then closed without choosing anything.
fn tray_menu(w: isize) -> Vec<(String, bool)> {
    use diving_windows::tray::{TRAY_CALLBACK, TRAY_UID};
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMenuItemCount, GetMenuState, GetMenuStringW, HMENU, MF_BYPOSITION, MF_GRAYED,
        MN_GETHMENU, PostMessageW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, SendMessageW,
        WM_CANCELMODE, WM_CONTEXTMENU, WM_KEYDOWN,
    };
    let (x, y) = (600u32, 500u32);
    // As the shell reports a right-click (NOTIFYICON_VERSION_4).
    // SAFETY: posting to our own window.
    unsafe {
        PostMessageW(
            Some(hwnd(w)),
            TRAY_CALLBACK,
            WPARAM(((y << 16) | x) as usize),
            LPARAM(((TRAY_UID << 16) | WM_CONTEXTMENU) as isize),
        )
        .expect("post the click");
    }
    let menu = wait_for(Duration::from_secs(5), || {
        visible_own("#32768").first().copied()
    })
    .expect("the menu did not open");
    // SAFETY: asks the menu window for its menu, then reads it.
    let items = unsafe {
        let m =
            HMENU(SendMessageW(hwnd(menu), MN_GETHMENU, None, None).0 as *mut core::ffi::c_void);
        (0..GetMenuItemCount(Some(m)).max(0) as u32)
            .map(|i| {
                let mut buf = [0u16; 128];
                let n = GetMenuStringW(m, i, Some(&mut buf), MF_BYPOSITION).max(0) as usize;
                let grayed = GetMenuState(m, i, MF_BYPOSITION) & MF_GRAYED.0 != 0;
                (String::from_utf16_lossy(&buf[..n]), grayed)
            })
            .collect()
    };
    // Close it as a click elsewhere would.
    // SAFETY: messages to our own windows.
    unsafe {
        let _ = SendMessageTimeoutW(
            hwnd(w),
            WM_CANCELMODE,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            2000,
            None,
        );
    }
    if wait_for(Duration::from_secs(2), || {
        visible_own("#32768").is_empty().then_some(())
    })
    .is_none()
    {
        // SAFETY: a key message to the menu window of this process.
        unsafe {
            let _ = PostMessageW(
                Some(hwnd(menu)),
                WM_KEYDOWN,
                WPARAM(VK_ESCAPE.0 as usize),
                LPARAM(0),
            );
        }
    }
    assert!(
        wait_for(Duration::from_secs(5), || visible_own("#32768")
            .is_empty()
            .then_some(()))
        .is_some(),
        "the menu did not close"
    );
    items
}

/// 4.4: the menu, opened as the shell does, says what agents are doing
/// and offers Stop first; the command it sends for "Stop all agents" stops
/// them, after which the menu says so, Stop is spent and Resume is offered
/// (4.8), which only asks.
#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn the_tray_menu_stops_agents() {
    use diving_windows::tray::{ID_RESUME, ID_STOP, STANDING_BY};
    use diving_windows::ui::Ui;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_COMMAND,
    };
    let safety = Arc::new(SafetyState::new());
    let ui = Ui::start(safety.clone(), tray_settings("menu")).expect("the UI thread");
    let w = ui.tray_window().expect("the tray window");
    assert!(
        wait_for(Duration::from_secs(10), || (window_text(w) != STANDING_BY)
            .then_some(()))
        .is_some(),
        "this thread never got the icon"
    );
    let items = tray_menu(w);
    println!("menu: {items:?}");
    let names: Vec<&str> = items.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        [
            "No agent is acting",
            "",
            "&Stop all agents",
            "&Resume agents\u{2026}",
            "",
            "Open &logs folder",
            "Open s&ettings",
            "",
            "&About Diving"
        ]
    );
    assert!(items[0].1 && !items[2].1 && items[3].1, "{items:?}");
    assert!(!safety.is_stopped(), "closing the menu chose nothing");

    // What the menu sends when one of its items is chosen.
    let choose = |id: u16| {
        // SAFETY: a message to our own window.
        unsafe {
            let _ = SendMessageTimeoutW(
                hwnd(w),
                WM_COMMAND,
                WPARAM(id as usize),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                5000,
                None,
            );
        }
    };
    choose(ID_STOP);
    assert!(safety.is_stopped(), "the tray's Stop did not stop agents");
    assert!(
        safety.stop_reason().contains("tray"),
        "{}",
        safety.stop_reason()
    );
    let items = tray_menu(w);
    println!("menu while stopped: {items:?}");
    assert_eq!(items[0].0, "Agents are stopped");
    assert!(
        items[2].1 && !items[3].1,
        "while stopped, Stop is spent and Resume offered: {items:?}"
    );

    // 4.8: Resume only asks (the question answers to the user alone), at
    // most once at a time, and the question goes when the UI closes.
    choose(ID_RESUME);
    let q = Asking::opened(RESUME_TITLE);
    choose(ID_RESUME);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        visible_own(CONFIRM_CLASS),
        vec![q.dialog],
        "a second question"
    );
    assert!(safety.is_stopped());
    assert!(ui.close(), "the UI or its question did not end");
    assert!(
        visible_own(CONFIRM_CLASS).is_empty(),
        "the question outlived its UI"
    );
    assert!(safety.is_stopped(), "closing resumed the agents");
}

/// Invariant 7 at the keyboard: keys go to the foreground window, so they
/// are refused while one of Diving's is there (its hidden tray window stays
/// in the foreground after its menu closes), whatever the engine resolved;
/// letting go of a key still works; and the tray window ignores WM_CLOSE,
/// so Alt+F4 cannot take the icon away.
#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn keys_never_reach_a_diving_window() {
    use diving_core::error::ErrorCode;
    use diving_core::keys::Vk;
    use diving_windows::ui::Ui;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        IsWindow, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_CLOSE,
    };
    let rig = Rig::new();
    let ui = Ui::start(rig.safety.clone(), tray_settings("keys")).expect("the UI thread");
    let w = ui.tray_window().expect("the tray window");
    rig.platform
        .window_action(w as i64, WindowAction::Focus)
        .expect("put the tray window in the foreground");

    let e = rig.err("key", json!({"keys": "alt+f4"}));
    assert!(
        e.contains("denied_by_policy") && e.contains("Diving's own windows"),
        "{e}"
    );
    let a = Vk(0x41);
    let e = rig
        .platform
        .send_input(&InputEvent::Key { vk: a, down: true })
        .expect_err("a key went to Diving's window");
    assert_eq!(e.code, ErrorCode::DeniedByPolicy, "{e:?}");
    rig.platform
        .send_input(&InputEvent::Key { vk: a, down: false })
        .expect("letting go of a key is always allowed");

    // SAFETY: a message to our own window.
    unsafe {
        let _ = SendMessageTimeoutW(
            hwnd(w),
            WM_CLOSE,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            5000,
            None,
        );
    }
    // SAFETY: a plain query.
    assert!(
        unsafe { IsWindow(Some(hwnd(w))) }.as_bool(),
        "WM_CLOSE destroyed the tray window"
    );

    // Back in the app, keys flow again (nothing cached the refusal).
    rig.focus();
    let shift = Vk(0x10);
    rig.platform
        .send_input(&InputEvent::Key {
            vk: shift,
            down: true,
        })
        .expect("a key to the app");
    rig.platform
        .send_input(&InputEvent::Key {
            vk: shift,
            down: false,
        })
        .expect("a key to the app");
    assert!(ui.close());
}

/// 4.4: About names the version and how to stop agents.
#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn the_tray_about_box_says_how_to_stop() {
    use diving_windows::tray::{ID_ABOUT, STANDING_BY};
    use diving_windows::ui::Ui;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, GetWindowTextW, PostMessageW, WM_CLOSE, WM_COMMAND,
    };
    let safety = Arc::new(SafetyState::new());
    let ui = Ui::start(safety, tray_settings("about")).expect("the UI thread");
    let w = ui.tray_window().expect("the tray window");
    assert!(
        wait_for(Duration::from_secs(10), || (window_text(w) != STANDING_BY)
            .then_some(()))
        .is_some()
    );
    // Posted: the box is modal, so a sent message would wait for it.
    // SAFETY: posting to our own window.
    unsafe {
        PostMessageW(
            Some(hwnd(w)),
            WM_COMMAND,
            WPARAM(ID_ABOUT as usize),
            LPARAM(0),
        )
        .expect("post");
    }
    let dialog = wait_for(Duration::from_secs(5), || {
        visible_own("#32770")
            .into_iter()
            .find(|&d| window_text(d) == "About Diving")
    })
    .expect("the About box did not open");
    // The message is the box's static text.
    // SAFETY: plain queries on a dialog of this process.
    let text = unsafe {
        let mut after = None;
        let mut all = String::new();
        while let Ok(h) =
            FindWindowExW(Some(hwnd(dialog)), after, windows::core::w!("Static"), None)
        {
            after = Some(h);
            let mut buf = [0u16; 2048];
            let n = GetWindowTextW(h, &mut buf).max(0) as usize;
            all.push_str(&String::from_utf16_lossy(&buf[..n]));
        }
        all
    };
    println!("About:\n{text}");
    // SAFETY: closing a dialog of this process.
    unsafe {
        let _ = PostMessageW(Some(hwnd(dialog)), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    assert!(
        wait_for(Duration::from_secs(5), || visible_own("#32770")
            .is_empty()
            .then_some(()))
        .is_some(),
        "the About box did not close"
    );
    assert!(text.contains(env!("CARGO_PKG_VERSION")), "{text}");
    assert!(text.contains("press Esc twice"), "{text}");
    assert!(text.contains("config.toml"), "{text}");
    assert!(ui.close());
}

// ------------------------------------------------- 4.7: the confirmation

use diving_core::safety::NotTheUser;
use diving_windows::confirm::{self, Asked, CONFIRM_CLASS, Outcome, STATUS_ID};
use diving_windows::confirm_model::{self, ID_ALLOW, ID_ALLOW_SESSION, ID_DENY};

fn question(timeout: Duration) -> confirm_model::Question {
    confirm_model::confirmation(
        "e2e agent",
        "click button \"Submit\" in diving-fixture.exe",
        &["its name has \"submit\"".into()],
        timeout,
        None,
    )
}

/// A question asked on its own thread, as the engine's call does (or one
/// that Diving opened itself: no thread); denied (closed) if the test ends
/// before it is answered.
struct Asking<T = Asked> {
    dialog: isize,
    thread: Option<std::thread::JoinHandle<T>>,
}

impl Asking {
    fn start(q: confirm_model::Question, end: impl Fn() -> bool + Send + 'static) -> Asking {
        Asking::run(move || confirm::ask(&q, &end))
    }
}

impl Asking<()> {
    /// The question with this title that Diving opened in this process.
    fn opened(title: &str) -> Asking<()> {
        Asking {
            dialog: wait_question(title).expect("the question did not show"),
            thread: None,
        }
    }
}

/// This process's visible question with this title.
fn wait_question(title: &str) -> Option<isize> {
    wait_for(Duration::from_secs(10), || {
        visible_own(CONFIRM_CLASS)
            .into_iter()
            .find(|&h| window_text(h) == title)
    })
}

impl<T: std::fmt::Debug + Send + 'static> Asking<T> {
    /// Run `asks` on a thread of its own and find the question it shows.
    fn run(asks: impl FnOnce() -> T + Send + 'static) -> Asking<T> {
        let thread = std::thread::spawn(asks);
        let dialog = wait_for(Duration::from_secs(10), || {
            visible_own(CONFIRM_CLASS).first().copied()
        })
        .expect("the question did not show");
        Asking {
            dialog,
            thread: Some(thread),
        }
    }

    fn item(&self, id: i32) -> isize {
        use windows::Win32::UI::WindowsAndMessaging::GetDlgItem;
        // SAFETY: a plain query.
        unsafe { GetDlgItem(Some(hwnd(self.dialog)), id) }
            .map(|h| h.0 as isize)
            .expect("a control of the question")
    }

    fn status(&self) -> String {
        window_text(self.item(STATUS_ID))
    }

    fn is_open(&self) -> bool {
        visible_own(CONFIRM_CLASS).contains(&self.dialog)
    }

    /// The control with the keyboard focus on the question's thread.
    fn focus(&self) -> isize {
        use windows::Win32::UI::WindowsAndMessaging::{
            GUITHREADINFO, GetGUIThreadInfo, GetWindowThreadProcessId,
        };
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: plain queries with a valid out structure.
        unsafe {
            let tid = GetWindowThreadProcessId(hwnd(self.dialog), None);
            GetGUIThreadInfo(tid, &mut info).expect("GetGUIThreadInfo");
        }
        info.hwndFocus.0 as isize
    }

    /// Wait until the status line shows `why`, the question still open.
    fn shows(&self, why: NotTheUser, what: &str) {
        let seen = wait_for(Duration::from_secs(3), || {
            self.status().starts_with(why.explain()).then_some(())
        });
        println!("after {what}: {}", self.status());
        assert!(seen.is_some(), "{what}: expected {why:?}");
        assert!(self.is_open(), "{what} answered the question");
    }

    /// Bring the question to the front as a program can (a click that
    /// reaches no control: left of the `safe` button) and wait until the
    /// `grant` button wakes up.
    fn arm(&self, grant: i32, safe: i32) {
        let r = window_rect(self.dialog);
        let b = window_rect(self.item(safe));
        click_untagged(Point::new(r.x + 12, b.y + b.h / 2));
        let armed = wait_for(Duration::from_secs(5), || {
            is_enabled(self.item(grant)).then_some(())
        });
        assert!(armed.is_some(), "the granting button never woke up");
    }

    fn answer(mut self) -> T {
        let t = self.thread.take().expect("asked once");
        let asked = t.join().expect("the question's thread");
        println!("answer: {asked:?}");
        asked
    }
}

impl<T> Drop for Asking<T> {
    fn drop(&mut self) {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
        let open = visible_own(CONFIRM_CLASS).contains(&self.dialog);
        if open {
            // SAFETY: closing a window of this process (it denies).
            unsafe {
                let _ = PostMessageW(Some(hwnd(self.dialog)), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn window_rect(h: isize) -> Rect {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
    let mut r = RECT::default();
    // SAFETY: a plain query with a valid out pointer.
    unsafe { GetWindowRect(hwnd(h), &mut r) }.expect("GetWindowRect");
    Rect::from_ltrb(r.left, r.top, r.right, r.bottom)
}

fn is_enabled(h: isize) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
    // SAFETY: a plain query.
    unsafe { IsWindowEnabled(hwnd(h)) }.as_bool()
}

/// Press and release a key with SendInput, as any other program would.
fn key_untagged(vk: u16) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
        VIRTUAL_KEY,
    };
    let mk = |flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [mk(KEYBD_EVENT_FLAGS(0)), mk(KEYEVENTF_KEYUP)];
    // SAFETY: fully initialised keyboard INPUT records.
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    assert_eq!(sent as usize, inputs.len(), "SendInput");
}

/// 4.7: no program can answer for the user. An agent with a shell would
/// try these: SendInput on Allow, posted clicks and keys, BM_CLICK (what
/// UI Automation's Invoke does), a sent or posted WM_COMMAND, moving the
/// focus with Tab, minimizing the question. Each is ignored, for the
/// reason the status line names; denying still works for anyone.
#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn a_confirmation_counts_only_the_users_own_press() {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::SystemServices::MK_LBUTTON;
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_RETURN, VK_SPACE, VK_TAB};
    use windows::Win32::UI::WindowsAndMessaging::{
        BM_CLICK, BN_CLICKED, IsIconic, PostMessageW, SC_MINIMIZE, SendMessageW, WM_COMMAND,
        WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_SYSCOMMAND,
    };
    let q = Asking::start(question(Duration::from_secs(120)), || false);
    let (allow, session, deny) = (q.item(ID_ALLOW), q.item(ID_ALLOW_SESSION), q.item(ID_DENY));
    println!("question: {:?}", window_rect(q.dialog));
    println!("status: {}", q.status());
    assert_eq!(window_text(q.dialog), "Diving: allow this action?");
    assert_eq!(window_text(allow), "Allow");
    assert_eq!(window_text(deny), "Deny");
    assert_eq!(q.focus(), deny, "the safe choice has the focus");

    // A program can bring the question to the front (a click that
    // reaches no control); the granting buttons wake up a moment later.
    q.arm(ID_ALLOW, ID_DENY);

    let center = |h: isize| {
        let r = window_rect(h);
        Point::new(r.x + r.w / 2, r.y + r.h / 2)
    };
    let mouse_at = |h: isize| {
        let r = window_rect(h);
        LPARAM((((r.h / 2) as isize) << 16) | (r.w / 2) as isize)
    };
    let command = |id: i32, h: isize| {
        (
            WPARAM(((BN_CLICKED as usize) << 16) | id as usize),
            LPARAM(h),
        )
    };

    click_untagged(center(allow));
    q.shows(NotTheUser::Injected, "a SendInput click on Allow");

    // SAFETY (this block and the next ones): messages to windows of this
    // process, as another program could send them.
    unsafe {
        PostMessageW(
            Some(hwnd(allow)),
            WM_LBUTTONDOWN,
            WPARAM(MK_LBUTTON.0 as usize),
            mouse_at(allow),
        )
        .unwrap();
        PostMessageW(Some(hwnd(allow)), WM_LBUTTONUP, WPARAM(0), mouse_at(allow)).unwrap();
    }
    q.shows(NotTheUser::Posted, "a posted click on Allow");

    unsafe {
        SendMessageW(hwnd(allow), BM_CLICK, None, None);
    }
    q.shows(NotTheUser::Sent, "BM_CLICK on Allow");
    // A button takes the focus when it handles BM_CLICK; the question puts
    // it back where the user left it.
    let back = wait_for(Duration::from_secs(2), || (q.focus() == deny).then_some(()));
    assert!(back.is_some(), "BM_CLICK left the focus on Allow");

    let (wp, lp) = command(ID_ALLOW, allow);
    unsafe {
        PostMessageW(Some(hwnd(q.dialog)), WM_COMMAND, wp, lp).unwrap();
    }
    q.shows(NotTheUser::NoInput, "a posted WM_COMMAND for Allow");

    unsafe {
        PostMessageW(
            Some(hwnd(session)),
            WM_KEYDOWN,
            WPARAM(VK_SPACE.0 as usize),
            LPARAM(1),
        )
        .unwrap();
        PostMessageW(
            Some(hwnd(session)),
            WM_KEYUP,
            WPARAM(VK_SPACE.0 as usize),
            LPARAM(0xC000_0001),
        )
        .unwrap();
    }
    q.shows(
        NotTheUser::Posted,
        "a posted Space on Allow for this session",
    );

    let (wp, lp) = command(ID_ALLOW_SESSION, session);
    unsafe {
        SendMessageW(hwnd(q.dialog), WM_COMMAND, Some(wp), Some(lp));
    }
    q.shows(
        NotTheUser::Sent,
        "a sent WM_COMMAND for Allow for this session",
    );

    // A program's keys reach no control: the focus stays on Deny, and an
    // Enter neither answers nor closes the question.
    key_untagged(VK_TAB.0);
    key_untagged(VK_TAB.0);
    key_untagged(VK_RETURN.0);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(q.focus(), deny, "a program moved the focus");
    assert!(q.is_open(), "a program's Enter answered the question");

    // Nor can a program hide it away.
    unsafe {
        PostMessageW(
            Some(hwnd(q.dialog)),
            WM_SYSCOMMAND,
            WPARAM(SC_MINIMIZE as usize),
            LPARAM(0),
        )
        .unwrap();
    }
    std::thread::sleep(Duration::from_millis(500));
    // SAFETY: a plain query.
    assert!(!unsafe { IsIconic(hwnd(q.dialog)) }.as_bool(), "minimized");
    assert!(q.is_open());

    // Anyone may deny.
    unsafe {
        SendMessageW(hwnd(deny), BM_CLICK, None, None);
    }
    let asked = q.answer();
    assert_eq!(asked.outcome, Outcome::Chosen(ID_DENY));
    assert_eq!(
        asked.ignored,
        vec![
            NotTheUser::Injected,
            NotTheUser::Posted,
            NotTheUser::Sent,
            NotTheUser::NoInput,
            NotTheUser::Posted,
            NotTheUser::Sent,
        ]
    );
    assert!(visible_own(CONFIRM_CLASS).is_empty(), "the question stayed");
}

/// 4.7: the question starts with its granting buttons asleep, stays out of
/// screenshots, and goes away when its time is up or the caller ends it.
#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn a_question_starts_disarmed_and_ends_by_timeout_or_request() {
    use windows::Win32::UI::WindowsAndMessaging::GetWindowDisplayAffinity;
    let started = Instant::now();
    let q = Asking::start(question(Duration::from_millis(2500)), || false);
    assert!(!is_enabled(q.item(ID_ALLOW)), "Allow was available at once");
    assert!(!is_enabled(q.item(ID_ALLOW_SESSION)));
    assert!(is_enabled(q.item(ID_DENY)));
    let mut affinity = 0u32;
    // SAFETY: a plain query with a valid out pointer.
    let known = unsafe { GetWindowDisplayAffinity(hwnd(q.dialog), &mut affinity) }.is_ok();
    println!("display affinity: {known} {affinity:#x}");
    assert!(
        known && affinity == 0x11,
        "the question shows in screenshots"
    );
    // Everything fits: the buttons inside the window, side by side.
    let r = window_rect(q.dialog);
    let buttons = [ID_ALLOW, ID_ALLOW_SESSION, ID_DENY].map(|id| window_rect(q.item(id)));
    println!(
        "question {r:?}, buttons {buttons:?}, status {:?}",
        q.status()
    );
    for (i, b) in buttons.iter().enumerate() {
        assert_eq!(r.intersect(b), Some(*b), "button {i} outside the question");
        if i > 0 {
            assert!(buttons[i - 1].right() <= b.x, "buttons overlap");
        }
    }
    assert!(
        q.status()
            .contains("If you do not answer, Diving denies it in")
    );
    let asked = q.answer();
    let took = started.elapsed();
    assert_eq!(asked.outcome, Outcome::TimedOut, "after {took:?}");
    assert!(took >= Duration::from_millis(2500) && took < Duration::from_secs(6));
    assert!(asked.ignored.is_empty());

    let end = Arc::new(AtomicBool::new(false));
    let e = end.clone();
    let q = Asking::start(question(Duration::from_secs(120)), move || {
        e.load(Ordering::SeqCst)
    });
    std::thread::sleep(Duration::from_millis(300));
    end.store(true, Ordering::SeqCst);
    let t = Instant::now();
    let asked = q.answer();
    assert_eq!(asked.outcome, Outcome::Ended);
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    assert!(visible_own(CONFIRM_CLASS).is_empty(), "the question stayed");

    // Asking again and again leaves no window, font or brush behind.
    let (before, after) = std::thread::spawn(|| {
        let q = question(Duration::from_secs(60));
        let once = || assert_eq!(confirm::ask(&q, &|| true).outcome, Outcome::Ended);
        once();
        let before = gui_objects();
        for _ in 0..20 {
            once();
        }
        (before, gui_objects())
    })
    .join()
    .expect("the asking thread");
    println!("USER and GDI objects: before {before:?}, after 20 questions {after:?}");
    assert!(after.0 <= before.0 + 2, "USER objects leak");
    assert!(after.1 <= before.1 + 2, "GDI objects leak");
}

// ------------------------------------------------------ 4.8: resuming

use diving_windows::confirm_model::{ID_RESUME, ID_STAY, RESUME_TITLE};
use diving_windows::resume::{self, ResumeAsked, Resumed, StopState};

/// A stop that the test holds, as `diving resume` holds the session's.
struct TestStop {
    stopped: AtomicBool,
    resumes: AtomicUsize,
}

impl TestStop {
    fn new(stopped: bool) -> Arc<TestStop> {
        Arc::new(TestStop {
            stopped: AtomicBool::new(stopped),
            resumes: AtomicUsize::new(0),
        })
    }
}

impl StopState for TestStop {
    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
    fn reason(&self) -> String {
        "Esc was pressed twice".into()
    }
    fn resume(&self) {
        self.resumes.fetch_add(1, Ordering::SeqCst);
        self.stopped.store(false, Ordering::SeqCst);
    }
}

fn ask_resume(stop: &Arc<TestStop>, timeout: Duration) -> Asking<ResumeAsked> {
    let stop = stop.clone();
    Asking::run(move || resume::ask(&*stop, timeout, &|| false))
}

/// 4.8: no program can resume agents through the question: a SendInput
/// click, BM_CLICK and a posted WM_COMMAND on Resume are each ignored. One
/// question at a time: a second request finds the open one. Anyone may
/// decline.
#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn a_resume_question_resumes_only_for_the_user() {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        BM_CLICK, BN_CLICKED, PostMessageW, SendMessageW, WM_COMMAND,
    };
    let stop = TestStop::new(true);
    let q = ask_resume(&stop, Duration::from_secs(60));
    let (resume_button, stay) = (q.item(ID_RESUME), q.item(ID_STAY));
    println!(
        "question: {:?}; status: {}",
        window_rect(q.dialog),
        q.status()
    );
    assert_eq!(window_text(q.dialog), RESUME_TITLE);
    assert_eq!(window_text(resume_button), "Resume");
    assert_eq!(window_text(stay), "Stay stopped");
    assert_eq!(q.focus(), stay, "the safe choice has the focus");
    assert!(
        q.status()
            .contains("If you do not answer, agents stay stopped and this closes in"),
        "{}",
        q.status()
    );
    q.arm(ID_RESUME, ID_STAY);

    let r = window_rect(resume_button);
    click_untagged(Point::new(r.x + r.w / 2, r.y + r.h / 2));
    q.shows(NotTheUser::Injected, "a SendInput click on Resume");
    // SAFETY (both blocks): messages to windows of this process, as another
    // program could send them.
    unsafe {
        SendMessageW(hwnd(resume_button), BM_CLICK, None, None);
    }
    q.shows(NotTheUser::Sent, "BM_CLICK on Resume");
    unsafe {
        PostMessageW(
            Some(hwnd(q.dialog)),
            WM_COMMAND,
            WPARAM(((BN_CLICKED as usize) << 16) | ID_RESUME as usize),
            LPARAM(resume_button),
        )
        .unwrap();
    }
    q.shows(NotTheUser::NoInput, "a posted WM_COMMAND for Resume");

    // A second request, from the tray, the pill or `diving resume`, opens
    // no second question.
    let second = {
        let stop = stop.clone();
        std::thread::spawn(move || resume::ask(&*stop, Duration::from_secs(60), &|| false))
            .join()
            .expect("the second request")
    };
    assert_eq!(second.answer, Resumed::AlreadyAsking);
    assert_eq!(visible_own(CONFIRM_CLASS), vec![q.dialog]);
    assert!(stop.is_stopped());

    // SAFETY: as above.
    unsafe {
        SendMessageW(hwnd(stay), BM_CLICK, None, None);
    }
    let asked = q.answer();
    assert_eq!(asked.answer, Resumed::No);
    assert_eq!(
        asked.ignored,
        vec![NotTheUser::Injected, NotTheUser::Sent, NotTheUser::NoInput]
    );
    assert!(stop.is_stopped(), "a program resumed the agents");
    assert_eq!(stop.resumes.load(Ordering::SeqCst), 0);
    assert!(visible_own(CONFIRM_CLASS).is_empty(), "the question stayed");
}

/// 4.8: there is nothing to ask when agents are not stopped; the question
/// goes away by itself when they are resumed elsewhere, when its time is
/// up, or when its process closes; each time they stay as they were.
#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn a_resume_question_ends_without_resuming() {
    let free = TestStop::new(false);
    let asked = resume::ask(&*free, Duration::from_secs(60), &|| false);
    assert_eq!(asked.answer, Resumed::NotStopped);
    assert!(visible_own(CONFIRM_CLASS).is_empty(), "asked anyway");

    let stop = TestStop::new(true);
    let q = ask_resume(&stop, Duration::from_secs(60));
    // As when the user answered another Diving process's question.
    stop.stopped.store(false, Ordering::SeqCst);
    let t = Instant::now();
    assert_eq!(q.answer().answer, Resumed::NotStopped);
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());

    stop.stopped.store(true, Ordering::SeqCst);
    let t = Instant::now();
    let q = ask_resume(&stop, Duration::from_millis(2500));
    assert_eq!(q.answer().answer, Resumed::TimedOut);
    assert!(t.elapsed() >= Duration::from_millis(2500));

    let closing = Arc::new(AtomicBool::new(false));
    let q = {
        let (stop, closing) = (stop.clone(), closing.clone());
        Asking::run(move || {
            resume::ask(&*stop, Duration::from_secs(60), &|| {
                closing.load(Ordering::SeqCst)
            })
        })
    };
    closing.store(true, Ordering::SeqCst);
    assert_eq!(q.answer().answer, Resumed::Ended);
    assert!(stop.is_stopped());
    assert_eq!(stop.resumes.load(Ordering::SeqCst), 0);
    assert!(visible_own(CONFIRM_CLASS).is_empty(), "a question stayed");
}

/// A second fixture, outside any rig: its window id once it shows.
fn spare_fixture(rig: &Rig, title: &str) -> (Child, i64) {
    let child = Command::new(FIXTURE)
        .args(["--title", title, "--exit-after", "120"])
        .spawn()
        .expect("start a second fixture");
    let id = wait_for(Duration::from_secs(15), || {
        rig.platform
            .windows()
            .ok()?
            .into_iter()
            .find(|w| w.title == title)
            .map(|w| w.id)
    })
    .expect("the second fixture did not appear");
    (child, id)
}

#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn a_hung_app_does_not_hold_up_diving() {
    let rig = Rig::build(config(), true, &["--hang-after", "4000"]);
    wait_for(Duration::from_secs(10), || {
        read_state(&rig.state).filter(|s| s["event"] == "hanging")
    })
    .expect("the fixture did not start hanging");
    // Windows calls a window hung after 5 s without answering.
    std::thread::sleep(Duration::from_millis(5500));

    let t = Instant::now();
    let out = rig.call("observe", json!({"window": rig.title}));
    let observe = t.elapsed();
    println!(
        "observe of the hung app: {observe:?}, error: {}",
        out.is_error
    );
    assert!(
        observe < Duration::from_secs(25),
        "observe took {observe:?}"
    );

    let t = Instant::now();
    rig.ok("windows", json!({}));
    let windows = t.elapsed();
    let t = Instant::now();
    rig.ok("screenshot", json!({}));
    let shot = t.elapsed();
    println!("then windows: {windows:?}, screenshot: {shot:?}");
    assert!(windows < Duration::from_secs(5), "windows took {windows:?}");
    assert!(shot < Duration::from_secs(10), "screenshot took {shot:?}");

    // Another app is still read at once: the stuck UI Automation worker
    // was left behind.
    let title = format!("Diving Fixture {}-responsive", std::process::id());
    let (mut other, _) = spare_fixture(&rig, &title);
    let t = Instant::now();
    let out = rig.ok("observe", json!({"window": title}));
    let fresh = t.elapsed();
    println!("observe of a responsive app after that: {fresh:?}");
    assert!(out.text.contains("Submit"), "{}", out.text);
    assert!(fresh < Duration::from_secs(10), "observe took {fresh:?}");
    let _ = other.kill();
    let _ = other.wait();
}

#[test]
#[ignore = "drives the real desktop; run on the CI runner"]
fn a_huge_list_is_cut_short_and_read_quickly() {
    let rig = Rig::build(config(), true, &["--items", "3000"]);
    let t = Instant::now();
    let out = rig.ok(
        "observe",
        json!({"window": rig.title, "include_offscreen": true}),
    );
    let took = t.elapsed();
    let items = out.text.matches("\"Item ").count();
    println!(
        "observe with 3000 list items: {took:?}, {} characters, {items} items listed",
        out.text.len()
    );
    // Default max_elements is 300: far fewer than 3000 items are listed,
    // and the answer says the outline was cut short.
    assert!(items > 0 && items < 300, "{items} items");
    assert!(out.text.len() < 60_000, "{} characters", out.text.len());
    assert!(took < Duration::from_secs(15), "observe took {took:?}");

    // find searches past what observe lists.
    let t = Instant::now();
    let out = rig.ok(
        "find",
        json!({"window": rig.title, "name": "Item 2999", "exact": true, "include_offscreen": true}),
    );
    let found = t.elapsed();
    println!("find of the 2999th item: {found:?}");
    assert!(out.text.contains("Item 2999"), "{}", out.text);
    assert!(found < Duration::from_secs(15), "find took {found:?}");
}
