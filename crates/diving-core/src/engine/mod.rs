//! The engine turns tool calls into policy-checked, logged, interruptible
//! steps on a [`Platform`]. One engine serves every agent connection of a
//! Diving process; calls are handled one at a time, each on behalf of its
//! [`Caller`].

mod act;
mod observe;
#[cfg(test)]
mod tests;

use crate::audit::{self, AuditLog, Record};
use crate::config::Config;
use crate::error::{ErrorCode, ToolError, ToolResult};
use crate::framework::{self, Framework};
use crate::geometry::{self, Display, ImageMap, Point, Rect};
use crate::image::{Format, Image};
use crate::keys::{Combo, Vk};
use crate::platform::{
    Activity, ConfirmAnswer, ConfirmRequest, Confirmed, DesktopState, InputEvent, Platform,
    TreeRequest, WindowId, WindowInfo,
};
use crate::policy::{AppFacts, Decision, ElementFacts, Grants, Intent, Policy};
use crate::refs::{RefTable, is_ref};
use crate::safety::{Held, SafetyState};
use crate::tools::{self, Call, Space, TargetArg};
use crate::tree::{self, ElementHandle, ElementNode, Role};
use serde_json::Value;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

/// Usage notes for agents (MCP server instructions, agent-loop system prompt).
pub const AGENT_GUIDE: &str = "\
Diving lets you see and operate this Windows desktop.
- Start with observe: it lists the foreground window's UI elements with refs (e12). Act on refs: they are more reliable than coordinates.
- Use screenshot when you need to see pixels; x/y coordinates refer to the latest screenshot's pixels.
- After acting, observe again or pass screenshot=true to see the result.
- Some actions ask the user to confirm. If the user declines, or the policy denies an action, do not retry it: ask the user.
- The user can stop you at any time (Esc twice). If a tool says you were stopped, stop and wait for the user.
- Never type passwords or other secrets unless the user gave them to you for that purpose.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedImage {
    pub mime: &'static str,
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// What a tool call returns to the agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolOutput {
    pub text: String,
    pub image: Option<EncodedImage>,
    pub is_error: bool,
}

impl ToolOutput {
    pub fn text(t: impl Into<String>) -> Self {
        ToolOutput {
            text: t.into(),
            image: None,
            is_error: false,
        }
    }

    pub fn error(e: &ToolError) -> Self {
        ToolOutput {
            text: e.to_string(),
            image: None,
            is_error: true,
        }
    }
}

/// Cancels the engine call it is passed to (see [`Engine::call_with`]).
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

/// Two tokens are equal when they are the same token (clones of one).
impl PartialEq for CancelToken {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for CancelToken {}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// What the engine remembers about an element ref.
#[derive(Clone, Debug)]
pub(crate) struct ElementRef {
    pub handle: ElementHandle,
    pub window: WindowId,
    pub role: Role,
    pub name: String,
    pub interactive: bool,
}

pub(crate) struct State {
    pub policy: Policy,
    pub elements: RefTable<ElementRef>,
    pub windows: RefTable<WindowId>,
    /// OCR lines: screen rectangles.
    pub texts: RefTable<Rect>,
    pub last_map: Option<ImageMap>,
    pub held: Held,
    pub frameworks: HashMap<u32, Framework>,
    pub caller: Caller,
    /// The running call's cancellation, if its caller can cancel it.
    pub cancel: Option<CancelToken>,
    /// The indicator shows an action that has not finished.
    pub acting: bool,
}

impl State {
    pub fn cfg(&self) -> &Config {
        self.policy.config()
    }
}

/// What the audit record says about one call.
#[derive(Default)]
pub(crate) struct Cx {
    pub decision: Option<&'static str>,
    pub reasons: Vec<String>,
    pub target: Option<String>,
    /// The call involved a password field: never log its text.
    pub secret: bool,
}

/// Where a pointer action lands.
pub(crate) struct Resolved {
    /// None when the element has no visible on-screen point.
    pub point: Option<Point>,
    pub element: Option<(String, ElementNode)>,
    pub window: Option<WindowInfo>,
    /// For messages: `button "Save" [e5]` or `(812, 344)`.
    pub label: String,
}

pub struct Engine {
    platform: Arc<dyn Platform>,
    safety: Arc<SafetyState>,
    audit: Arc<AuditLog>,
    /// Writes each stop and resume in the audit log
    /// ([`audit::stop_recorder`]); joined when the engine is dropped.
    stop_writer: Option<JoinHandle<()>>,
    state: Mutex<State>,
    /// Kept apart from `state` so that ending a connection never waits for
    /// a running call.
    grants: Mutex<Grants>,
}

/// Who makes a call: the agent's name as its client reports it (shown when
/// asking the user, in the indicator and in the log) and its connection to
/// this Diving process. "Allow for this session" answers belong to the
/// connection: another agent never inherits them, and they end with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caller {
    pub name: String,
    pub connection: u64,
}

impl Caller {
    /// `name` comes from the agent and is not trusted: control and
    /// direction-changing characters are replaced (they could fake lines or
    /// reorder text where the name is shown), and it is cut to 60 characters.
    pub fn new(name: &str, connection: u64) -> Caller {
        let name: String = crate::text::one_line(name).chars().take(60).collect();
        Caller {
            name: if name.is_empty() {
                "agent".into()
            } else {
                name
            },
            connection,
        }
    }
}

pub(crate) fn app_facts(w: &WindowInfo) -> AppFacts {
    AppFacts {
        process: w.process.clone(),
        pid: w.pid,
        elevated: w.elevated,
        window_class: w.class_name.clone(),
        window_title: w.title.clone(),
    }
}

/// The windows agents see as windows: popups (tooltips, drop-down lists,
/// Diving's own overlays) are left out. Checks and masking use them all.
pub(crate) fn listed(wins: Vec<WindowInfo>) -> Vec<WindowInfo> {
    wins.into_iter().filter(|w| !w.popup).collect()
}

pub(crate) fn element_facts(n: &ElementNode) -> ElementFacts {
    ElementFacts {
        role: n.role.name().to_string(),
        name: n.name.clone(),
        password: n.state.password,
    }
}

/// Screenshot size: at most `max_edge` on the long side and `max_mp`
/// megapixels, never upscaled.
pub(crate) fn screenshot_size(w: u32, h: u32, max_edge: u32, max_mp: f64) -> (u32, u32) {
    let (wf, hf) = (w.max(1) as f64, h.max(1) as f64);
    let s = (max_edge as f64 / wf.max(hf))
        .min((max_mp * 1e6 / (wf * hf)).sqrt())
        .min(1.0);
    (
        ((wf * s).floor() as u32).max(1),
        ((hf * s).floor() as u32).max(1),
    )
}

pub(crate) fn first_line(s: &str, max: usize) -> String {
    let l = s.lines().next().unwrap_or("");
    if l.chars().count() > max {
        let mut t: String = l.chars().take(max).collect();
        t.push('…');
        t
    } else {
        l.to_string()
    }
}

fn stopped_error(safety: &SafetyState) -> ToolError {
    let reason = safety.stop_reason();
    if reason.is_empty() {
        ToolError::stopped()
    } else {
        ToolError::new(
            ErrorCode::StoppedByUser,
            format!("The user stopped all agents ({reason})."),
        )
    }
}

/// The error for a ref this engine never gave out: not a UI change, but a
/// ref from another Diving process (such as an earlier `diving call`) or a
/// made-up one.
fn never_issued(r: &str, next: &str) -> ToolError {
    ToolError::new(
        ErrorCode::StaleRef,
        format!("{r} was never given out here: refs last only as long as the Diving process that printed them"),
    )
    .with_recovery(format!(
        "{next} (Each `diving call` is a new process: use window titles, or x and y with space=screen, across calls.)"
    ))
}

impl Drop for Engine {
    /// Write the last stops and resumes before the log closes.
    fn drop(&mut self) {
        if let Some(writer) = self.stop_writer.take() {
            self.safety.set_observer(None);
            let _ = writer.join();
        }
    }
}

impl Engine {
    pub fn new(
        platform: Arc<dyn Platform>,
        safety: Arc<SafetyState>,
        config: Config,
        audit: AuditLog,
    ) -> Engine {
        let own = platform.own_pid();
        let audit = Arc::new(audit);
        let stop_writer = audit::stop_recorder(audit.clone()).map(|r| {
            safety.set_observer(Some(r.observer));
            r.writer
        });
        Engine {
            platform,
            safety,
            audit,
            stop_writer,
            state: Mutex::new(State {
                policy: Policy::new(config, own),
                elements: RefTable::new('e', 20_000),
                windows: RefTable::new('w', 2_000),
                texts: RefTable::new('t', 2_000),
                last_map: None,
                held: Held::default(),
                frameworks: HashMap::new(),
                caller: Caller::new("agent", 0),
                cancel: None,
                acting: false,
            }),
            grants: Mutex::new(Grants::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The name of the one agent that [`Engine::call`] and
    /// [`Engine::call_with`] act for. Servers with several connections pass
    /// a [`Caller`] to [`Engine::call_as`] instead.
    /// Before the process ends, after the last call: close Diving's own
    /// windows ([`Platform::close`]).
    pub fn close(&self) {
        self.platform.close();
    }

    pub fn set_client(&self, name: &str) {
        let mut st = self.lock();
        st.caller = Caller::new(name, st.caller.connection);
        self.audit.set_client(&st.caller.name);
    }

    pub fn client(&self) -> String {
        self.lock().caller.name.clone()
    }

    /// Forget a connection's "allow for this session" answers: the agent
    /// disconnected. Does not wait for a running call.
    pub fn end_connection(&self, connection: u64) {
        self.grants
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .end(connection);
    }

    pub fn config(&self) -> Config {
        self.lock().cfg().clone()
    }

    pub fn safety(&self) -> &Arc<SafetyState> {
        &self.safety
    }

    pub fn audit(&self) -> &AuditLog {
        &self.audit
    }

    /// Run one tool call. Never panics on bad input: errors come back as
    /// outputs with `is_error` and a next step for the agent.
    pub fn call(&self, tool: &str, args: Value) -> ToolOutput {
        self.call_with(tool, args, &CancelToken::new())
    }

    /// Like [`Engine::call`], ending early with a `cancelled` error once
    /// `cancel` is triggered (the MCP client cancelled the request). Input
    /// stops between events and held keys and buttons are released, as for
    /// the emergency stop.
    pub fn call_with(&self, tool: &str, args: Value, cancel: &CancelToken) -> ToolOutput {
        let mut st = self.lock();
        self.locked_call(&mut st, tool, args, cancel)
    }

    /// Like [`Engine::call_with`], for `caller`. The caller is set under the
    /// same lock as the call, so each call is asked about, shown and logged
    /// under its own agent even when several agents call at once.
    pub fn call_as(
        &self,
        caller: &Caller,
        tool: &str,
        args: Value,
        cancel: &CancelToken,
    ) -> ToolOutput {
        let mut st = self.lock();
        st.caller = caller.clone();
        self.locked_call(&mut st, tool, args, cancel)
    }

    fn locked_call(
        &self,
        st: &mut State,
        tool: &str,
        args: Value,
        cancel: &CancelToken,
    ) -> ToolOutput {
        st.cancel = Some(cancel.clone());
        let out = self.audited(st, tool, args, 0);
        st.cancel = None;
        // An action that failed after it was shown must not stay on the
        // indicator.
        if std::mem::take(&mut st.acting) {
            self.platform.show_activity(&Activity::Idle);
        }
        out
    }

    /// Whether the running call must end now: the user pressed the stop, or
    /// the client cancelled the call.
    pub(crate) fn halted(&self, st: &State) -> Option<ToolError> {
        if self.safety.is_stopped() {
            return Some(stopped_error(&self.safety));
        }
        if st.cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
            return Some(
                ToolError::new(ErrorCode::Cancelled, "The client cancelled this call.")
                    .with_recovery("Observe before acting again: part of it may have run."),
            );
        }
        None
    }

    fn granted(&self, connection: u64, intent: &Intent) -> bool {
        self.grants
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .allows(connection, intent)
    }

    fn audited(&self, st: &mut State, tool: &str, args: Value, depth: u8) -> ToolOutput {
        let started = Instant::now();
        let mut cx = Cx::default();
        let logged = args.clone();
        let result = self.run(st, tool, args, &mut cx, depth);
        let (out, outcome) = match result {
            Ok(o) => (o, "ok".to_string()),
            Err(e) => (ToolOutput::error(&e), e.code.as_str().to_string()),
        };
        let redact = cx.secret || !st.cfg().privacy.log_typed_text;
        let mut logged = if redact {
            audit::redact_args(logged, &["text", "value"])
        } else {
            logged
        };
        if tool == "batch"
            && let Some(o) = logged.as_object_mut()
        {
            // Each step is logged on its own.
            o.remove("steps");
        }
        let seq = self.audit.next_seq();
        // Only actions that were let through change the screen.
        let screenshot = (st.cfg().privacy.record_screenshots
            && tool != "batch"
            && matches!(cx.decision, Some("allow" | "confirmed")))
        .then(|| self.record_screenshot(st, seq))
        .flatten();
        self.audit.write(&Record {
            ts: audit::rfc3339(SystemTime::now()),
            seq,
            session: self.audit.session().to_string(),
            client: st.caller.name.clone(),
            connection: st.caller.connection,
            tool: tool.to_string(),
            args: logged,
            decision: cx.decision.unwrap_or("none").to_string(),
            reasons: (!cx.reasons.is_empty()).then(|| cx.reasons.clone()),
            outcome,
            summary: first_line(&out.text, 300),
            duration_ms: started.elapsed().as_millis() as u64,
            target: cx.target.map(Value::String),
            screenshot,
        });
        out
    }

    /// `privacy.record_screenshots`: save the whole desktop, masked like any
    /// screenshot, after an action. Never changes the coordinate space the
    /// agent's x/y refer to, and never fails the call.
    fn record_screenshot(&self, st: &mut State, seq: u64) -> Option<String> {
        if !self.audit.is_enabled() || self.safety.is_stopped() {
            return None;
        }
        let (_, desk) = self.desktop().ok()?;
        let format = st.cfg().screenshot.format;
        let kept = st.last_map.take();
        let shot = self.capture_view(st, desk, Some(format), &[], &mut Vec::new());
        st.last_map = kept;
        self.audit
            .save_image(seq, format.extension(), &shot.ok()?.data)
            .ok()
    }

    fn run(
        &self,
        st: &mut State,
        tool: &str,
        args: Value,
        cx: &mut Cx,
        depth: u8,
    ) -> ToolResult<ToolOutput> {
        let call = tools::parse_call(tool, args)?;
        if let Call::Status(_) = call {
            return self.status(st);
        }
        if let Some(e) = self.halted(st) {
            return Err(e);
        }
        match self.platform.desktop_state() {
            DesktopState::Normal => {}
            DesktopState::Locked => {
                return Err(ToolError::new(
                    ErrorCode::SecureDesktop,
                    "The computer is locked.",
                ));
            }
            DesktopState::Secure => {
                return Err(ToolError::new(
                    ErrorCode::SecureDesktop,
                    "A secure screen (such as a UAC prompt) is showing.",
                ));
            }
        }
        let activated = self.platform.activate();
        if !call.is_read_only() {
            activated?;
        }
        match call {
            Call::Observe(a) => self.observe(st, a),
            Call::Screenshot(a) => self.screenshot(st, a),
            Call::Find(a) => self.find(st, a),
            Call::Read(a) => self.read(st, a, cx),
            Call::Windows(a) => self.list_windows(st, a),
            Call::Status(_) => self.status(st),
            Call::Wait(a) => self.wait(st, a),
            Call::Click(a) => self.click(st, a, cx),
            Call::Type(a) => self.type_text(st, a, cx),
            Call::Key(a) => self.key(st, a, cx),
            Call::Scroll(a) => self.scroll(st, a, cx),
            Call::Drag(a) => self.drag(st, a, cx),
            Call::MoveMouse(a) => self.move_mouse(st, a, cx),
            Call::Element(a) => self.element(st, a, cx),
            Call::Window(a) => self.window(st, a, cx),
            Call::Launch(a) => self.launch(st, a, cx),
            Call::Clipboard(a) => self.clipboard(st, a, cx),
            Call::Batch(a) => {
                if depth > 0 {
                    return Err(ToolError::invalid("a batch cannot contain another batch"));
                }
                self.batch(st, a)
            }
        }
    }

    // ------------------------------------------------------------ windows

    pub(crate) fn is_hidden(&self, st: &State, w: &WindowInfo) -> bool {
        st.policy.check_observe(&app_facts(w)).is_err()
    }

    pub(crate) fn window_ref(st: &mut State, w: &WindowInfo) -> String {
        st.windows.assign(&format!("{}:{}", w.id, w.pid), w.id)
    }

    /// `w2 "Untitled - Notepad" (notepad.exe)`; private apps show no title.
    pub(crate) fn window_label(&self, st: &mut State, w: &WindowInfo) -> String {
        let r = Self::window_ref(st, w);
        let program = if w.process.is_empty() {
            "unknown program"
        } else {
            w.process.as_str()
        };
        if self.is_hidden(st, w) {
            format!("{r} (private: {program})")
        } else {
            format!("{r} {} ({program})", tree::quote(&w.title, 80))
        }
    }

    /// A window by ref, title or program name; the foreground window by default.
    pub(crate) fn resolve_window(
        &self,
        st: &mut State,
        arg: Option<&str>,
    ) -> ToolResult<WindowInfo> {
        let wins = listed(self.platform.windows()?);
        let Some(a) = arg.map(str::trim).filter(|s| !s.is_empty()) else {
            return wins
                .iter()
                .find(|w| w.foreground)
                .or_else(|| wins.iter().find(|w| !w.minimized))
                .cloned()
                .ok_or_else(|| ToolError::not_found("no window is open"));
        };
        let r = tools::normalize_ref(a);
        if is_ref(&r, 'w') {
            let id = *st.windows.get(&r).ok_or_else(|| {
                if st.windows.issued(&r) {
                    ToolError::new(
                        ErrorCode::StaleRef,
                        format!("{r} is not a window ref from this session"),
                    )
                    .with_recovery("Call windows to list the open windows.")
                } else {
                    never_issued(&r, "Call windows to list the open windows.")
                }
            })?;
            return wins.into_iter().find(|w| w.id == id).ok_or_else(|| {
                ToolError::new(ErrorCode::StaleRef, format!("window {r} has been closed"))
                    .with_recovery("Call windows to list the open windows.")
            });
        }
        if is_ref(&r, 'e')
            && let Some(e) = st.elements.get(&r)
            && let Some(w) = wins.iter().find(|w| w.id == e.window)
        {
            return Ok(w.clone());
        }
        let needle = a.to_lowercase();
        let bare = |s: &str| s.trim_end_matches(".exe").to_string();
        wins.iter()
            .find(|w| w.title.to_lowercase() == needle)
            .or_else(|| {
                wins.iter()
                    .find(|w| w.title.to_lowercase().contains(&needle))
            })
            .or_else(|| {
                wins.iter()
                    .find(|w| bare(&w.process.to_lowercase()) == bare(&needle))
            })
            .or_else(|| {
                wins.iter()
                    .find(|w| w.process.to_lowercase().contains(&needle))
            })
            .cloned()
            .ok_or_else(|| {
                ToolError::not_found(format!("no open window matches \"{a}\""))
                    .with_recovery("Call windows to list the open windows and use a ref like w2.")
            })
    }

    pub(crate) fn framework_of(&self, st: &mut State, w: &WindowInfo) -> Framework {
        if let Some(f) = framework::from_window(&w.class_name, &w.process) {
            return f;
        }
        if let Some(f) = st.frameworks.get(&w.pid) {
            return *f;
        }
        let modules = self.platform.process_modules(w.pid);
        let f = framework::detect(&w.class_name, &w.process, &modules);
        st.frameworks.insert(w.pid, f);
        f
    }

    // ----------------------------------------------------------- elements

    pub(crate) fn element_ref(st: &mut State, n: &ElementNode) -> String {
        let key = if n.key.is_empty() {
            format!("h{}", n.handle)
        } else {
            n.key.clone()
        };
        st.elements.assign(
            &key,
            ElementRef {
                handle: n.handle,
                window: n.window,
                role: n.role,
                name: n.name.clone(),
                interactive: n.is_interactive(),
            },
        )
    }

    /// Fresh facts for an element ref.
    pub(crate) fn resolve_element(
        &self,
        st: &mut State,
        r: &str,
    ) -> ToolResult<(String, ElementNode)> {
        let r = tools::normalize_ref(r);
        if is_ref(&r, 'w') {
            return Err(ToolError::invalid(format!(
                "{r} is a window ref; this needs an element ref like e12"
            ))
            .with_recovery("Call observe on that window to get element refs."));
        }
        if is_ref(&r, 't') {
            return Err(ToolError::invalid(format!(
                "{r} is a line of recognised text, not an element"
            ))
            .with_recovery("Text refs work with click, move_mouse, scroll and drag."));
        }
        if !is_ref(&r, 'e') {
            return Err(ToolError::invalid(format!(
                "\"{r}\" is not a ref; element refs look like e12"
            ))
            .with_recovery("Use a ref printed by observe or find."));
        }
        let e = st.elements.get(&r).cloned().ok_or_else(|| {
            if st.elements.issued(&r) {
                ToolError::new(ErrorCode::StaleRef, format!("{r} is not a current ref"))
            } else {
                never_issued(&r, "Call observe or find, and use a ref it prints.")
            }
        })?;
        let node = self.platform.element_refresh(e.handle).map_err(|err| {
            if err.code == ErrorCode::StaleRef {
                ToolError::new(
                    ErrorCode::StaleRef,
                    format!(
                        "{r} ({} {}) no longer exists",
                        e.role.name(),
                        tree::quote(&e.name, 40)
                    ),
                )
            } else {
                err
            }
        })?;
        if let Some(entry) = st.elements.get_mut(&r) {
            entry.name = node.name.clone();
        }
        Ok((r, node))
    }

    /// The top-level window an element belongs to. When the element names
    /// no listed window, the guesses skip popups: a tooltip over the
    /// element is not where it lives.
    pub(crate) fn window_of(&self, node: &ElementNode, wins: &[WindowInfo]) -> Option<WindowInfo> {
        wins.iter()
            .find(|w| w.id == node.window)
            .cloned()
            .or_else(|| {
                let id = self.platform.window_at(node.rect.center()).ok().flatten()?;
                wins.iter()
                    .find(|w| w.id == id && w.pid == node.pid && !w.popup)
                    .cloned()
            })
            .or_else(|| wins.iter().find(|w| w.pid == node.pid && !w.popup).cloned())
    }

    pub(crate) fn element_label(r: &str, n: &ElementNode) -> String {
        if n.name.trim().is_empty() {
            format!("{} [{r}]", n.role.name())
        } else {
            format!("{} {} [{r}]", n.role.name(), tree::quote(&n.name, 60))
        }
    }

    // ------------------------------------------------------------ targets

    pub(crate) fn desktop(&self) -> ToolResult<(Vec<Display>, Rect)> {
        let d = self.platform.displays()?;
        let r = geometry::virtual_desktop(&d);
        Ok((d, r))
    }

    pub(crate) fn to_screen(&self, st: &State, x: f64, y: f64, space: Space) -> ToolResult<Point> {
        if !x.is_finite() || !y.is_finite() {
            return Err(ToolError::invalid("x and y must be numbers"));
        }
        match space {
            Space::Screen => {
                let (_, desk) = self.desktop()?;
                let p = Point::new(x.round() as i32, y.round() as i32);
                if !desk.contains(p) {
                    return Err(ToolError::invalid(format!(
                        "({}, {}) is outside the screen ({}x{} at {},{})",
                        p.x, p.y, desk.w, desk.h, desk.x, desk.y
                    )));
                }
                Ok(p)
            }
            Space::Image => {
                let map = st.last_map.ok_or_else(|| {
                    ToolError::invalid(
                        "x and y are pixels of the latest screenshot, and none has been taken yet",
                    )
                    .with_recovery(
                        "Take a screenshot first, or pass space=\"screen\" for physical screen pixels.",
                    )
                })?;
                map.to_screen(x, y).ok_or_else(|| {
                    ToolError::invalid(format!(
                        "({x}, {y}) is outside the latest screenshot, which is {}x{} pixels",
                        map.width, map.height
                    ))
                })
            }
        }
    }

    /// The point to click on an element: the middle of its visible part.
    pub(crate) fn clickable_point(
        &self,
        node: &ElementNode,
        window: Option<&WindowInfo>,
    ) -> ToolResult<Option<Point>> {
        if node.rect.is_empty() || node.state.offscreen {
            return Ok(None);
        }
        let (_, desk) = self.desktop()?;
        let mut r = node.rect.intersect(&desk);
        if let (Some(v), Some(w)) = (r, window) {
            r = v.intersect(&w.rect);
        }
        Ok(r.map(|v| v.center()))
    }

    fn point_target(
        &self,
        st: &mut State,
        p: Point,
        wins: &[WindowInfo],
        label: String,
    ) -> Resolved {
        let window = self
            .platform
            .window_at(p)
            .ok()
            .flatten()
            .and_then(|id| wins.iter().find(|w| w.id == id).cloned());
        let hidden = window.as_ref().is_some_and(|w| self.is_hidden(st, w));
        let element = if hidden {
            None
        } else {
            self.platform
                .element_at(p)
                .ok()
                .flatten()
                .map(|n| (Self::element_ref(st, &n), n))
        };
        let label = match &element {
            Some((r, n)) => format!("{label} on {}", Self::element_label(r, n)),
            None => label,
        };
        Resolved {
            point: Some(p),
            element,
            window,
            label,
        }
    }

    pub(crate) fn resolve_target(&self, st: &mut State, t: &TargetArg) -> ToolResult<Resolved> {
        let wins = self.platform.windows()?;
        if let Some(r) = t.reference.as_deref().filter(|s| !s.trim().is_empty()) {
            if t.x.is_some() || t.y.is_some() {
                return Err(ToolError::invalid("give either ref or x and y, not both"));
            }
            let r = tools::normalize_ref(r);
            if is_ref(&r, 't') {
                let rect = *st.texts.get(&r).ok_or_else(|| {
                    if st.texts.issued(&r) {
                        ToolError::new(
                            ErrorCode::StaleRef,
                            format!("{r} is not a current text ref"),
                        )
                        .with_recovery("Call read with ocr=true again for fresh text refs.")
                    } else {
                        never_issued(&r, "Call read with ocr=true for text refs.")
                    }
                })?;
                return Ok(self.point_target(st, rect.center(), &wins, format!("text {r}")));
            }
            let (r, node) = self.resolve_element(st, &r)?;
            let window = self.window_of(&node, &wins);
            let point = self.clickable_point(&node, window.as_ref())?;
            let label = Self::element_label(&r, &node);
            return Ok(Resolved {
                point,
                element: Some((r, node)),
                window,
                label,
            });
        }
        match (t.x, t.y) {
            (Some(x), Some(y)) => {
                let p = self.to_screen(st, x, y, t.space)?;
                Ok(self.point_target(st, p, &wins, format!("({}, {})", p.x, p.y)))
            }
            (None, None) => Err(ToolError::invalid("give a ref, or x and y")),
            _ => Err(ToolError::invalid("give both x and y")),
        }
    }

    /// Facts for the policy about a resolved target.
    pub(crate) fn intent_for(&self, kind: crate::policy::ActionKind, t: &Resolved) -> Intent {
        let mut i = Intent::new(kind);
        i.app = t.window.as_ref().map(app_facts);
        i.element = t.element.as_ref().map(|(_, n)| element_facts(n));
        i
    }

    // ------------------------------------------------------------- policy

    /// Ask the policy (and, if needed, the user). Ok(true) = go ahead,
    /// Ok(false) = dry run, describe only.
    pub(crate) fn gate(
        &self,
        st: &mut State,
        intent: &Intent,
        target: Option<Rect>,
        cx: &mut Cx,
    ) -> ToolResult<bool> {
        cx.target = Some(intent.describe());
        if intent.element.as_ref().is_some_and(|e| e.password) {
            cx.secret = true;
        }
        if let Some(app) = &intent.app
            && app.elevated
            && !self.platform.is_elevated()
        {
            cx.decision = Some("denied");
            return Err(ToolError::new(
                ErrorCode::TargetElevated,
                format!(
                    "{} runs as administrator; Windows blocks Diving from acting in it",
                    if app.process.is_empty() {
                        "The target app"
                    } else {
                        &app.process
                    }
                ),
            ));
        }
        if st.policy.over_rate() {
            cx.decision = Some("denied");
            return Err(ToolError::new(
                ErrorCode::RateLimited,
                format!(
                    "More than {} actions in the last minute (policy.max_actions_per_minute).",
                    st.cfg().policy.max_actions_per_minute
                ),
            ));
        }
        let dry = st.cfg().policy.dry_run;
        let decision = match st.policy.evaluate(intent) {
            Decision::Confirm(_) if self.granted(st.caller.connection, intent) => Decision::Allow,
            d => d,
        };
        match decision {
            Decision::Deny(reason) => {
                cx.decision = Some("denied");
                cx.reasons = vec![reason.clone()];
                return Err(ToolError::new(
                    ErrorCode::DeniedByPolicy,
                    format!("Not allowed: {reason}."),
                ));
            }
            Decision::Allow => cx.decision = Some("allow"),
            Decision::Confirm(reasons) => {
                cx.reasons = reasons.clone();
                if dry {
                    cx.decision = Some("dry_run");
                    return Ok(false);
                }
                let timeout = Duration::from_secs(st.cfg().policy.confirm_timeout_secs);
                let Confirmed { answer, ignored } = self.platform.confirm(&ConfirmRequest {
                    client: st.caller.name.clone(),
                    action: intent.describe(),
                    reasons,
                    timeout,
                    target,
                    cancel: st.cancel.clone(),
                });
                if !ignored.is_empty() {
                    let codes: Vec<&str> = ignored.iter().map(|w| w.code()).collect();
                    cx.reasons.push(format!(
                        "ignored while asking (not the user's input): {}",
                        codes.join(", ")
                    ));
                }
                // A stop or a cancel while asking outweighs the answer.
                if let Some(e) = self.halted(st) {
                    cx.decision = Some("declined");
                    return Err(e);
                }
                let declined = |cx: &mut Cx, msg: String| {
                    cx.decision = Some("declined");
                    Err(ToolError::new(ErrorCode::DeclinedByUser, msg))
                };
                match answer {
                    ConfirmAnswer::Allow => cx.decision = Some("confirmed"),
                    ConfirmAnswer::AllowForSession => {
                        self.grants
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .grant(st.caller.connection, intent);
                        cx.decision = Some("confirmed");
                    }
                    ConfirmAnswer::Deny => {
                        return declined(cx, format!("The user declined: {}.", intent.describe()));
                    }
                    ConfirmAnswer::TimedOut => {
                        return declined(
                            cx,
                            format!(
                                "The user did not answer within {} s, so \"{}\" was not done.",
                                timeout.as_secs(),
                                intent.describe()
                            ),
                        );
                    }
                    ConfirmAnswer::Unavailable => {
                        cx.decision = Some("declined");
                        return Err(ToolError::new(
                            ErrorCode::DeclinedByUser,
                            "This action needs the user's confirmation and Diving could not ask (no interactive desktop).",
                        )
                        .with_recovery(
                            "Ask the user in your conversation; they can allow it in Diving's settings.",
                        ));
                    }
                }
            }
        }
        if dry {
            cx.decision = Some("dry_run");
            return Ok(false);
        }
        st.policy.note_action(Instant::now());
        Ok(true)
    }

    pub(crate) fn dry_run_output(what: &str) -> ToolResult<ToolOutput> {
        Ok(ToolOutput::text(format!(
            "[dry run] Would {what}. Nothing was done (dry_run is on in Diving's settings)."
        )))
    }

    /// Show the action on the indicator and outline the target first.
    pub(crate) fn announce(&self, st: &mut State, action: &str, target: Option<Rect>) {
        st.acting = true;
        self.platform.show_activity(&Activity::Acting {
            client: st.caller.name.clone(),
            action: action.to_string(),
            target,
        });
        let ms = st.cfg().ui.highlight_ms;
        if target.is_some() && ms > 0 && st.cfg().ui.show_overlay {
            self.platform.sleep(Duration::from_millis(ms));
        }
    }

    // -------------------------------------------------------------- input

    /// Checks before real input: the stop is armed, the user is idle, and
    /// this agent holds the input lease. Returns the user-input counter to
    /// compare against while sending.
    pub(crate) fn begin_input(&self, st: &State) -> ToolResult<u64> {
        if !st.cfg().policy.allow_input {
            return Err(ToolError::new(
                ErrorCode::DeniedByPolicy,
                "Real mouse and keyboard input is turned off in Diving's settings (policy.allow_input).",
            )
            .with_recovery(
                "Use the element tool (invoke, set_value, toggle, …) or type with method=value instead.",
            ));
        }
        if !self.safety.hooks_alive() {
            return Err(ToolError::platform(
                "Diving's emergency stop (Esc twice) is not armed, so it will not move the mouse or type.",
            )
            .with_recovery(
                "Ask the user to run `diving doctor`. Element actions (the element tool, type with method=value) still work.",
            ));
        }
        let cfg = st.cfg();
        if cfg.stop.pause_on_user_input {
            let need = Duration::from_millis(cfg.stop.user_idle_ms);
            let give_up = Duration::from_millis(cfg.input.idle_wait_ms);
            let start = self.platform.now();
            loop {
                match self.safety.user_idle() {
                    Some(idle) if idle < need => {
                        if self.platform.now().duration_since(start) >= give_up {
                            return Err(ToolError::new(
                                ErrorCode::UserActive,
                                "The user is using the mouse or keyboard.",
                            ));
                        }
                        self.platform.sleep(Duration::from_millis(100));
                        if let Some(e) = self.halted(st) {
                            return Err(e);
                        }
                    }
                    _ => break,
                }
            }
        }
        self.platform.acquire_actor(&st.caller.name)?;
        Ok(self.safety.user_input_count())
    }

    fn check_interrupt(&self, st: &mut State, baseline: u64) -> ToolResult<()> {
        if let Some(e) = self.halted(st) {
            self.release_held(st);
            return Err(e);
        }
        if st.cfg().stop.pause_on_user_input && self.safety.user_input_count() != baseline {
            self.release_held(st);
            return Err(ToolError::new(
                ErrorCode::UserActive,
                "The user took over the mouse or keyboard, so the agent's input stopped part-way.",
            )
            .with_recovery(
                "Wait until the user is done, observe again, and retry only if still needed.",
            ));
        }
        Ok(())
    }

    /// Send one event, after checking for a stop or a user takeover.
    pub(crate) fn send(&self, st: &mut State, baseline: u64, ev: InputEvent) -> ToolResult<()> {
        self.check_interrupt(st, baseline)?;
        if let Err(e) = self.platform.send_input(&ev) {
            self.release_held(st);
            return Err(e);
        }
        match ev {
            InputEvent::Key { vk, down: true } => st.held.press_key(vk),
            InputEvent::Key { vk, down: false } => st.held.release_key(vk),
            InputEvent::MouseButton {
                button, down: true, ..
            } => st.held.press_button(button),
            InputEvent::MouseButton {
                button,
                down: false,
                ..
            } => st.held.release_button(button),
            _ => {}
        }
        Ok(())
    }

    /// Let go of every key and button the agent holds.
    pub(crate) fn release_held(&self, st: &mut State) {
        if st.held.is_empty() {
            return;
        }
        let (keys, buttons) = st.held.take_all();
        let at = self.platform.cursor_pos().unwrap_or_default();
        for b in buttons {
            let _ = self.platform.send_input(&InputEvent::MouseButton {
                button: b,
                down: false,
                at,
            });
        }
        for k in keys {
            let _ = self
                .platform
                .send_input(&InputEvent::Key { vk: k, down: false });
        }
    }

    pub(crate) fn tap(&self, st: &mut State, baseline: u64, vk: Vk) -> ToolResult<()> {
        self.send(st, baseline, InputEvent::Key { vk, down: true })?;
        self.send(st, baseline, InputEvent::Key { vk, down: false })
    }

    pub(crate) fn press_combo(&self, st: &mut State, baseline: u64, c: &Combo) -> ToolResult<()> {
        for m in &c.modifiers {
            self.send(st, baseline, InputEvent::Key { vk: *m, down: true })?;
        }
        self.tap(st, baseline, c.key)?;
        for m in c.modifiers.iter().rev() {
            self.send(
                st,
                baseline,
                InputEvent::Key {
                    vk: *m,
                    down: false,
                },
            )?;
        }
        Ok(())
    }

    /// Type text as Unicode characters, Enter for line breaks, Tab for tabs.
    /// Returns the number of characters typed.
    pub(crate) fn send_text(&self, st: &mut State, baseline: u64, text: &str) -> ToolResult<usize> {
        let delay = Duration::from_millis(st.cfg().input.type_delay_ms);
        let mut typed = 0;
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\r' if chars.peek() == Some(&'\n') => continue,
                '\r' | '\n' => self.tap(st, baseline, crate::keys::vk::RETURN)?,
                '\t' => self.tap(st, baseline, crate::keys::vk::TAB)?,
                _ => {
                    let mut buf = [0u16; 2];
                    for unit in c.encode_utf16(&mut buf).iter() {
                        self.check_interrupt(st, baseline)?;
                        // Down and up go together: nothing is left held.
                        self.platform.send_input(&InputEvent::Unicode {
                            unit: *unit,
                            down: true,
                        })?;
                        self.platform.send_input(&InputEvent::Unicode {
                            unit: *unit,
                            down: false,
                        })?;
                    }
                }
            }
            typed += 1;
            if !delay.is_zero() {
                self.platform.sleep(delay);
            }
        }
        Ok(typed)
    }

    // -------------------------------------------------------- screenshots

    /// The display that shows most of a rectangle (else the primary one).
    pub(crate) fn display_for(displays: &[Display], r: &Rect) -> Option<Display> {
        displays
            .iter()
            .max_by_key(|d| d.rect.intersect(r).map(|i| i.area()).unwrap_or(0))
            .filter(|d| d.rect.intersects(r))
            .or_else(|| displays.iter().find(|d| d.primary))
            .or_else(|| displays.first())
            .cloned()
    }

    /// Black out private apps and (in the foreground window) password fields.
    fn mask_private(
        &self,
        st: &State,
        img: &mut Image,
        region: Rect,
        wins: &[WindowInfo],
        notes: &mut Vec<String>,
    ) {
        let mut above: Vec<Rect> = Vec::new();
        let mut hidden: Vec<String> = Vec::new();
        for w in wins.iter().filter(|w| !w.minimized && !w.uncaptured) {
            if self.is_hidden(st, w) {
                let mut any = false;
                for part in geometry::subtract_all(w.rect, &above) {
                    if let Some(p) = part.intersect(&region) {
                        img.mask_rect(p.translate(-region.x, -region.y));
                        any = true;
                    }
                }
                let name = if w.process.is_empty() {
                    "an app"
                } else {
                    &w.process
                };
                if any && !hidden.iter().any(|h| h == name) {
                    hidden.push(name.to_string());
                }
            }
            above.push(w.rect);
        }
        if !hidden.is_empty() {
            notes.push(format!("blacked out private apps: {}", hidden.join(", ")));
        }
        if !st.cfg().privacy.mask_passwords {
            return;
        }
        let mut above: Vec<Rect> = Vec::new();
        for w in wins.iter().filter(|w| !w.minimized && !w.uncaptured) {
            if w.foreground {
                if !w.rect.intersects(&region) || self.is_hidden(st, w) {
                    break;
                }
                match self.platform.password_fields(w.id) {
                    Ok(fields) => {
                        let mut n = 0;
                        for f in fields {
                            for part in geometry::subtract_all(f, &above) {
                                if let Some(p) = part.intersect(&region) {
                                    img.mask_rect(p.translate(-region.x, -region.y));
                                    n += 1;
                                }
                            }
                        }
                        if n > 0 {
                            notes.push("blacked out password fields".into());
                        }
                    }
                    Err(_) => notes
                        .push("could not check the foreground window for password fields".into()),
                }
                break;
            }
            above.push(w.rect);
        }
    }

    /// Capture, mask, scale and (optionally) label a screen region. Sets the
    /// coordinate space for x/y arguments.
    pub(crate) fn capture_view(
        &self,
        st: &mut State,
        region: Rect,
        format: Option<Format>,
        marks: &[(String, Rect)],
        notes: &mut Vec<String>,
    ) -> ToolResult<EncodedImage> {
        let (_, desk) = self.desktop()?;
        let region = region
            .intersect(&desk)
            .ok_or_else(|| ToolError::invalid("that area is outside the screen"))?;
        let mut img = self.platform.capture(region)?;
        if img.width != region.w as u32 || img.height != region.h as u32 {
            return Err(ToolError::platform(format!(
                "the capture returned {}x{} pixels for a {}x{} area",
                img.width, img.height, region.w, region.h
            )));
        }
        let wins = self.platform.windows()?;
        self.mask_private(st, &mut img, region, &wins, notes);
        let cfg = &st.cfg().screenshot;
        let (w, h) = screenshot_size(img.width, img.height, cfg.max_edge, cfg.max_megapixels);
        if (w, h) != (img.width, img.height) {
            img = img.resize_area(w, h);
        }
        let map = ImageMap {
            region,
            width: w,
            height: h,
        };
        if !marks.is_empty() {
            let labels: Vec<(String, Rect)> = marks
                .iter()
                .filter_map(|(r, rect)| map.rect_to_image(rect).map(|ir| (r.clone(), ir)))
                .collect();
            img.annotate(&labels);
        }
        let format = format.unwrap_or(cfg.format);
        let data = img
            .encode(format, cfg.jpeg_quality)
            .map_err(|e| ToolError::platform(format!("cannot encode the screenshot: {e}")))?;
        st.last_map = Some(map);
        Ok(EncodedImage {
            mime: format.mime(),
            data,
            width: w,
            height: h,
        })
    }

    /// A sentence describing a capture for the agent.
    pub(crate) fn describe_capture(
        img: &EncodedImage,
        region: Rect,
        what: &str,
        notes: &[String],
    ) -> String {
        let mut s = format!(
            "Screenshot of {what}: {}x{} screen pixels at ({}, {}), shown as a {}x{} image. x/y for click and other tools are pixels of this image.",
            region.w, region.h, region.x, region.y, img.width, img.height
        );
        if !notes.is_empty() {
            let _ = write!(s, " Note: {}.", notes.join("; "));
        }
        s
    }

    /// Finish an action: let the UI settle, clear the indicator, and report
    /// where focus is now (plus a screenshot if asked).
    pub(crate) fn finish(
        &self,
        st: &mut State,
        mut text: String,
        shot: bool,
    ) -> ToolResult<ToolOutput> {
        let settle = Duration::from_millis(st.cfg().input.settle_ms);
        if !settle.is_zero() {
            self.platform.sleep(settle);
        }
        st.acting = false;
        self.platform.show_activity(&Activity::Idle);
        if let Ok(wins) = self.platform.windows()
            && let Some(fg) = wins.iter().find(|w| w.foreground)
        {
            let label = self.window_label(st, fg);
            let _ = write!(text, "\nForeground: {label}.");
            let private_pids: Vec<u32> = wins
                .iter()
                .filter(|w| self.is_hidden(st, w))
                .map(|w| w.pid)
                .collect();
            if !self.is_hidden(st, fg)
                && let Ok(Some(f)) = self.platform.focused_element()
                && !private_pids.contains(&f.pid)
                && f.pid != self.platform.own_pid()
            {
                let r = Self::element_ref(st, &f);
                let _ = write!(text, " Focus: {}.", Self::element_label(&r, &f));
            }
        }
        let mut out = ToolOutput::text(text);
        if shot {
            let region = match st.last_map {
                Some(m) => m.region,
                None => self.default_region(st)?.0,
            };
            let mut notes = Vec::new();
            let img = self.capture_view(st, region, None, &[], &mut notes)?;
            let _ = write!(
                out.text,
                "\n{}",
                Self::describe_capture(&img, region, "the same area", &notes)
            );
            out.image = Some(img);
        }
        Ok(out)
    }

    /// The display with the foreground window, and its description.
    pub(crate) fn default_region(&self, st: &mut State) -> ToolResult<(Rect, String)> {
        let (displays, _) = self.desktop()?;
        let fg = self.resolve_window(st, None).ok();
        let d = match &fg {
            Some(w) => Self::display_for(&displays, &w.rect),
            None => displays.iter().find(|d| d.primary).cloned(),
        }
        .ok_or_else(|| ToolError::platform("no display found"))?;
        Ok((d.rect, format!("display {}", d.index)))
    }

    pub(crate) fn tree_of(&self, w: &WindowInfo, max_nodes: usize) -> ToolResult<ElementNode> {
        self.platform.element_tree(&TreeRequest {
            window: w.id,
            max_nodes,
            max_depth: 64,
        })
    }
}
