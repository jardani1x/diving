//! A scripted desktop implementing [`Platform`], for tests and for running
//! the MCP server without Windows (`diving mcp --fake`). In tests time is
//! virtual (`sleep` advances a clock instead of blocking);
//! [`FakePlatform::with_real_time`] makes it pass for real, as a person or
//! an agent trying Diving out expects.

use crate::error::{ErrorCode, ToolError, ToolResult};
use crate::geometry::{Display, Point, Rect};
use crate::image::{Image, Rgb};
use crate::keys;
use crate::platform::{
    Activity, ConfirmAnswer, ConfirmRequest, Confirmed, DesktopState, ElementAction, InputEvent,
    LaunchRequest, Launched, OcrLine, Platform, TreeRequest, WindowAction, WindowId, WindowInfo,
};
use crate::safety::{Button, NotTheUser, SafetyState};
use crate::tree::{ElementHandle, ElementNode, ElementState, Patterns, Role, Toggle};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The colour the fake draws password fields in (tests check it is masked).
pub const PASSWORD_COLOR: Rgb = Rgb(255, 0, 255);

pub struct FakeWindow {
    pub info: WindowInfo,
    pub tree: ElementNode,
    pub color: Rgb,
}

pub type InputHook = Arc<dyn Fn(&InputEvent, &SafetyState) + Send + Sync>;

pub struct FakeDesktop {
    pub displays: Vec<Display>,
    /// Topmost first.
    pub windows: Vec<FakeWindow>,
    pub events: Vec<InputEvent>,
    pub element_actions: Vec<(ElementHandle, ElementAction)>,
    pub window_actions: Vec<(WindowId, WindowAction)>,
    pub clipboard: Option<String>,
    pub launched: Vec<LaunchRequest>,
    pub answers: VecDeque<ConfirmAnswer>,
    /// The client cancels the call while the user is being asked.
    pub cancel_while_asking: bool,
    /// Presses the next question ignores before its answer.
    pub ignored_presses: Vec<NotTheUser>,
    pub confirms: Vec<ConfirmRequest>,
    pub activity: Vec<Activity>,
    pub focused: Option<ElementHandle>,
    pub cursor: Point,
    pub ocr_lines: Vec<OcrLine>,
    pub busy: bool,
    pub elevated: bool,
    pub desktop_state: DesktopState,
    /// UTF-16 units typed (Enter adds '\n', Tab '\t').
    pub typed: Vec<u16>,
    /// The first half of a surrogate pair being typed.
    pending_high: Option<u16>,
    pub clock: Duration,
    pub next_handle: u64,
    pub next_pid: u32,
    /// Called after every injected event, e.g. to simulate the user
    /// pressing the stop keys part-way through.
    pub on_input: Option<InputHook>,
}

pub struct FakePlatform {
    safety: Arc<SafetyState>,
    desk: Mutex<FakeDesktop>,
    epoch: Instant,
    own_pid: u32,
    real_time: bool,
    /// The input hooks cannot start (as when Windows refuses them).
    broken_hooks: bool,
}

/// Build an element. Children get their window and pid from [`FakeBuilder::window`].
pub fn el(role: Role, name: &str, rect: Rect) -> ElementNode {
    let patterns = match role {
        Role::Button | Role::MenuItem | Role::Hyperlink | Role::SplitButton => {
            Patterns(Patterns::INVOKE)
        }
        Role::CheckBox => Patterns(Patterns::TOGGLE),
        Role::Edit => Patterns(Patterns::VALUE | Patterns::TEXT),
        Role::Document => Patterns(Patterns::TEXT | Patterns::VALUE),
        Role::ListItem | Role::TabItem | Role::RadioButton => Patterns(Patterns::SELECTION_ITEM),
        Role::ComboBox | Role::TreeItem => Patterns(Patterns::EXPAND_COLLAPSE),
        _ => Patterns::default(),
    };
    let focusable = matches!(
        role,
        Role::Button
            | Role::Edit
            | Role::Document
            | Role::CheckBox
            | Role::ComboBox
            | Role::ListItem
            | Role::MenuItem
    );
    ElementNode {
        role,
        name: name.into(),
        rect,
        patterns,
        state: ElementState {
            enabled: true,
            focusable,
            toggle: (role == Role::CheckBox).then_some(Toggle::Off),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub fn with_children(mut n: ElementNode, children: Vec<ElementNode>) -> ElementNode {
    n.children = children;
    n
}

fn walk_mut(n: &mut ElementNode, f: &mut dyn FnMut(&mut ElementNode)) {
    f(n);
    for c in &mut n.children {
        walk_mut(c, f);
    }
}

fn find_node(n: &ElementNode, h: ElementHandle) -> Option<&ElementNode> {
    if n.handle == h {
        return Some(n);
    }
    n.children.iter().find_map(|c| find_node(c, h))
}

fn find_node_mut(n: &mut ElementNode, h: ElementHandle) -> Option<&mut ElementNode> {
    if n.handle == h {
        return Some(n);
    }
    n.children.iter_mut().find_map(|c| find_node_mut(c, h))
}

fn deepest_at(n: &ElementNode, p: Point) -> Option<&ElementNode> {
    if !n.rect.contains(p) {
        return None;
    }
    for c in n.children.iter().rev() {
        if let Some(d) = deepest_at(c, p) {
            return Some(d);
        }
    }
    Some(n)
}

fn shallow(n: &ElementNode) -> ElementNode {
    ElementNode {
        children: vec![],
        ..n.clone()
    }
}

impl FakeDesktop {
    pub fn empty() -> FakeDesktop {
        let rect = Rect::new(0, 0, 1920, 1080);
        FakeDesktop {
            displays: vec![Display {
                index: 1,
                name: "DISPLAY1".into(),
                rect,
                work: Rect::new(0, 0, 1920, 1040),
                scale: 1.0,
                primary: true,
            }],
            windows: vec![],
            events: vec![],
            element_actions: vec![],
            window_actions: vec![],
            clipboard: None,
            launched: vec![],
            answers: VecDeque::new(),
            cancel_while_asking: false,
            ignored_presses: vec![],
            confirms: vec![],
            activity: vec![],
            focused: None,
            cursor: Point::new(960, 540),
            ocr_lines: vec![],
            busy: false,
            elevated: false,
            desktop_state: DesktopState::Normal,
            typed: vec![],
            pending_high: None,
            clock: Duration::ZERO,
            next_handle: 1,
            next_pid: 1000,
            on_input: None,
        }
    }

    /// Add a window on top (or below the others with `on_top = false`).
    /// Assigns handles, keys, pids and window ids to its elements.
    pub fn add_window(
        &mut self,
        mut info: WindowInfo,
        mut tree: ElementNode,
        color: Rgb,
        on_top: bool,
    ) -> WindowId {
        if info.pid == 0 {
            info.pid = self.next_pid;
            self.next_pid += 1;
        }
        if info.id == 0 {
            info.id = 0x10000 + self.windows.len() as i64 * 0x10;
        }
        let (pid, id) = (info.pid, info.id);
        if tree.rect.is_empty() {
            tree.rect = info.rect;
        }
        let next = &mut self.next_handle;
        walk_mut(&mut tree, &mut |n| {
            n.handle = *next;
            n.key = format!("{pid}.{}", *next);
            n.pid = pid;
            n.window = id;
            *next += 1;
        });
        if info.foreground {
            for w in &mut self.windows {
                w.info.foreground = false;
            }
        }
        let w = FakeWindow { info, tree, color };
        if on_top {
            self.windows.insert(0, w);
        } else {
            self.windows.push(w);
        }
        id
    }

    pub fn handle_of(&self, name: &str) -> Option<ElementHandle> {
        for w in &self.windows {
            let mut found = None;
            w.tree.walk(&mut |n, _| {
                if found.is_none() && n.name == name {
                    found = Some(n.handle);
                }
            });
            if found.is_some() {
                return found;
            }
        }
        None
    }

    /// A text field with a value shows what is typed into it (password
    /// fields excepted: the fake never exposes theirs).
    fn type_into_focused(&mut self, unit: u16) {
        let c = if (0xD800..0xDC00).contains(&unit) {
            self.pending_high = Some(unit);
            return;
        } else if let Some(hi) = self.pending_high.take() {
            char::decode_utf16([hi, unit]).next().and_then(Result::ok)
        } else {
            char::from_u32(u32::from(unit))
        };
        let (Some(c), Some(h)) = (c, self.focused) else {
            return;
        };
        if let Some(n) = self.node_mut(h)
            && !n.state.password
            && let Some(v) = n.value.as_mut()
        {
            v.push(c);
        }
    }

    pub fn node_mut(&mut self, h: ElementHandle) -> Option<&mut ElementNode> {
        self.windows
            .iter_mut()
            .find_map(|w| find_node_mut(&mut w.tree, h))
    }

    fn node(&self, h: ElementHandle) -> Option<&ElementNode> {
        self.windows.iter().find_map(|w| find_node(&w.tree, h))
    }

    /// Bring the window with this title to the front (tests).
    pub fn focus_title(&mut self, title: &str) {
        if let Some(id) = self
            .windows
            .iter()
            .find(|w| w.info.title == title)
            .map(|w| w.info.id)
        {
            self.bring_to_front(id);
        }
    }

    pub fn bring_to_front(&mut self, id: WindowId) {
        if let Some(i) = self.windows.iter().position(|w| w.info.id == id) {
            let mut w = self.windows.remove(i);
            w.info.minimized = false;
            for o in &mut self.windows {
                o.info.foreground = false;
            }
            w.info.foreground = true;
            self.windows.insert(0, w);
        }
    }

    fn window_at(&self, p: Point) -> Option<&FakeWindow> {
        self.windows
            .iter()
            .find(|w| !w.info.minimized && w.info.rect.contains(p))
    }

    pub fn typed_text(&self) -> String {
        String::from_utf16_lossy(&self.typed)
    }

    /// A small desktop: Notepad in front, a mail window with a Send button
    /// and a password field, a password manager (on the default deny list)
    /// and a terminal.
    pub fn demo() -> FakeDesktop {
        let mut d = FakeDesktop::empty();
        let term = Rect::new(0, 700, 900, 340);
        d.add_window(
            WindowInfo {
                title: "Windows PowerShell".into(),
                class_name: "CASCADIA_HOSTING_WINDOW_CLASS".into(),
                process: "WindowsTerminal.exe".into(),
                rect: term,
                ..Default::default()
            },
            with_children(
                el(Role::Window, "Windows PowerShell", term),
                vec![el(Role::Document, "Terminal", Rect::new(10, 740, 880, 290))],
            ),
            Rgb(12, 12, 12),
            true,
        );
        let kp = Rect::new(1250, 80, 600, 500);
        d.add_window(
            WindowInfo {
                title: "Passwords.kdbx - KeePass".into(),
                class_name: "WindowsForms10.Window.8.app.0.1".into(),
                process: "KeePass.exe".into(),
                rect: kp,
                ..Default::default()
            },
            with_children(
                el(Role::Window, "Passwords.kdbx - KeePass", kp),
                vec![el(
                    Role::ListItem,
                    "Bank: hunter2",
                    Rect::new(1260, 120, 580, 24),
                )],
            ),
            Rgb(20, 90, 40),
            true,
        );
        let mail = Rect::new(560, 160, 900, 620);
        let mut to = el(Role::Edit, "To", Rect::new(640, 220, 700, 28));
        to.value = Some(String::new());
        let mut pw = el(Role::Edit, "Mail password", Rect::new(640, 300, 300, 28));
        pw.state.password = true;
        d.add_window(
            WindowInfo {
                title: "New message - Mail".into(),
                class_name: "rctrl_renwnd32".into(),
                process: "OUTLOOK.EXE".into(),
                rect: mail,
                ..Default::default()
            },
            with_children(
                el(Role::Window, "New message - Mail", mail),
                vec![
                    to,
                    el(Role::Edit, "Subject", Rect::new(640, 260, 700, 28)),
                    pw,
                    el(
                        Role::CheckBox,
                        "Request a read receipt",
                        Rect::new(640, 340, 220, 24),
                    ),
                    el(Role::Button, "Send", Rect::new(1350, 720, 90, 32)),
                ],
            ),
            Rgb(230, 236, 245),
            true,
        );
        let np = Rect::new(80, 60, 820, 600);
        let mut editor = el(Role::Document, "Text Editor", Rect::new(90, 140, 800, 480));
        editor.value = Some(String::new());
        editor.state.focused = true;
        let file = with_children(
            el(Role::MenuItem, "File", Rect::new(90, 100, 40, 24)),
            vec![],
        );
        let mut status = el(Role::Text, "Ln 1, Col 1", Rect::new(90, 630, 200, 20));
        status.patterns = Patterns::default();
        d.add_window(
            WindowInfo {
                title: "Untitled - Notepad".into(),
                class_name: "Notepad".into(),
                process: "notepad.exe".into(),
                rect: np,
                foreground: true,
                ..Default::default()
            },
            with_children(
                el(Role::Window, "Untitled - Notepad", np),
                vec![
                    with_children(
                        el(Role::MenuBar, "Menu", Rect::new(90, 100, 300, 24)),
                        vec![
                            file,
                            el(Role::MenuItem, "Edit", Rect::new(130, 100, 40, 24)),
                        ],
                    ),
                    editor,
                    status,
                ],
            ),
            Rgb(250, 250, 250),
            true,
        );
        d.focused = d.handle_of("Text Editor");
        d
    }
}

impl FakePlatform {
    pub fn new(safety: Arc<SafetyState>, desk: FakeDesktop) -> FakePlatform {
        FakePlatform {
            safety,
            desk: Mutex::new(desk),
            epoch: Instant::now(),
            own_pid: 4242,
            real_time: false,
            broken_hooks: false,
        }
    }

    /// The emergency stop's input hooks never start.
    pub fn with_broken_hooks(mut self) -> FakePlatform {
        self.broken_hooks = true;
        self
    }

    /// Sleep for real instead of advancing the virtual clock.
    pub fn with_real_time(mut self) -> FakePlatform {
        self.real_time = true;
        self
    }

    pub fn demo(safety: Arc<SafetyState>) -> FakePlatform {
        FakePlatform::new(safety, FakeDesktop::demo())
    }

    pub fn desk(&self) -> MutexGuard<'_, FakeDesktop> {
        self.desk.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn stale(h: ElementHandle) -> ToolError {
        ToolError::new(ErrorCode::StaleRef, format!("element {h} no longer exists"))
    }
}

impl Platform for FakePlatform {
    fn activate(&self) -> ToolResult<()> {
        self.safety.set_hooks_alive(!self.broken_hooks);
        Ok(())
    }

    fn own_pid(&self) -> u32 {
        self.own_pid
    }

    fn is_elevated(&self) -> bool {
        self.desk().elevated
    }

    fn desktop_state(&self) -> DesktopState {
        self.desk().desktop_state
    }

    fn displays(&self) -> ToolResult<Vec<Display>> {
        Ok(self.desk().displays.clone())
    }

    fn windows(&self) -> ToolResult<Vec<WindowInfo>> {
        Ok(self.desk().windows.iter().map(|w| w.info.clone()).collect())
    }

    fn window_at(&self, p: Point) -> ToolResult<Option<WindowId>> {
        Ok(self.desk().window_at(p).map(|w| w.info.id))
    }

    fn window_action(&self, id: WindowId, action: WindowAction) -> ToolResult<()> {
        let mut d = self.desk();
        d.window_actions.push((id, action));
        let i = d
            .windows
            .iter()
            .position(|w| w.info.id == id)
            .ok_or_else(|| ToolError::not_found("no such window"))?;
        match action {
            WindowAction::Focus | WindowAction::Restore => {
                d.windows[i].info.maximized = false;
                d.bring_to_front(id);
            }
            WindowAction::Minimize => {
                d.windows[i].info.minimized = true;
                d.windows[i].info.foreground = false;
                if let Some(next) = d.windows.iter().position(|w| !w.info.minimized) {
                    d.windows[next].info.foreground = true;
                }
            }
            WindowAction::Maximize => {
                let work = d.displays[0].work;
                d.windows[i].info.maximized = true;
                d.windows[i].info.rect = work;
                d.bring_to_front(id);
            }
            WindowAction::Close => {
                let was_fg = d.windows[i].info.foreground;
                d.windows.remove(i);
                if was_fg && let Some(w) = d.windows.iter_mut().find(|w| !w.info.minimized) {
                    w.info.foreground = true;
                }
            }
            WindowAction::Move(r) => d.windows[i].info.rect = r,
        }
        Ok(())
    }

    fn capture(&self, region: Rect) -> ToolResult<Image> {
        let d = self.desk();
        let mut img = Image::new(
            region.w.max(1) as u32,
            region.h.max(1) as u32,
            Rgb(0, 60, 120),
        );
        for w in d
            .windows
            .iter()
            .rev()
            .filter(|w| !w.info.minimized && !w.info.uncaptured)
        {
            img.fill_rect(w.info.rect.translate(-region.x, -region.y), w.color);
            w.tree.walk(&mut |n, _| {
                if n.state.password {
                    img.fill_rect(n.rect.translate(-region.x, -region.y), PASSWORD_COLOR);
                }
            });
        }
        Ok(img)
    }

    fn element_tree(&self, req: &TreeRequest) -> ToolResult<ElementNode> {
        let d = self.desk();
        let w = d
            .windows
            .iter()
            .find(|w| w.info.id == req.window)
            .ok_or_else(|| ToolError::not_found("no such window"))?;
        let mut t = w.tree.clone();
        let focused = d.focused;
        walk_mut(&mut t, &mut |n| n.state.focused = Some(n.handle) == focused);
        Ok(t)
    }

    fn element_refresh(&self, h: ElementHandle) -> ToolResult<ElementNode> {
        let d = self.desk();
        let mut n = d.node(h).map(shallow).ok_or_else(|| Self::stale(h))?;
        n.state.focused = d.focused == Some(h);
        Ok(n)
    }

    fn element_at(&self, p: Point) -> ToolResult<Option<ElementNode>> {
        let d = self.desk();
        Ok(d.window_at(p)
            .and_then(|w| deepest_at(&w.tree, p))
            .map(shallow))
    }

    fn focused_element(&self) -> ToolResult<Option<ElementNode>> {
        let d = self.desk();
        Ok(d.focused.and_then(|h| d.node(h)).map(|n| {
            let mut s = shallow(n);
            s.state.focused = true;
            s
        }))
    }

    fn element_action(&self, h: ElementHandle, action: &ElementAction) -> ToolResult<()> {
        let mut d = self.desk();
        d.element_actions.push((h, action.clone()));
        let window = d.node(h).map(|n| n.window).ok_or_else(|| Self::stale(h))?;
        match action {
            ElementAction::Focus => {
                d.focused = Some(h);
                d.bring_to_front(window);
            }
            ElementAction::SetValue(v) => {
                if let Some(n) = d.node_mut(h) {
                    n.value = Some(v.clone());
                }
            }
            ElementAction::Toggle => {
                if let Some(n) = d.node_mut(h) {
                    n.state.toggle = Some(match n.state.toggle {
                        Some(Toggle::On) => Toggle::Off,
                        _ => Toggle::On,
                    });
                }
            }
            ElementAction::Expand | ElementAction::Collapse => {
                let e = matches!(action, ElementAction::Expand);
                if let Some(n) = d.node_mut(h) {
                    n.state.expanded = Some(e);
                }
            }
            ElementAction::Select => {
                if let Some(n) = d.node_mut(h) {
                    n.state.selected = Some(true);
                }
            }
            ElementAction::Invoke | ElementAction::ScrollIntoView => {}
        }
        Ok(())
    }

    fn element_text(&self, h: ElementHandle, max_chars: usize) -> ToolResult<String> {
        let d = self.desk();
        let n = d.node(h).ok_or_else(|| Self::stale(h))?;
        let t = n.value.clone().unwrap_or_else(|| n.name.clone());
        Ok(t.chars().take(max_chars).collect())
    }

    fn password_fields(&self, window: WindowId) -> ToolResult<Vec<Rect>> {
        let d = self.desk();
        let mut out = vec![];
        if let Some(w) = d.windows.iter().find(|w| w.info.id == window) {
            w.tree.walk(&mut |n, _| {
                if n.state.password {
                    out.push(n.rect);
                }
            });
        }
        Ok(out)
    }

    fn send_input(&self, ev: &InputEvent) -> ToolResult<()> {
        let hook = {
            let mut d = self.desk();
            d.events.push(*ev);
            match *ev {
                InputEvent::MouseMove(p) => d.cursor = p,
                InputEvent::Wheel { at, .. } => d.cursor = at,
                InputEvent::MouseButton { button, down, at } => {
                    d.cursor = at;
                    if down && button == Button::Left {
                        // A click focuses what it lands on and raises its window.
                        let hit = d.window_at(at).map(|w| {
                            (
                                w.info.id,
                                deepest_at(&w.tree, at).map(|n| (n.handle, n.state.focusable)),
                            )
                        });
                        if let Some((id, node)) = hit {
                            d.bring_to_front(id);
                            if let Some((h, true)) = node {
                                d.focused = Some(h);
                            }
                        }
                    }
                }
                InputEvent::Unicode { unit, down: true } => {
                    d.typed.push(unit);
                    d.type_into_focused(unit);
                }
                InputEvent::Key { vk, down: true } if vk == keys::vk::RETURN => {
                    d.typed.push(b'\n' as u16)
                }
                InputEvent::Key { vk, down: true } if vk == keys::vk::TAB => {
                    d.typed.push(b'\t' as u16)
                }
                _ => {}
            }
            d.on_input.clone()
        };
        if let Some(h) = hook {
            h(ev, &self.safety);
        }
        Ok(())
    }

    fn cursor_pos(&self) -> ToolResult<Point> {
        Ok(self.desk().cursor)
    }

    fn clipboard_text(&self) -> ToolResult<Option<String>> {
        Ok(self.desk().clipboard.clone())
    }

    fn set_clipboard_text(&self, text: &str) -> ToolResult<()> {
        self.desk().clipboard = Some(text.to_string());
        Ok(())
    }

    fn launch(&self, req: &LaunchRequest) -> ToolResult<Launched> {
        let mut d = self.desk();
        d.launched.push(req.clone());
        let name = req.target.to_ascii_lowercase();
        if name == "notepad" || name.ends_with("notepad.exe") {
            let pid = d.next_pid;
            d.next_pid += 1;
            let r = Rect::new(200, 150, 700, 500);
            d.add_window(
                WindowInfo {
                    pid,
                    title: "Untitled - Notepad".into(),
                    class_name: "Notepad".into(),
                    process: "notepad.exe".into(),
                    rect: r,
                    foreground: true,
                    ..Default::default()
                },
                with_children(
                    el(Role::Window, "Untitled - Notepad", r),
                    vec![el(
                        Role::Document,
                        "Text Editor",
                        Rect::new(210, 220, 680, 400),
                    )],
                ),
                Rgb(250, 250, 250),
                true,
            );
            return Ok(Launched { pid: Some(pid) });
        }
        Ok(Launched { pid: None })
    }

    fn ocr(&self, _image: &Image) -> ToolResult<Vec<OcrLine>> {
        Ok(self.desk().ocr_lines.clone())
    }

    fn confirm(&self, req: &ConfirmRequest) -> Confirmed {
        let mut d = self.desk();
        d.confirms.push(req.clone());
        if d.cancel_while_asking
            && let Some(c) = &req.cancel
        {
            c.cancel();
        }
        Confirmed {
            answer: d.answers.pop_front().unwrap_or(ConfirmAnswer::Deny),
            ignored: std::mem::take(&mut d.ignored_presses),
        }
    }

    fn show_activity(&self, activity: &Activity) {
        self.desk().activity.push(activity.clone());
    }

    fn acquire_actor(&self, _client: &str) -> ToolResult<()> {
        if self.desk().busy {
            return Err(ToolError::new(
                ErrorCode::Busy,
                "another agent (pid 777) is controlling the desktop",
            ));
        }
        Ok(())
    }

    fn now(&self) -> Instant {
        if self.real_time {
            return Instant::now();
        }
        self.epoch + self.desk().clock
    }

    fn sleep(&self, d: Duration) {
        if self.real_time {
            std::thread::sleep(d);
            return;
        }
        self.desk().clock += d;
    }
}
