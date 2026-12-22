//! The boundary between the engine and the operating system. The Windows
//! backend implements [`Platform`]; [`crate::fake::FakePlatform`] implements
//! it for tests and demos. Methods report facts and carry out single steps;
//! every decision (policy, sequencing, safety checks between input events)
//! stays in the engine.

use crate::engine::CancelToken;
use crate::error::ToolResult;
use crate::geometry::{Display, Point, Rect};
use crate::image::Image;
use crate::keys::Vk;
use crate::safety::Button;
use crate::safety::NotTheUser;
use crate::tree::{ElementHandle, ElementNode};
use std::time::{Duration, Instant};

/// A top-level window (an HWND on Windows).
pub type WindowId = i64;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowInfo {
    pub id: WindowId,
    pub title: String,
    pub class_name: String,
    pub pid: u32,
    /// Executable file name, e.g. "notepad.exe" ("" when unknown).
    pub process: String,
    /// Visible frame in physical screen pixels.
    pub rect: Rect,
    pub minimized: bool,
    pub maximized: bool,
    pub foreground: bool,
    pub topmost: bool,
    /// Runs at a higher integrity level than Diving: Windows blocks input
    /// to it (UIPI).
    pub elevated: bool,
    /// An untitled tool window: a tooltip, a drop-down list, an overlay
    /// such as Diving's own pill. Agents are not shown popups as windows,
    /// but acting on one and capturing it follow the rules of its app.
    pub popup: bool,
    /// Left out of screen captures (display affinity): a screenshot shows
    /// what is behind it.
    pub uncaptured: bool,
}

/// One injected input event. Points are physical screen pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputEvent {
    MouseMove(Point),
    /// Press or release at a point (the move and the button are one event,
    /// so the user moving the mouse cannot redirect the click).
    MouseButton {
        button: Button,
        down: bool,
        at: Point,
    },
    /// Wheel at a point; 120 per notch, positive = up or right.
    Wheel {
        at: Point,
        delta: i32,
        horizontal: bool,
    },
    Key {
        vk: Vk,
        down: bool,
    },
    /// One UTF-16 code unit typed as text, independent of keyboard layout.
    Unicode {
        unit: u16,
        down: bool,
    },
}

impl InputEvent {
    pub fn is_down(&self) -> bool {
        match self {
            InputEvent::MouseButton { down, .. }
            | InputEvent::Key { down, .. }
            | InputEvent::Unicode { down, .. } => *down,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowAction {
    Focus,
    Minimize,
    Maximize,
    Restore,
    Close,
    /// New outer rectangle in physical screen pixels.
    Move(Rect),
}

/// UI Automation pattern actions.
#[derive(Clone, Debug, PartialEq)]
pub enum ElementAction {
    Invoke,
    Toggle,
    Select,
    Expand,
    Collapse,
    SetValue(String),
    Focus,
    ScrollIntoView,
}

impl ElementAction {
    pub fn name(&self) -> &'static str {
        match self {
            ElementAction::Invoke => "invoke",
            ElementAction::Toggle => "toggle",
            ElementAction::Select => "select",
            ElementAction::Expand => "expand",
            ElementAction::Collapse => "collapse",
            ElementAction::SetValue(_) => "set_value",
            ElementAction::Focus => "focus",
            ElementAction::ScrollIntoView => "scroll_into_view",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeRequest {
    pub window: WindowId,
    /// Stop reading after this many elements (huge trees are slow to read).
    pub max_nodes: usize,
    pub max_depth: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchRequest {
    /// Program name, path, document, folder, or URI.
    pub target: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launched {
    /// The started process, when the shell reports one (URIs and documents
    /// opened by an already-running app have none).
    pub pid: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OcrLine {
    pub text: String,
    /// In the pixels of the image that was recognised.
    pub rect: Rect,
}

/// What the input desktop currently is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopState {
    Normal,
    /// The workstation is locked.
    Locked,
    /// A secure desktop is showing (UAC prompt, Ctrl+Alt+Del screen).
    Secure,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmRequest {
    /// The agent's name as its client reports it.
    pub client: String,
    /// "click button "Send" in OUTLOOK.EXE"
    pub action: String,
    pub reasons: Vec<String>,
    pub timeout: Duration,
    /// The target on screen, to outline while asking.
    pub target: Option<Rect>,
    /// The call's cancellation: the question goes away when the client
    /// cancels the call (the answer is then ignored).
    pub cancel: Option<CancelToken>,
}

/// The user's answer, and the presses of a granting button (Allow) that
/// Diving ignored while asking because they were not the user's: a program
/// clicking Allow for itself, worth a line in the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confirmed {
    pub answer: ConfirmAnswer,
    pub ignored: Vec<NotTheUser>,
}

impl From<ConfirmAnswer> for Confirmed {
    fn from(answer: ConfirmAnswer) -> Confirmed {
        Confirmed {
            answer,
            ignored: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmAnswer {
    Allow,
    /// Allow this and identical actions until the agent disconnects.
    AllowForSession,
    Deny,
    TimedOut,
    /// Nobody can be asked (no interactive desktop, or the stop was pressed).
    Unavailable,
}

/// What the "agent is active" indicator shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Activity {
    /// About to act: show the action and outline the target.
    Acting {
        client: String,
        action: String,
        target: Option<Rect>,
    },
    Idle,
}

pub trait Platform: Send + Sync {
    /// Start what acting needs (input hooks, tray, indicator). Called before
    /// every tool call; cheap once done. Errors mean acting is unsafe.
    fn activate(&self) -> ToolResult<()> {
        Ok(())
    }

    fn own_pid(&self) -> u32 {
        std::process::id()
    }

    /// Whether Diving runs elevated (it can then send input to elevated windows).
    fn is_elevated(&self) -> bool {
        false
    }

    fn desktop_state(&self) -> DesktopState {
        DesktopState::Normal
    }

    fn displays(&self) -> ToolResult<Vec<Display>>;

    /// Visible top-level windows, topmost first, popups included: the
    /// engine decides what agents see, and needs every window to check
    /// actions and mask captures.
    fn windows(&self) -> ToolResult<Vec<WindowInfo>>;

    /// The top-level window at a screen point.
    fn window_at(&self, p: Point) -> ToolResult<Option<WindowId>>;

    fn window_action(&self, id: WindowId, action: WindowAction) -> ToolResult<()>;

    /// File names of the modules loaded in a process (empty when the
    /// process cannot be inspected).
    fn process_modules(&self, _pid: u32) -> Vec<String> {
        Vec::new()
    }

    /// Pixels of a screen rectangle (physical pixels; may span displays).
    fn capture(&self, region: Rect) -> ToolResult<Image>;

    /// The accessibility tree of a window.
    fn element_tree(&self, req: &TreeRequest) -> ToolResult<ElementNode>;

    /// Fresh facts (no children) for an element read earlier; `StaleRef`
    /// when it no longer exists.
    fn element_refresh(&self, handle: ElementHandle) -> ToolResult<ElementNode>;

    fn element_at(&self, p: Point) -> ToolResult<Option<ElementNode>>;

    fn focused_element(&self) -> ToolResult<Option<ElementNode>>;

    fn element_action(&self, handle: ElementHandle, action: &ElementAction) -> ToolResult<()>;

    /// The full text of an element (document text, value, or name).
    fn element_text(&self, handle: ElementHandle, max_chars: usize) -> ToolResult<String>;

    /// Screen rectangles of password fields in a window.
    fn password_fields(&self, window: WindowId) -> ToolResult<Vec<Rect>>;

    fn send_input(&self, event: &InputEvent) -> ToolResult<()>;

    fn cursor_pos(&self) -> ToolResult<Point>;

    fn clipboard_text(&self) -> ToolResult<Option<String>>;

    fn set_clipboard_text(&self, text: &str) -> ToolResult<()>;

    fn launch(&self, req: &LaunchRequest) -> ToolResult<Launched>;

    fn ocr(&self, image: &Image) -> ToolResult<Vec<OcrLine>>;

    /// Ask the user, blocking until they answer, the timeout passes, the
    /// stop is pressed or the call is cancelled.
    fn confirm(&self, req: &ConfirmRequest) -> Confirmed;

    /// Show what the agent is doing (indicator and target outline).
    fn show_activity(&self, _activity: &Activity) {}

    /// The process is about to end: close Diving's own windows (the
    /// indicator, the outline, the tray icon) now, so none is left behind
    /// even if something still holds the platform. Nothing starts again.
    fn close(&self) {}

    /// Take the right to send input. `Busy` while another agent process holds it.
    fn acquire_actor(&self, _client: &str) -> ToolResult<()> {
        Ok(())
    }

    fn now(&self) -> Instant {
        Instant::now()
    }

    fn sleep(&self, d: Duration) {
        std::thread::sleep(d)
    }
}
