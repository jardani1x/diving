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
use std::sync::atomic::{AtomicU32, Ordering};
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
