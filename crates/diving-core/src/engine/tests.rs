use super::*;
use crate::config::{Config, Profile};
use crate::fake::{FakeDesktop, FakePlatform, PASSWORD_COLOR, el, with_children};
use crate::image::Rgb;
use crate::platform::{
    ConfirmAnswer, DesktopState, ElementAction, InputEvent, OcrLine, WindowAction,
};
use crate::safety::{Button, NotTheUser, SafetyState};
use serde_json::json;

struct T {
    engine: Engine,
    fake: Arc<FakePlatform>,
    safety: Arc<SafetyState>,
}

fn setup_with(cfg: Config, desk: FakeDesktop) -> T {
    let safety = Arc::new(SafetyState::new());
    let fake = Arc::new(FakePlatform::new(safety.clone(), desk));
    let engine = Engine::new(
        fake.clone(),
        safety.clone(),
        cfg,
        AuditLog::disabled("test"),
    );
    engine.set_client("test-agent");
    T {
        engine,
        fake,
        safety,
    }
}

fn setup() -> T {
    setup_with(Config::default(), FakeDesktop::demo())
}

impl T {
    fn ok(&self, tool: &str, args: Value) -> ToolOutput {
        let out = self.engine.call(tool, args.clone());
        assert!(!out.is_error, "{tool} {args} failed: {}", out.text);
        out
    }

    fn err(&self, tool: &str, args: Value) -> String {
        let out = self.engine.call(tool, args.clone());
        assert!(
            out.is_error,
            "{tool} {args} should fail but said: {}",
            out.text
        );
        out.text
    }

    fn events(&self) -> Vec<InputEvent> {
        self.fake.desk().events.clone()
    }
}

/// The ref printed for the element with this exact quoted name.
fn ref_of(text: &str, name: &str) -> String {
    let needle = format!("\"{name}\"");
    for line in text.lines() {
        if let Some(i) = line.find(&needle) {
            let rest = &line[i..];
            if let Some(j) = rest.find("[ref=") {
                let r: String = rest[j + 5..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect();
                return r;
            }
            if let Some(j) = rest.find('[') {
                let r: String = rest[j + 1..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect();
                if !r.is_empty() {
                    return r;
                }
            }
        }
    }
    panic!("no ref for {name} in:\n{text}");
}

fn decode_png(img: &EncodedImage) -> (u32, u32, Vec<[u8; 3]>) {
    assert_eq!(img.mime, "image/png");
    let decoder = png::Decoder::new(std::io::Cursor::new(img.data.clone()));
    let mut reader = decoder.read_info().unwrap();
    let mut buf = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut buf).unwrap();
    let ch = match info.color_type {
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        other => panic!("unexpected {other:?}"),
    };
    let px = buf[..info.buffer_size()]
        .chunks(ch)
        .map(|c| [c[0], c[1], c[2]])
        .collect();
    (info.width, info.height, px)
}

#[test]
fn observe_lists_the_foreground_window_with_refs() {
    let t = setup();
    let out = t.ok("observe", json!({}));
    assert!(out.text.starts_with("Window w"), "{}", out.text);
    assert!(
        out.text.contains("\"Untitled - Notepad\" (notepad.exe)"),
        "{}",
        out.text
    );
    assert!(
        out.text.contains("document \"Text Editor\" [ref="),
        "{}",
        out.text
    );
    assert!(out.text.contains("[focused]"), "{}", out.text);
    assert!(out.text.contains("Other windows:"), "{}", out.text);
    assert!(out.text.contains("(private: KeePass.exe)"), "{}", out.text);
    assert!(
        !out.text.contains("Passwords.kdbx"),
        "private window title leaked: {}",
        out.text
    );
    assert!(out.image.is_none());
}

#[test]
fn refs_are_stable_across_observations() {
    let t = setup();
    let a = ref_of(&t.ok("observe", json!({})).text, "Text Editor");
    let b = ref_of(
        &t.ok("observe", json!({"mode": "interactive"})).text,
        "Text Editor",
    );
    assert_eq!(a, b);
}

#[test]
fn private_apps_never_leak() {
    let t = setup();
    let msg = t.err("observe", json!({"window": "keepass"}));
    assert!(msg.contains("denied_by_policy"), "{msg}");
    let mut all = String::new();
    for (tool, args) in [
        ("windows", json!({})),
        ("find", json!({"name": "Bank", "all_windows": true})),
        ("find", json!({"role": "listitem", "all_windows": true})),
        ("observe", json!({})),
        ("status", json!({})),
    ] {
        let out = t.engine.call(tool, args);
        all.push_str(&out.text);
    }
    assert!(!all.contains("hunter2"), "{all}");
    assert!(!all.contains("Passwords.kdbx"), "{all}");
    t.err("read", json!({"window": "KeePass", "ocr": true}));
    t.err("screenshot", json!({"window": "KeePass"}));
}

#[test]
fn another_diving_process_dialog_is_hidden_and_untouchable() {
    // Agent B's Diving process shows a confirmation dialog for agent A's
    // Diving process, in front of everything.
    let mut desk = FakeDesktop::demo();
    let r = Rect::new(700, 300, 420, 180);
    desk.add_window(
        WindowInfo {
            title: "Allow Agent A to click \"Send\"?".into(),
            class_name: "#32770".into(),
            process: "diving.exe".into(),
            pid: 9001,
            rect: r,
            ..Default::default()
        },
        with_children(
            el(Role::Window, "Allow Agent A to click \"Send\"?", r),
            vec![el(Role::Button, "Allow", Rect::new(900, 430, 90, 30))],
        ),
        Rgb(240, 240, 240),
        true,
    );
    let t = setup_with(Config::default(), desk);
    let mut cfg = Config::default();
    cfg.policy.profile = Profile::Autonomous;
    let t = T {
        engine: Engine::new(
            t.fake.clone(),
            t.safety.clone(),
            cfg,
            AuditLog::disabled("test"),
        ),
        ..t
    };
    let listed = t.ok("windows", json!({})).text;
    assert!(listed.contains("(private: diving.exe)"), "{listed}");
    assert!(!listed.contains("Allow Agent A"), "{listed}");
    let found = t
        .engine
        .call("find", json!({"name": "Allow", "all_windows": true}));
    assert!(!found.text.contains("button \"Allow\""), "{}", found.text);
    let msg = t.err("click", json!({"x": 940, "y": 445, "space": "screen"}));
    assert!(msg.contains("Diving's own windows"), "{msg}");
    let msg = t.err("window", json!({"window": "diving", "action": "close"}));
    assert!(
        msg.contains("denied_by_policy") || msg.contains("Diving's own"),
        "{msg}"
    );
    assert!(t.events().is_empty(), "no input reached the dialog");
}

/// Untitled tool windows (tooltips, drop-down lists, Diving's own pill)
/// are popups: agents are not shown them as windows, but acting on them
/// and capturing them follow the rules of the app they belong to.
#[test]
fn popups_are_kept_from_agents_but_checked_and_masked_like_their_app() {
    let mut desk = FakeDesktop::demo();
    let pid_of = |d: &FakeDesktop, process: &str| {
        d.windows
            .iter()
            .find(|w| w.info.process == process)
            .map(|w| w.info.pid)
            .unwrap()
    };
    let (keepass, notepad) = (pid_of(&desk, "KeePass.exe"), pid_of(&desk, "notepad.exe"));
    let popup = |pid: u32, process: &str, class: &str, rect: Rect| WindowInfo {
        class_name: class.into(),
        pid,
        process: process.into(),
        rect,
        topmost: true,
        popup: true,
        ..Default::default()
    };
    // A password manager's drop-down list over Notepad.
    let list = Rect::new(300, 200, 200, 120);
    desk.add_window(
        popup(keepass, "KeePass.exe", "ComboLBox", list),
        el(Role::List, "", list),
        Rgb(201, 13, 77),
        true,
    );
    // The pill of another Diving process.
    let pill = Rect::new(700, 300, 300, 40);
    desk.add_window(
        popup(9002, "diving.exe", "Diving.Pill", pill),
        with_children(
            el(Role::Pane, "", pill),
            vec![el(Role::Button, "Stop", Rect::new(940, 305, 50, 30))],
        ),
        Rgb(13, 201, 77),
        true,
    );
    // A tooltip of Notepad.
    let tip = Rect::new(120, 500, 160, 24);
    desk.add_window(
        popup(notepad, "notepad.exe", "tooltips_class32", tip),
        el(Role::ToolTip, "Bold", tip),
        Rgb(77, 13, 201),
        true,
    );
    let t = setup_with(Config::default(), desk);

    let listed = t.ok("windows", json!({})).text;
    assert_eq!(
        listed.matches("(private: KeePass.exe)").count(),
        1,
        "{listed}"
    );
    assert_eq!(listed.matches("(notepad.exe)").count(), 1, "{listed}");
    assert!(!listed.contains("diving.exe"), "{listed}");
    let found = t
        .engine
        .call("find", json!({"name": "Bold", "all_windows": true}));
    assert!(!found.text.contains("tooltip"), "{}", found.text);

    let out = t.ok("screenshot", json!({}));
    let (_, _, px) = decode_png(&out.image.expect("image"));
    let count = |c: Rgb| px.iter().filter(|p| **p == [c.0, c.1, c.2]).count();
    assert_eq!(
        count(Rgb(201, 13, 77)),
        0,
        "the private drop-down is visible"
    );
    assert_eq!(count(Rgb(13, 201, 77)), 0, "Diving's pill is visible");
    assert!(
        count(Rgb(77, 13, 201)) > 100,
        "an ordinary popup stays visible"
    );

    let msg = t.err("click", json!({"x": 400, "y": 260, "space": "screen"}));
    assert!(msg.contains("deny list"), "{msg}");
    let msg = t.err("click", json!({"x": 965, "y": 320, "space": "screen"}));
    assert!(msg.contains("Diving's own windows"), "{msg}");
    assert!(t.events().is_empty(), "no input reached a popup");
}

/// An element whose window is unknown belongs to its app's main window,
/// never to a tooltip that happens to cover it.
#[test]
fn a_tooltip_over_an_element_is_not_its_window() {
    let mut desk = FakeDesktop::demo();
    let h = desk.handle_of("File").unwrap();
    let notepad = desk
        .windows
        .iter()
        .find(|w| w.info.process == "notepad.exe")
        .map(|w| w.info.pid)
        .unwrap();
    let tip = Rect::new(100, 105, 60, 30);
    desk.add_window(
        WindowInfo {
            class_name: "tooltips_class32".into(),
            pid: notepad,
            process: "notepad.exe".into(),
            rect: tip,
            topmost: true,
            popup: true,
            ..Default::default()
        },
        el(Role::ToolTip, "Open the File menu", tip),
        Rgb(77, 13, 201),
        true,
    );
    let t = setup_with(Config::default(), desk);
    let r = ref_of(&t.ok("observe", json!({})).text, "File");
    let file = {
        let mut d = t.fake.desk();
        let n = d.node_mut(h).unwrap();
        n.window = 0xdead; // UI Automation named no window we know
        n.rect
    };
    t.ok("click", json!({"ref": r}));
    let at = t.events().iter().find_map(|e| match e {
        InputEvent::MouseButton { down: true, at, .. } => Some(*at),
        _ => None,
    });
    assert_eq!(at, Some(file.center()), "clicked the middle of File");
}

/// A window excluded from capture (as Diving's pill and highlight are) is
/// not in the screenshot: what is behind it shows, so it is neither masked
/// nor allowed to shield a private window behind it from the mask.
#[test]
fn windows_excluded_from_capture_are_seen_through() {
    let mut desk = FakeDesktop::demo();
    // Over the desktop background and KeePass (private), above Mail.
    let pill = Rect::new(1100, 100, 400, 60);
    desk.add_window(
        WindowInfo {
            class_name: "Diving.Pill".into(),
            pid: 9003,
            process: "diving.exe".into(),
            rect: pill,
            topmost: true,
            popup: true,
            uncaptured: true,
            ..Default::default()
        },
        el(Role::Pane, "", pill),
        Rgb(250, 0, 250),
        true,
    );
    let t = setup_with(Config::default(), desk);
    let out = t.ok(
        "screenshot",
        json!({"region": {"x": 1100, "y": 80, "width": 400, "height": 80}}),
    );
    let (w, h, px) = decode_png(&out.image.expect("image"));
    assert_eq!((w, h), (400, 80));
    let at = |x: i32, y: i32| px[((y - 80) as u32 * w + (x - 1100) as u32) as usize];
    assert_eq!(
        at(1175, 130),
        [0, 60, 120],
        "the background behind the pill"
    );
    let keepass = at(1375, 130);
    assert!(
        keepass == [40, 40, 40] || keepass == [96, 96, 96],
        "KeePass behind the pill must stay masked: {keepass:?}"
    );
    assert!(!px.contains(&[20, 90, 40]), "KeePass pixels visible");
    assert!(!px.contains(&[250, 0, 250]), "the pill was captured");
}

#[test]
fn screenshot_is_scaled_and_masks_private_content() {
    let t = setup();
    // Bring the mail window (with a password field) to the front.
    t.fake.desk().focus_title("New message - Mail");
    let out = t.ok("screenshot", json!({}));
    let img = out.image.expect("image");
    assert_eq!(
        (img.width, img.height),
        (1429, 804),
        "1920x1080 within 1568 px and 1.15 MP"
    );
    assert!(out.text.contains("1429x804"), "{}", out.text);
    assert!(out.text.contains("KeePass.exe"), "{}", out.text);
    let (w, h, px) = decode_png(&img);
    assert_eq!((w, h), (1429, 804));
    let magenta = px
        .iter()
        .filter(|p| **p == [PASSWORD_COLOR.0, PASSWORD_COLOR.1, PASSWORD_COLOR.2])
        .count();
    assert_eq!(magenta, 0, "password field pixels visible");
    let keepass_green = px.iter().filter(|p| **p == [20, 90, 40]).count();
    assert_eq!(keepass_green, 0, "private app pixels visible");
    let mail_blue = px.iter().filter(|p| **p == [230, 236, 245]).count();
    assert!(mail_blue > 1000, "ordinary windows stay visible");
}

#[test]
fn marks_label_the_screenshot() {
    let t = setup();
    let plain = t.ok("screenshot", json!({})).image.unwrap();
    let marked = t.ok("screenshot", json!({"marks": true})).image.unwrap();
    assert_ne!(plain.data, marked.data);
    let out = t.ok("observe", json!({"marks": true, "bounds": true}));
    assert!(out.image.is_some());
    assert!(out.text.contains(" @"), "bounds printed: {}", out.text);
}

#[test]
fn click_by_ref_moves_then_clicks_at_the_element() {
    let t = setup();
    let r = ref_of(&t.ok("observe", json!({})).text, "File");
    let out = t.ok("click", json!({"ref": r}));
    assert!(
        out.text.starts_with("Clicked menuitem \"File\""),
        "{}",
        out.text
    );
    assert!(out.text.contains("Foreground: w"), "{}", out.text);
    let p = Point::new(110, 112);
    assert_eq!(
        t.events(),
        vec![
            InputEvent::MouseMove(p),
            InputEvent::MouseButton {
                button: Button::Left,
                down: true,
                at: p
            },
            InputEvent::MouseButton {
                button: Button::Left,
                down: false,
                at: p
            },
        ]
    );
}

#[test]
fn coordinates_need_a_screenshot_and_map_through_it() {
    let t = setup();
    let msg = t.err("click", json!({"x": 10, "y": 10}));
    assert!(msg.contains("screenshot"), "{msg}");
    t.ok("screenshot", json!({}));
    // Image pixel (100, 100) at scale 1920/1429 lands inside its block.
    t.ok("click", json!({"x": 100, "y": 100}));
    let ev = t.events();
    let InputEvent::MouseMove(p) = ev[0] else {
        panic!("{ev:?}")
    };
    let s = 1920.0 / 1429.0;
    assert!(
        (p.x as f64) >= 100.0 * s - 1.0 && (p.x as f64) <= 101.0 * s + 1.0,
        "{p:?}"
    );
    let msg = t.err("click", json!({"x": 5000, "y": 10}));
    assert!(msg.contains("outside the latest screenshot"), "{msg}");
    t.ok("click", json!({"x": 300, "y": 300, "space": "screen"}));
}

#[test]
fn risky_clicks_ask_and_respect_the_answer() {
    let t = setup();
    let r = ref_of(
        &t.ok("find", json!({"name": "send", "all_windows": true}))
            .text,
        "Send",
    );
    // Declined.
    let msg = t.err("click", json!({"ref": r}));
    assert!(msg.contains("declined"), "{msg}");
    assert!(t.events().is_empty(), "nothing clicked");
    let req = t.fake.desk().confirms[0].clone();
    assert_eq!(req.client, "test-agent");
    assert!(req.action.contains("button \"Send\""), "{req:?}");
    assert!(req.reasons[0].contains("send"), "{req:?}");
    // Allowed for the session: asked once, then not again.
    t.fake
        .desk()
        .answers
        .push_back(ConfirmAnswer::AllowForSession);
    t.ok("click", json!({"ref": r}));
    t.ok("click", json!({"ref": r}));
    assert_eq!(t.fake.desk().confirms.len(), 2);
    // Timed out counts as declined.
    t.fake.desk().answers.push_back(ConfirmAnswer::TimedOut);
    let cb = ref_of(
        &t.ok("find", json!({"name": "Send", "all_windows": true}))
            .text,
        "Send",
    );
    assert_eq!(cb, r);
}

#[test]
fn a_cancel_while_asking_outweighs_the_answer() {
    let t = setup();
    let r = ref_of(
        &t.ok("find", json!({"name": "send", "all_windows": true}))
            .text,
        "Send",
    );
    {
        let mut d = t.fake.desk();
        d.answers.push_back(ConfirmAnswer::Allow);
        d.cancel_while_asking = true;
    }
    let cancel = CancelToken::new();
    let out = t.engine.call_with("click", json!({"ref": r}), &cancel);
    assert!(
        out.is_error && out.text.contains("cancelled"),
        "{}",
        out.text
    );
    assert!(t.events().is_empty(), "nothing clicked");
    let req = t.fake.desk().confirms[0].clone();
    assert_eq!(
        req.cancel,
        Some(cancel),
        "the question carries the call's cancel"
    );
}

#[test]
fn presses_ignored_while_asking_are_logged() {
    let dir = std::env::temp_dir().join(format!(
        "diving-engine-test-{}",
        crate::audit::random_hex(4)
    ));
    let safety = Arc::new(SafetyState::new());
    let fake = Arc::new(FakePlatform::demo(safety.clone()));
    let log = AuditLog::open(&dir, "ignored", json!({})).unwrap();
    let path = log.path().to_path_buf();
    let engine = Engine::new(fake.clone(), safety, Config::default(), log);
    let found = engine.call("find", json!({"name": "send", "all_windows": true}));
    let r = ref_of(&found.text, "Send");
    {
        let mut d = fake.desk();
        d.answers.push_back(ConfirmAnswer::Deny);
        d.ignored_presses = vec![NotTheUser::Injected, NotTheUser::Sent];
    }
    let out = engine.call("click", json!({"ref": r}));
    assert!(
        out.is_error && out.text.contains("declined"),
        "{}",
        out.text
    );
    let log = std::fs::read_to_string(&path).unwrap();
    let click: Value = log
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find(|v| v["tool"] == "click")
        .unwrap();
    assert_eq!(click["decision"], "declined");
    let reasons: Vec<&str> = click["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        reasons.contains(
            &"ignored while asking (not the user's input): injected_input, sent_to_button"
        ),
        "{reasons:?}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn stops_and_resumes_are_logged() {
    let dir = std::env::temp_dir().join(format!(
        "diving-engine-test-{}",
        crate::audit::random_hex(4)
    ));
    let safety = Arc::new(SafetyState::new());
    // Stopped before the engine starts: logged when it does.
    safety.stop("the emergency stop was pressed");
    let fake = Arc::new(FakePlatform::demo(safety.clone()));
    let log = AuditLog::open(&dir, "stops", json!({})).unwrap();
    let path = log.path().to_path_buf();
    let engine = Engine::new(fake, safety.clone(), Config::default(), log);
    safety.stop("Esc was pressed twice"); // already stopped: no record
    safety.resume();
    safety.resume(); // not stopped: no record
    safety.stop("the `diving stop` command");
    drop(engine); // writes what is queued, then lets go of the log
    let read = || -> Vec<Value> {
        std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter(|v| v["type"] == "stop" || v["type"] == "resume")
            .collect()
    };
    let events = read();
    let seen: Vec<(&str, &str)> = events
        .iter()
        .map(|v| {
            (
                v["type"].as_str().unwrap(),
                v["reason"].as_str().unwrap_or(""),
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            ("stop", "the emergency stop was pressed"),
            ("resume", ""),
            ("stop", "the `diving stop` command"),
        ]
    );
    for v in &events {
        assert_eq!(v["session"], "stops");
        assert!(v["ts"].as_str().is_some_and(|t| t.ends_with('Z')), "{v}");
    }
    // Once the engine is gone, nothing more is written.
    safety.resume();
    assert_eq!(read().len(), 3);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn allow_for_session_belongs_to_one_connection_and_ends_with_it() {
    let dir = std::env::temp_dir().join(format!(
        "diving-engine-test-{}",
        crate::audit::random_hex(4)
    ));
    let safety = Arc::new(SafetyState::new());
    let fake = Arc::new(FakePlatform::demo(safety.clone()));
    let log = AuditLog::open(&dir, "conn", json!({})).unwrap();
    let path = log.path().to_path_buf();
    let engine = Engine::new(fake.clone(), safety, Config::default(), log);
    let (a, b) = (Caller::new("Agent A", 1), Caller::new("Agent B", 2));
    let never = CancelToken::new();
    let call = |c: &Caller, tool: &str, args: Value| engine.call_as(c, tool, args, &never);
    let found = call(&a, "find", json!({"name": "send", "all_windows": true}));
    let r = ref_of(&found.text, "Send");
    let asked = || fake.desk().confirms.len();
    let answer = |x: ConfirmAnswer| fake.desk().answers.push_back(x);

    answer(ConfirmAnswer::AllowForSession);
    assert!(!call(&a, "click", json!({"ref": r})).is_error);
    assert!(!call(&a, "click", json!({"ref": r})).is_error);
    assert_eq!(asked(), 1, "A was asked once");
    // B does not inherit A's answer: it is asked, and its "deny" holds.
    answer(ConfirmAnswer::Deny);
    let out = call(&b, "click", json!({"ref": r}));
    assert!(
        out.is_error && out.text.contains("declined"),
        "{}",
        out.text
    );
    assert_eq!(asked(), 2);
    let names: Vec<String> = fake
        .desk()
        .confirms
        .iter()
        .map(|c| c.client.clone())
        .collect();
    assert_eq!(names, ["Agent A", "Agent B"]);
    // Once A disconnects, its grant is gone.
    engine.end_connection(1);
    answer(ConfirmAnswer::Deny);
    assert!(call(&a, "click", json!({"ref": r})).is_error);
    assert_eq!(asked(), 3);

    // Every record names the agent and the connection that made the call.
    let log = std::fs::read_to_string(&path).unwrap();
    let who: Vec<(String, u64)> = log
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|v| v["tool"].is_string())
        .map(|v| {
            (
                v["client"].as_str().unwrap().to_string(),
                v["connection"].as_u64().unwrap(),
            )
        })
        .collect();
    let (ra, rb) = (("Agent A".to_string(), 1), ("Agent B".to_string(), 2));
    assert_eq!(
        who,
        [ra.clone(), ra.clone(), ra.clone(), rb, ra],
        "find, click, click (A), click (B), click (A)"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn caller_names_cannot_fake_lines_or_reorder_text() {
    let c = Caller::new("  evil\nStopped: no\u{202e}txt.exe\t ", 3);
    assert_eq!(c.name, "evil Stopped: no txt.exe");
    assert_eq!(c.connection, 3);
    assert_eq!(Caller::new(" \n ", 1).name, "agent");
    assert_eq!(Caller::new(&"x".repeat(100), 1).name.chars().count(), 60);
}

#[test]
fn deny_list_holds_for_coordinates_too() {
    let t = setup();
    t.ok("screenshot", json!({"display": 1}));
    // KeePass occupies screen x 1250..1850, y 80..580; Notepad is not over it.
    let msg = t.err("click", json!({"x": 1500, "y": 300, "space": "screen"}));
    assert!(msg.contains("deny list"), "{msg}");
    assert!(t.events().is_empty());
}

#[test]
fn typing_handles_newlines_tabs_and_surrogates() {
    let t = setup();
    let text = "Hello,\tworld!\r\nSecond line 😀 ünïcödé";
    let out = t.ok("type", json!({"text": text}));
    // 36 characters; CR LF counts as one Enter.
    assert!(
        out.text
            .starts_with("Typed 35 characters into document \"Text Editor\""),
        "{}",
        out.text
    );
    assert_eq!(
        t.fake.desk().typed_text(),
        "Hello,\tworld!\nSecond line 😀 ünïcödé"
    );
    // Nothing is left pressed.
    let mut down = std::collections::HashMap::new();
    for e in t.events() {
        match e {
            InputEvent::Key { vk, down: d } => {
                *down.entry(format!("k{}", vk.0)).or_insert(0i32) += if d { 1 } else { -1 }
            }
            InputEvent::Unicode { unit, down: d } => {
                *down.entry(format!("u{unit}")).or_insert(0i32) += if d { 1 } else { -1 }
            }
            _ => {}
        }
    }
    assert!(down.values().all(|v| *v == 0), "{down:?}");
}

#[test]
fn type_with_ref_replace_and_submit() {
    let t = setup();
    let r = ref_of(
        &t.ok(
            "find",
            json!({"name": "To", "exact": true, "all_windows": true}),
        )
        .text,
        "To",
    );
    t.ok(
        "type",
        json!({"ref": r, "text": "ada@example.com", "replace": true, "submit": true}),
    );
    let d = t.fake.desk();
    assert_eq!(
        d.element_actions[0].1,
        ElementAction::Focus,
        "focused first"
    );
    // Emptied through the value pattern (Ctrl+A is not universal).
    assert_eq!(
        d.element_actions[1].1,
        ElementAction::SetValue(String::new()),
        "cleared before typing"
    );
    assert!(
        !d.events.contains(&InputEvent::Key {
            vk: crate::keys::vk::CONTROL,
            down: true
        }),
        "no ctrl+a when the value pattern worked"
    );
    assert_eq!(d.typed_text(), "ada@example.com\n");
    let h = d.handle_of("To").unwrap();
    drop(d);
    assert_eq!(
        t.fake.desk().node_mut(h).unwrap().value.as_deref(),
        Some("ada@example.com")
    );
}

#[test]
fn replace_falls_back_to_ctrl_a_and_reports_what_the_field_holds() {
    let t = setup();
    let r = ref_of(
        &t.ok(
            "find",
            json!({"name": "To", "exact": true, "all_windows": true}),
        )
        .text,
        "To",
    );
    // An app whose value pattern ignores the clear.
    let h = t.fake.desk().handle_of("To").unwrap();
    t.fake.desk().node_mut(h).unwrap().value = Some("old ".into());
    t.fake.desk().node_mut(h).unwrap().state.read_only = Some(true);
    let out = t.ok("type", json!({"ref": r, "text": "new", "replace": true}));
    let d = t.fake.desk();
    assert!(
        d.events.contains(&InputEvent::Key {
            vk: crate::keys::vk::CONTROL,
            down: true
        }),
        "ctrl+a when the value pattern cannot be used"
    );
    drop(d);
    // The fake ignores Ctrl+A, so the old text stays: the agent is told.
    assert!(
        out.text.contains("The field now reads \"old new\""),
        "{}",
        out.text
    );
}

#[test]
fn set_value_through_ui_automation_needs_no_input() {
    let mut cfg = Config::default();
    cfg.policy.allow_input = false;
    let t = setup_with(cfg, FakeDesktop::demo());
    let r = ref_of(
        &t.ok("find", json!({"name": "Subject", "all_windows": true}))
            .text,
        "Subject",
    );
    let msg = t.err("type", json!({"ref": r, "text": "Hi"}));
    assert!(msg.contains("allow_input"), "{msg}");
    t.ok("type", json!({"ref": r, "text": "Hi", "method": "value"}));
    let h = t.fake.desk().handle_of("Subject").unwrap();
    assert_eq!(
        t.fake.desk().node_mut(h).unwrap().value.as_deref(),
        Some("Hi")
    );
    assert!(t.events().is_empty());
}

#[test]
fn password_fields_ask_and_are_never_logged() {
    let dir = std::env::temp_dir().join(format!(
        "diving-engine-test-{}",
        crate::audit::random_hex(4)
    ));
    let safety = Arc::new(SafetyState::new());
    let fake = Arc::new(FakePlatform::demo(safety.clone()));
    let log = AuditLog::open(&dir, "pw", json!({})).unwrap();
    let path = log.path().to_path_buf();
    let engine = Engine::new(fake.clone(), safety, Config::default(), log);
    let out = engine.call(
        "find",
        json!({"name": "Mail password", "all_windows": true}),
    );
    let r = ref_of(&out.text, "Mail password");
    fake.desk().answers.push_back(ConfirmAnswer::Allow);
    let out = engine.call("type", json!({"ref": r, "text": "s3cret-value"}));
    assert!(!out.is_error, "{}", out.text);
    assert!(!out.text.contains("s3cret"), "{}", out.text);
    assert!(
        fake.desk().confirms[0]
            .reasons
            .iter()
            .any(|r| r.contains("password"))
    );
    let read = engine.call("read", json!({"ref": r}));
    assert!(
        read.is_error && read.text.contains("never reads password"),
        "{}",
        read.text
    );
    let log = std::fs::read_to_string(&path).unwrap();
    assert!(!log.contains("s3cret"), "{log}");
    assert!(log.contains("[redacted, 12 characters]"), "{log}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn keys_press_and_release_in_order() {
    let t = setup();
    t.ok("key", json!({"keys": "ctrl+s"}));
    let s = crate::keys::lookup("s").unwrap();
    let ctrl = crate::keys::vk::CONTROL;
    assert_eq!(
        t.events(),
        vec![
            InputEvent::Key {
                vk: ctrl,
                down: true
            },
            InputEvent::Key { vk: s, down: true },
            InputEvent::Key { vk: s, down: false },
            InputEvent::Key {
                vk: ctrl,
                down: false
            },
        ]
    );
    let msg = t.err("key", json!({"keys": "ctrl+bogus"}));
    assert!(msg.contains("invalid_arguments"), "{msg}");
    // win+r asks first.
    let msg = t.err("key", json!({"keys": "win+r"}));
    assert!(msg.contains("declined"), "{msg}");
}

#[test]
fn emergency_stop_interrupts_and_releases_everything() {
    let t = setup();
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let c = count.clone();
    t.fake.desk().on_input = Some(Arc::new(move |_ev, safety| {
        if c.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 5 {
            safety.stop("Esc pressed twice");
        }
    }));
    let msg = t.err("type", json!({"text": "abcdefghijklmnopqrstuvwxyz"}));
    assert!(
        msg.contains("stopped_by_user") && msg.contains("Esc pressed twice"),
        "{msg}"
    );
    let typed = t.fake.desk().typed_text();
    assert!(typed.len() < 5, "typing stopped early: {typed}");
    // While stopped, everything but status refuses.
    let msg = t.err("observe", json!({}));
    assert!(msg.contains("stopped_by_user"), "{msg}");
    let status = t.ok("status", json!({}));
    assert!(
        status.text.contains("Stopped: YES (Esc pressed twice)"),
        "{}",
        status.text
    );
    t.safety.resume();
    t.fake.desk().on_input = None;
    t.ok("observe", json!({}));
}

#[test]
fn agents_are_never_told_how_to_resume() {
    // An agent that can run shell commands must not learn a way to undo the
    // user's stop: every text it sees only says that the user resumes.
    let t = setup();
    t.safety.stop("Esc pressed twice");
    let refused = t.err("observe", json!({}));
    let status = t.ok("status", json!({})).text;
    for text in [refused.as_str(), status.as_str(), AGENT_GUIDE] {
        assert!(!text.contains("diving resume"), "{text}");
    }
    assert!(refused.contains("Only the user can resume"), "{refused}");
    assert!(status.contains("Only the user can resume"), "{status}");
}

#[test]
fn a_cancelled_call_stops_between_events_and_releases_keys() {
    let t = setup();
    let cancel = CancelToken::new();
    let (c, n) = (
        cancel.clone(),
        Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    );
    t.fake.desk().on_input = Some(Arc::new(move |ev, _| {
        if matches!(ev, InputEvent::Unicode { down: true, .. })
            && n.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 4
        {
            c.cancel();
        }
    }));
    let out = t
        .engine
        .call_with("type", json!({"text": "hello world"}), &cancel);
    assert!(
        out.is_error && out.text.starts_with("cancelled"),
        "{}",
        out.text
    );
    assert_eq!(t.fake.desk().typed_text(), "hello");

    // A chord cancelled half-way lets go of its modifier.
    let cancel = CancelToken::new();
    let c = cancel.clone();
    t.fake.desk().on_input = Some(Arc::new(move |ev, _| {
        if *ev
            == (InputEvent::Key {
                vk: crate::keys::vk::CONTROL,
                down: true,
            })
        {
            c.cancel();
        }
    }));
    let out = t
        .engine
        .call_with("key", json!({"keys": "ctrl+a"}), &cancel);
    assert!(out.text.starts_with("cancelled"), "{}", out.text);
    assert_eq!(
        t.events().last(),
        Some(&InputEvent::Key {
            vk: crate::keys::vk::CONTROL,
            down: false
        })
    );

    // Cancelling one call does not affect the next, and a call whose
    // token is cancelled before it starts does nothing.
    t.fake.desk().on_input = None;
    t.ok("type", json!({"text": "!"}));
    let early = CancelToken::new();
    early.cancel();
    let before = t.events().len();
    let out = t.engine.call_with("type", json!({"text": "x"}), &early);
    assert!(out.text.starts_with("cancelled"), "{}", out.text);
    assert_eq!(t.events().len(), before);
}

#[test]
fn stop_mid_chord_releases_held_modifiers() {
    let t = setup();
    t.fake.desk().on_input = Some(Arc::new(|ev, safety| {
        if *ev
            == (InputEvent::Key {
                vk: crate::keys::vk::CONTROL,
                down: true,
            })
        {
            safety.stop("hotkey");
        }
    }));
    t.err("key", json!({"keys": "ctrl+a"}));
    let ev = t.events();
    assert_eq!(
        ev.last(),
        Some(&InputEvent::Key {
            vk: crate::keys::vk::CONTROL,
            down: false
        }),
        "{ev:?}"
    );
}

#[test]
fn user_takeover_pauses_injected_input() {
    let t = setup();
    t.fake.desk().on_input = Some(Arc::new(|ev, safety| {
        if matches!(ev, InputEvent::MouseMove(_)) {
            safety.note_user_input();
        }
    }));
    let r = ref_of(&t.ok("observe", json!({})).text, "File");
    let msg = t.err("click", json!({"ref": r}));
    assert!(msg.contains("user_active"), "{msg}");
    assert_eq!(t.events().len(), 1, "no click after the takeover");
    // The user is still busy: the next action waits, then gives up.
    t.fake.desk().on_input = None;
    let msg = t.err("click", json!({"ref": r}));
    assert!(msg.contains("user_active"), "{msg}");
    assert!(
        t.fake.desk().clock >= Duration::from_millis(2000),
        "waited idle_wait_ms"
    );
}

#[test]
fn the_indicator_clears_when_an_action_fails_after_showing_it() {
    // The user takes the mouse back as soon as Diving moves it.
    let takeover = || {
        let t = setup();
        t.fake.desk().on_input = Some(Arc::new(|ev, safety| {
            if matches!(ev, InputEvent::MouseMove(_)) {
                safety.note_user_input();
            }
        }));
        t
    };
    let acting = |a: &Activity| match a {
        Activity::Acting { action, .. } => action.split(' ').next().unwrap_or("").to_string(),
        Activity::Idle => "idle".to_string(),
    };

    let t = takeover();
    let r = ref_of(&t.ok("observe", json!({})).text, "File");
    let msg = t.err("click", json!({"ref": r}));
    assert!(msg.contains("user_active"), "{msg}");
    let shown: Vec<String> = t.fake.desk().activity.iter().map(acting).collect();
    assert_eq!(shown, ["click", "idle"]);

    // In a batch, the step that succeeded clears it itself, and the step
    // that failed is cleared once, at the end.
    let t = takeover();
    let r = ref_of(&t.ok("observe", json!({})).text, "File");
    let out = t.engine.call(
        "batch",
        json!({"steps": [
            {"tool": "key", "args": {"keys": "a"}},
            {"tool": "click", "args": {"ref": r}},
        ]}),
    );
    assert!(out.text.contains("user_active"), "{}", out.text);
    let shown: Vec<String> = t.fake.desk().activity.iter().map(acting).collect();
    assert_eq!(shown, ["press", "idle", "click", "idle"]);
}

#[test]
fn profiles_dry_run_and_limits() {
    let mut cfg = Config::default();
    cfg.policy.profile = Profile::Observe;
    let t = setup_with(cfg, FakeDesktop::demo());
    let msg = t.err("key", json!({"keys": "a"}));
    assert!(msg.contains("observe"), "{msg}");
    t.ok("observe", json!({}));

    let mut cfg = Config::default();
    cfg.policy.dry_run = true;
    let t = setup_with(cfg, FakeDesktop::demo());
    let out = t.ok("key", json!({"keys": "ctrl+s"}));
    assert!(out.text.starts_with("[dry run]"), "{}", out.text);
    let r = ref_of(
        &t.ok("find", json!({"name": "Send", "all_windows": true}))
            .text,
        "Send",
    );
    let out = t.ok("click", json!({"ref": r}));
    assert!(out.text.starts_with("[dry run]"), "{}", out.text);
    assert!(t.events().is_empty() && t.fake.desk().confirms.is_empty());

    let mut cfg = Config::default();
    cfg.policy.max_actions_per_minute = 2;
    let t = setup_with(cfg, FakeDesktop::demo());
    t.ok("key", json!({"keys": "a"}));
    t.ok("key", json!({"keys": "b"}));
    let msg = t.err("key", json!({"keys": "c"}));
    assert!(msg.contains("rate_limited"), "{msg}");
}

#[test]
fn element_actions_check_support() {
    let t = setup();
    let r = ref_of(
        &t.ok("find", json!({"role": "checkbox", "all_windows": true}))
            .text,
        "Request a read receipt",
    );
    t.ok("element", json!({"ref": r, "action": "toggle"}));
    let h = t.fake.desk().handle_of("Request a read receipt").unwrap();
    assert_eq!(
        t.fake.desk().node_mut(h).unwrap().state.toggle,
        Some(crate::tree::Toggle::On)
    );
    let msg = t.err("element", json!({"ref": r, "action": "expand"}));
    assert!(
        msg.contains("unsupported") && msg.contains("toggle"),
        "{msg}"
    );
    let msg = t.err("element", json!({"ref": "w1", "action": "invoke"}));
    assert!(msg.contains("window ref"), "{msg}");
}

#[test]
fn stale_refs_are_reported() {
    let t = setup();
    let r = ref_of(&t.ok("observe", json!({})).text, "File");
    let h = t.fake.desk().handle_of("File").unwrap();
    {
        let mut d = t.fake.desk();
        let bar = d.handle_of("Menu").unwrap();
        d.node_mut(bar).unwrap().children.retain(|c| c.handle != h);
    }
    let msg = t.err("click", json!({"ref": r}));
    assert!(
        msg.contains("stale_ref") && msg.contains("observe"),
        "{msg}"
    );
    let msg = t.err("click", json!({"ref": "e999"}));
    assert!(msg.contains("stale_ref"), "{msg}");
}

#[test]
fn refs_this_process_never_gave_out_are_explained() {
    let t = setup();
    t.ok("observe", json!({})); // issues e1.., w1..
    for (tool, args, next) in [
        ("click", json!({"ref": "e999"}), "Call observe or find"),
        (
            "window",
            json!({"window": "w99", "action": "focus"}),
            "Call windows",
        ),
        ("click", json!({"ref": "t9"}), "Call read with ocr=true"),
    ] {
        let msg = t.err(tool, args);
        assert!(
            msg.contains("stale_ref") && msg.contains("never given out here"),
            "{msg}"
        );
        assert!(msg.contains(next) && msg.contains("diving call"), "{msg}");
    }
    // A ref that was given out and then went away still reads as stale.
    let r = ref_of(&t.ok("observe", json!({})).text, "File");
    let h = t.fake.desk().handle_of("File").unwrap();
    {
        let mut d = t.fake.desk();
        let bar = d.handle_of("Menu").unwrap();
        d.node_mut(bar).unwrap().children.retain(|c| c.handle != h);
    }
    t.ok("observe", json!({}));
    let msg = t.err("click", json!({"ref": r}));
    assert!(!msg.contains("never given out"), "{msg}");
}

#[test]
fn windows_launch_and_window_actions() {
    let t = setup();
    let list = t.ok("windows", json!({})).text;
    assert!(list.contains("display 1: 1920x1080"), "{list}");
    assert!(list.contains("[foreground]"), "{list}");
    let out = t.ok("launch", json!({"program": "notepad"}));
    assert!(out.text.contains("New window: w"), "{}", out.text);
    let msg = t.err(
        "launch",
        json!({"program": "powershell.exe", "args": ["-c", "rm -r ~"]}),
    );
    assert!(msg.contains("declined"), "{msg}");
    assert_eq!(
        t.fake.desk().launched.len(),
        1,
        "powershell was not started"
    );
    t.ok("window", json!({"window": "Mail", "action": "minimize"}));
    assert_eq!(
        t.fake.desk().window_actions.last().unwrap().1,
        WindowAction::Minimize
    );
    let msg = t.err("window", json!({"window": "KeePass", "action": "close"}));
    assert!(msg.contains("deny list"), "{msg}");
}

#[test]
fn clipboard_read_asks_write_does_not() {
    let t = setup();
    t.ok("clipboard", json!({"action": "write", "text": "hello"}));
    let msg = t.err("clipboard", json!({"action": "read"}));
    assert!(msg.contains("declined"), "{msg}");
    t.fake.desk().answers.push_back(ConfirmAnswer::Allow);
    let out = t.ok("clipboard", json!({"action": "read"}));
    assert!(
        out.text
            .starts_with("Clipboard text (5 characters):\nhello"),
        "{}",
        out.text
    );
}

#[test]
fn ocr_lines_become_clickable_text_refs() {
    let t = setup();
    t.fake.desk().ocr_lines = vec![OcrLine {
        text: "Open file".into(),
        rect: Rect::new(10, 20, 100, 16),
    }];
    let out = t.ok("read", json!({"ocr": true}));
    assert!(out.text.contains("- t1: \"Open file\""), "{}", out.text);
    t.ok("click", json!({"ref": "t1"}));
    // Notepad's window starts at (80, 60): the line's centre on screen.
    assert_eq!(
        t.events()[0],
        InputEvent::MouseMove(Point::new(80 + 10 + 50, 60 + 20 + 8))
    );
}

#[test]
fn batch_runs_steps_and_stops_at_errors() {
    let t = setup();
    let out = t.ok(
        "batch",
        json!({"steps": [
            {"tool": "type", "args": {"text": "hi"}},
            {"tool": "key", "args": {"keys": "enter"}},
        ]}),
    );
    assert!(
        out.text.contains("1. type: Typed 2 characters")
            && out.text.contains("2. key: Pressed Enter"),
        "{}",
        out.text
    );
    let out = t.engine.call(
        "batch",
        json!({"steps": [
            {"tool": "click", "args": {"ref": "e999"}},
            {"tool": "type", "args": {"text": "never"}},
        ]}),
    );
    assert!(
        out.is_error && out.text.contains("Stopped at step 1"),
        "{}",
        out.text
    );
    assert!(!t.fake.desk().typed_text().contains("never"));
    let msg = t.err(
        "batch",
        json!({"steps": [{"tool": "batch", "args": {"steps": []}}]}),
    );
    assert!(msg.contains("another batch"), "{msg}");
}

#[test]
fn environment_conditions_are_reported() {
    let t = setup();
    t.fake.desk().desktop_state = DesktopState::Locked;
    let msg = t.err("observe", json!({}));
    assert!(msg.contains("secure_desktop"), "{msg}");
    t.fake.desk().desktop_state = DesktopState::Normal;
    t.fake.desk().busy = true;
    let msg = t.err("key", json!({"keys": "a"}));
    assert!(msg.contains("busy"), "{msg}");
    t.fake.desk().busy = false;
    t.fake.desk().windows[0].info.elevated = true;
    let msg = t.err("key", json!({"keys": "a"}));
    assert!(msg.contains("target_elevated"), "{msg}");
    let msg = t.err("tap", json!({}));
    assert!(
        msg.contains("no tool named") && msg.contains("click"),
        "{msg}"
    );
}

#[test]
fn wait_conditions() {
    let t = setup();
    let out = t.ok("wait", json!({"seconds": 2}));
    assert_eq!(out.text, "Waited 2 s.");
    let out = t.ok("wait", json!({"until": "element", "name": "Text Editor"}));
    assert!(out.text.contains("appeared"), "{}", out.text);
    let msg = t.err(
        "wait",
        json!({"until": "window", "window": "Calculator", "timeout": 1}),
    );
    assert!(msg.contains("timeout"), "{msg}");
    let out = t.ok("wait", json!({"until": "idle", "timeout": 5}));
    assert!(out.text.contains("still"), "{}", out.text);
    let msg = t.err("wait", json!({"seconds": 99}));
    assert!(msg.contains("between 0 and 30"), "{msg}");
}

#[test]
fn read_returns_element_and_window_text() {
    let t = setup();
    let r = ref_of(&t.ok("observe", json!({})).text, "Text Editor");
    t.fake.desk().focused = None;
    {
        let mut d = t.fake.desk();
        let h = d.handle_of("Text Editor").unwrap();
        d.node_mut(h).unwrap().value = Some("line one\nline two".into());
    }
    let out = t.ok("read", json!({"ref": r}));
    assert!(out.text.ends_with("line one\nline two"), "{}", out.text);
    let out = t.ok("read", json!({}));
    assert!(out.text.contains("Ln 1, Col 1"), "{}", out.text);
}

#[test]
fn action_results_report_focus_and_optionally_a_screenshot() {
    let t = setup();
    let out = t.ok("key", json!({"keys": "a", "screenshot": true}));
    assert!(
        out.text.contains("Focus: document \"Text Editor\""),
        "{}",
        out.text
    );
    assert!(out.image.is_some());
    let a = t.fake.desk().activity.clone();
    assert!(matches!(a.first(), Some(Activity::Acting { .. })), "{a:?}");
    assert_eq!(a.last(), Some(&Activity::Idle));
}

#[test]
fn covered_targets_are_raised_only_after_permission() {
    let t = setup();
    // The checkbox sits under Notepad; give it a risky name so clicking asks.
    {
        let mut d = t.fake.desk();
        let h = d.handle_of("Request a read receipt").unwrap();
        d.node_mut(h).unwrap().name = "Delete draft".into();
    }
    let r = ref_of(
        &t.ok("find", json!({"role": "checkbox", "all_windows": true}))
            .text,
        "Delete draft",
    );
    let msg = t.err("click", json!({"ref": r}));
    assert!(msg.contains("declined"), "{msg}");
    assert!(
        t.fake.desk().window_actions.is_empty(),
        "declined click must not raise the window"
    );
    assert!(t.events().is_empty());
    t.fake.desk().answers.push_back(ConfirmAnswer::Allow);
    t.ok("click", json!({"ref": r}));
    let d = t.fake.desk();
    assert_eq!(d.window_actions.len(), 1, "raised once, after the answer");
    assert_eq!(d.window_actions[0].1, WindowAction::Focus);
    assert_eq!(d.events[0], InputEvent::MouseMove(Point::new(750, 352)));
}

#[test]
fn record_screenshots_saves_masked_images_after_actions_only() {
    let dir = std::env::temp_dir().join(format!(
        "diving-engine-test-{}",
        crate::audit::random_hex(4)
    ));
    let safety = Arc::new(SafetyState::new());
    let fake = Arc::new(FakePlatform::demo(safety.clone()));
    let mut cfg = Config::default();
    cfg.privacy.record_screenshots = true;
    let log = AuditLog::open(&dir, "shots", json!({})).unwrap();
    let path = log.path().to_path_buf();
    let engine = Engine::new(fake.clone(), safety.clone(), cfg, log);
    // The agent's coordinate space comes from its own screenshot only.
    let shot = engine.call("screenshot", json!({"window": "Notepad"}));
    assert!(!shot.is_error, "{}", shot.text);
    let before = engine.lock().last_map;
    let out = engine.call("key", json!({"keys": "ctrl+s"}));
    assert!(!out.is_error, "{}", out.text);
    assert_eq!(engine.lock().last_map, before);
    // Refused: no screenshot.
    let out = engine.call("key", json!({"keys": "win+r"}));
    assert!(out.is_error);
    safety.stop("test");
    let _ = engine.call("key", json!({"keys": "ctrl+s"}));
    let records: Vec<Value> = std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .skip(1)
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let shots: Vec<(&str, Option<&str>)> = records
        .iter()
        .filter_map(|r| Some((r["tool"].as_str()?, r["screenshot"].as_str())))
        .collect();
    assert_eq!(
        shots,
        vec![
            ("screenshot", None),
            ("key", Some("session-shots/000002.png")),
            ("key", None),
            ("key", None),
        ]
    );
    let png = std::fs::read(dir.join("session-shots/000002.png")).unwrap();
    assert!(png.starts_with(b"\x89PNG"), "not a PNG");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn record_screenshots_is_off_by_default() {
    let dir = std::env::temp_dir().join(format!(
        "diving-engine-test-{}",
        crate::audit::random_hex(4)
    ));
    let safety = Arc::new(SafetyState::new());
    let fake = Arc::new(FakePlatform::demo(safety.clone()));
    let log = AuditLog::open(&dir, "noshots", json!({})).unwrap();
    let engine = Engine::new(fake, safety, Config::default(), log);
    assert!(!engine.call("key", json!({"keys": "ctrl+s"})).is_error);
    assert!(!dir.join("session-noshots").exists());
    let log = std::fs::read_to_string(dir.join("session-noshots.jsonl")).unwrap();
    assert!(!log.contains("\"screenshot\""), "{log}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Invariant 4: without the hooks the stop keys cannot work, so no mouse or
/// keyboard input is sent; element actions, which the user's input does
/// not race, still work.
#[test]
fn no_input_is_sent_while_the_stop_keys_are_not_armed() {
    let safety = Arc::new(SafetyState::new());
    let fake = Arc::new(FakePlatform::new(safety.clone(), FakeDesktop::demo()).with_broken_hooks());
    let engine = Engine::new(
        fake.clone(),
        safety.clone(),
        Config::default(),
        AuditLog::disabled("test"),
    );
    let t = T {
        engine,
        fake,
        safety,
    };
    for (tool, args) in [
        ("click", json!({"x": 400, "y": 300, "space": "screen"})),
        ("type", json!({"text": "hi"})),
        ("key", json!({"keys": "ctrl+s"})),
    ] {
        let msg = t.err(tool, args);
        assert!(msg.contains("not armed"), "{tool}: {msg}");
    }
    assert!(
        t.fake.desk().events.is_empty(),
        "{:?}",
        t.fake.desk().events
    );
    let r = ref_of(
        &t.ok("find", json!({"role": "checkbox", "all_windows": true}))
            .text,
        "Request a read receipt",
    );
    t.ok("element", json!({"ref": r, "action": "toggle"}));
}
