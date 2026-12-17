//! The tools agents call: names, descriptions, JSON Schemas, and typed
//! arguments. One table serves MCP, the built-in agent loop and the CLI, and
//! a test keeps each schema and its argument type in agreement.

use crate::error::{ToolError, ToolResult};
use crate::tree::OutlineMode;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

#[derive(Clone, Debug)]
pub struct ToolDef {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    /// JSON Schema of the arguments (an object).
    pub schema: Value,
    pub read_only: bool,
    /// May change or delete something the user cares about.
    pub destructive: bool,
    /// Reaches beyond the desktop (starts programs, opens URLs).
    pub open_world: bool,
}

fn string(d: &str) -> Value {
    json!({"type": "string", "description": d})
}
fn number(d: &str) -> Value {
    json!({"type": "number", "description": d})
}
fn integer(d: &str, min: i64, max: i64) -> Value {
    json!({"type": "integer", "description": d, "minimum": min, "maximum": max})
}
fn boolean(d: &str) -> Value {
    json!({"type": "boolean", "description": d})
}
fn one_of(d: &str, values: &[&str]) -> Value {
    json!({"type": "string", "enum": values, "description": d})
}
fn array(d: &str, items: Value) -> Value {
    json!({"type": "array", "items": items, "description": d})
}
fn object(props: Vec<(&str, Value)>, required: &[&str]) -> Value {
    let mut p = Map::new();
    for (k, v) in props {
        p.insert(k.to_string(), v);
    }
    json!({"type": "object", "properties": p, "required": required, "additionalProperties": false})
}

fn region(d: &str) -> Value {
    let mut o = object(
        vec![
            ("x", integer("Left edge, screen pixels.", -100_000, 100_000)),
            ("y", integer("Top edge, screen pixels.", -100_000, 100_000)),
            ("width", integer("Width in pixels.", 1, 100_000)),
            ("height", integer("Height in pixels.", 1, 100_000)),
        ],
        &["x", "y", "width", "height"],
    );
    o["description"] = Value::String(d.into());
    o
}

const REF: &str = "Element ref from observe or find (like e12), or a text ref from read with ocr (like t3). Preferred over coordinates.";
const X: &str = "Horizontal position in the pixels of the latest screenshot (or of the screen with space=screen).";
const Y: &str = "Vertical position, like x.";
const SPACE: &str = "What x and y measure: image = the latest screenshot (default), screen = physical screen pixels.";
const WINDOW: &str = "Window ref (like w2) or part of a window title or program name. Default: the foreground window.";
const AFTER: &str = "Attach a screenshot taken after the action.";

fn target_props() -> Vec<(&'static str, Value)> {
    vec![
        ("ref", string(REF)),
        ("x", number(X)),
        ("y", number(Y)),
        ("space", one_of(SPACE, &["image", "screen"])),
    ]
}

fn with(
    mut base: Vec<(&'static str, Value)>,
    more: Vec<(&'static str, Value)>,
) -> Vec<(&'static str, Value)> {
    base.extend(more);
    base
}

fn query_props() -> Vec<(&'static str, Value)> {
    vec![
        (
            "name",
            string(
                "Part of the element's name (case-insensitive), or the whole name with exact=true.",
            ),
        ),
        (
            "role",
            string(
                "Role as the outline prints it: button, edit, link, checkbox, menuitem, tab, listitem, text, …",
            ),
        ),
        ("text", string("Text in the element's name or value.")),
        ("automation_id", string("UI Automation id (exact).")),
    ]
}

pub fn definitions() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "observe",
            title: "Observe a window",
            description: "Read a window's UI (default: the foreground window) as an outline of elements, each with a ref like e12 that other tools accept, and list the other open windows. Start here: refs are more reliable than coordinates. Add screenshot=true for an image, marks=true to label elements on it.",
            schema: object(
                vec![
                    ("window", string(WINDOW)),
                    (
                        "mode",
                        one_of(
                            "full = controls and text (default); interactive = controls only, shorter.",
                            &["full", "interactive"],
                        ),
                    ),
                    (
                        "max_elements",
                        integer("Most elements to list (default 300).", 1, 5000),
                    ),
                    (
                        "screenshot",
                        boolean("Also attach a screenshot of the window."),
                    ),
                    (
                        "marks",
                        boolean("Label the screenshot with element refs (implies screenshot)."),
                    ),
                    (
                        "bounds",
                        boolean(
                            "Print each element's rectangle (in screenshot pixels when one is attached).",
                        ),
                    ),
                    (
                        "include_offscreen",
                        boolean("Include elements scrolled out of view."),
                    ),
                ],
                &[],
            ),
            read_only: true,
            destructive: false,
            open_world: false,
        },
        ToolDef {
            name: "screenshot",
            title: "Take a screenshot",
            description: "Capture the display with the foreground window (default), one window, one display, or a region. Coordinates for click, scroll, drag and move_mouse are pixels of the latest screenshot. Password fields and private apps are blacked out.",
            schema: object(
                vec![
                    (
                        "window",
                        string("Window ref (like w2) or part of a title or program name."),
                    ),
                    (
                        "display",
                        integer("Display number from windows (1 = first).", 1, 16),
                    ),
                    ("region", region("Screen rectangle to capture.")),
                    (
                        "marks",
                        boolean("Label interactive elements with their refs."),
                    ),
                    (
                        "format",
                        one_of(
                            "Image format (default from settings, png).",
                            &["png", "jpeg"],
                        ),
                    ),
                ],
                &[],
            ),
            read_only: true,
            destructive: false,
            open_world: false,
        },
        ToolDef {
            name: "find",
            title: "Find elements",
            description: "Search UI elements by name, role, text or automation id in a window (default: foreground; all_windows=true for every window). Returns refs. Smaller and faster than observe when you know what you want.",
            schema: object(
                with(
                    query_props(),
                    vec![
                        ("class_name", string("Window class name (exact).")),
                        ("exact", boolean("Match the whole name exactly.")),
                        ("window", string(WINDOW)),
                        ("all_windows", boolean("Search every window.")),
                        ("limit", integer("Most results (default 20).", 1, 500)),
                        (
                            "include_offscreen",
                            boolean("Include elements scrolled out of view."),
                        ),
                    ],
                ),
                &[],
            ),
            read_only: true,
            destructive: false,
            open_world: false,
        },
        ToolDef {
            name: "read",
            title: "Read text",
            description: "Read text: an element's full text or value (ref), all text of a window, or text recognised from pixels (ocr=true) of a window, region or element when the UI exposes none. OCR lines come with refs like t3 that click accepts.",
            schema: object(
                vec![
                    ("ref", string("Element ref (like e12).")),
                    ("window", string(WINDOW)),
                    (
                        "ocr",
                        boolean("Recognise text in the pixels instead of reading the UI."),
                    ),
                    ("region", region("Screen rectangle for ocr.")),
                    (
                        "max_chars",
                        integer("Most characters to return (default 20000).", 1, 1_000_000),
                    ),
                ],
                &[],
            ),
            read_only: true,
            destructive: false,
            open_world: false,
        },
        ToolDef {
            name: "windows",
            title: "List windows",
            description: "List open windows with refs (w1, w2, …), program, size, position and state, and the displays.",
            schema: object(
                vec![(
                    "filter",
                    string("Only windows whose title or program contains this."),
                )],
                &[],
            ),
            read_only: true,
            destructive: false,
            open_world: false,
        },
        ToolDef {
            name: "status",
            title: "Diving status",
            description: "Diving's state: permission profile, whether the user stopped agents, emergency-stop readiness, and where the audit log is. Call it when an action is refused or stopped.",
            schema: object(vec![], &[]),
            read_only: true,
            destructive: false,
            open_world: false,
        },
        ToolDef {
            name: "wait",
            title: "Wait",
            description: "Wait some seconds, or until an element appears (until=element) or disappears (gone), a window appears (window), or the screen changes (change) or stops changing (idle). Use after actions that take time.",
            schema: object(
                with(
                    vec![
                        ("seconds", number("Plain wait, 0.1 to 30 seconds.")),
                        (
                            "until",
                            one_of(
                                "Condition to wait for.",
                                &["element", "gone", "window", "change", "idle"],
                            ),
                        ),
                    ],
                    with(
                        query_props(),
                        vec![
                            (
                                "window",
                                string(
                                    "For element/gone: the window to search (default foreground). For until=window: part of the title or program name.",
                                ),
                            ),
                            (
                                "timeout",
                                number("Give up after this many seconds (default 10, at most 60)."),
                            ),
                        ],
                    ),
                ),
                &[],
            ),
            read_only: true,
            destructive: false,
            open_world: false,
        },
        ToolDef {
            name: "click",
            title: "Click",
            description: "Click an element (ref, preferred) or a point (x, y). Real mouse input. button: left (default), right or middle; count=2 double-clicks. method=auto falls back to UI Automation when the element is covered by another window.",
            schema: object(
                with(
                    target_props(),
                    vec![
                        (
                            "button",
                            one_of("Mouse button (default left).", &["left", "right", "middle"]),
                        ),
                        (
                            "count",
                            integer(
                                "Clicks: 1 (default), 2 = double-click, 3 = triple-click.",
                                1,
                                3,
                            ),
                        ),
                        (
                            "modifiers",
                            array(
                                "Keys held during the click.",
                                one_of("A modifier key.", &["ctrl", "shift", "alt", "win"]),
                            ),
                        ),
                        (
                            "method",
                            one_of(
                                "auto (default), mouse, or invoke (UI Automation, pointer does not move; ref only).",
                                &["auto", "mouse", "invoke"],
                            ),
                        ),
                        ("screenshot", boolean(AFTER)),
                    ],
                ),
                &[],
            ),
            read_only: false,
            destructive: true,
            open_world: false,
        },
        ToolDef {
            name: "type",
            title: "Type text",
            description: "Type text into the focused control, or into ref after focusing it. replace=true clears the field first; submit=true presses Enter after. Line breaks press Enter. method=value sets the text through UI Automation without typing; method=paste pastes it (the clipboard is restored).",
            schema: object(
                vec![
                    ("text", string("Text to type.")),
                    (
                        "ref",
                        string("Element to type into (default: whatever has keyboard focus)."),
                    ),
                    (
                        "replace",
                        boolean("Select all existing text first, so the text replaces it."),
                    ),
                    ("submit", boolean("Press Enter after typing.")),
                    (
                        "method",
                        one_of(
                            "keys (default), value, or paste.",
                            &["keys", "value", "paste"],
                        ),
                    ),
                    ("screenshot", boolean(AFTER)),
                ],
                &["text"],
            ),
            read_only: false,
            destructive: true,
            open_world: false,
        },
        ToolDef {
            name: "key",
            title: "Press keys",
            description: "Press a key or shortcut (\"enter\", \"ctrl+s\", \"alt+f4\") or a sequence (\"ctrl+a, delete\"). Goes to the focused window, or to ref or window after focusing it.",
            schema: object(
                vec![
                    (
                        "keys",
                        string("Keys joined by +, sequences separated by commas."),
                    ),
                    ("ref", string("Element to focus first.")),
                    (
                        "window",
                        string("Window to focus first (ref like w2, or title)."),
                    ),
                    (
                        "repeat",
                        integer(
                            "Press the whole sequence this many times (default 1).",
                            1,
                            50,
                        ),
                    ),
                    ("screenshot", boolean(AFTER)),
                ],
                &["keys"],
            ),
            read_only: false,
            destructive: true,
            open_world: false,
        },
        ToolDef {
            name: "scroll",
            title: "Scroll",
            description: "Scroll with the mouse wheel over an element (ref) or a point (x, y); default over the foreground window. amount is wheel notches (default 3).",
            schema: object(
                with(
                    target_props(),
                    vec![
                        (
                            "direction",
                            one_of("Which way to scroll.", &["up", "down", "left", "right"]),
                        ),
                        ("amount", integer("Wheel notches (default 3).", 1, 50)),
                        ("screenshot", boolean(AFTER)),
                    ],
                ),
                &["direction"],
            ),
            read_only: false,
            destructive: false,
            open_world: false,
        },
        ToolDef {
            name: "drag",
            title: "Drag",
            description: "Drag with the mouse from an element or point to another (left button unless set).",
            schema: object(
                vec![
                    ("from_ref", string("Start element ref.")),
                    (
                        "from_x",
                        number("Start x (latest screenshot pixels, or screen with space=screen)."),
                    ),
                    ("from_y", number("Start y.")),
                    ("to_ref", string("End element ref.")),
                    ("to_x", number("End x.")),
                    ("to_y", number("End y.")),
                    ("space", one_of(SPACE, &["image", "screen"])),
                    (
                        "button",
                        one_of("Mouse button (default left).", &["left", "right", "middle"]),
                    ),
                    ("screenshot", boolean(AFTER)),
                ],
                &[],
            ),
            read_only: false,
            destructive: true,
            open_world: false,
        },
        ToolDef {
            name: "move_mouse",
            title: "Move the pointer",
            description: "Move the pointer to an element or point without clicking (hover, e.g. for tooltips or menus that open on hover).",
            schema: object(
                with(target_props(), vec![("screenshot", boolean(AFTER))]),
                &[],
            ),
            read_only: false,
            destructive: false,
            open_world: false,
        },
        ToolDef {
            name: "element",
            title: "Element action",
            description: "Act on an element through UI Automation without moving the pointer: invoke (press), toggle, select, expand, collapse, set_value, focus, scroll_into_view. Works on windows in the background; use when a click is unreliable.",
            schema: object(
                vec![
                    ("ref", string("Element ref (like e12).")),
                    (
                        "action",
                        one_of(
                            "What to do.",
                            &[
                                "invoke",
                                "toggle",
                                "select",
                                "expand",
                                "collapse",
                                "set_value",
                                "focus",
                                "scroll_into_view",
                            ],
                        ),
                    ),
                    ("value", string("The value for set_value.")),
                    ("screenshot", boolean(AFTER)),
                ],
                &["ref", "action"],
            ),
            read_only: false,
            destructive: true,
            open_world: false,
        },
        ToolDef {
            name: "window",
            title: "Window action",
            description: "Focus, minimize, maximize, restore, close, or move and resize a window.",
            schema: object(
                vec![
                    (
                        "window",
                        string("Window ref (like w2) or part of a title or program name."),
                    ),
                    (
                        "action",
                        one_of(
                            "What to do.",
                            &["focus", "minimize", "maximize", "restore", "close", "move"],
                        ),
                    ),
                    (
                        "x",
                        integer("For move: new left edge, screen pixels.", -100_000, 100_000),
                    ),
                    ("y", integer("For move: new top edge.", -100_000, 100_000)),
                    ("width", integer("For move: new width.", 1, 100_000)),
                    ("height", integer("For move: new height.", 1, 100_000)),
                ],
                &["window", "action"],
            ),
            read_only: false,
            destructive: true,
            open_world: false,
        },
        ToolDef {
            name: "launch",
            title: "Start a program",
            description: "Start a program (name like notepad, or a path), open a file or folder, or open a URL or URI (https://…, ms-settings:display). Waits for its window and returns the window ref.",
            schema: object(
                vec![
                    ("program", string("Program, file, folder, URL or URI.")),
                    (
                        "args",
                        array("Command-line arguments.", json!({"type": "string"})),
                    ),
                    ("cwd", string("Working directory.")),
                    (
                        "wait",
                        boolean("Wait up to 10 s for a new window (default true)."),
                    ),
                ],
                &["program"],
            ),
            read_only: false,
            destructive: true,
            open_world: true,
        },
        ToolDef {
            name: "clipboard",
            title: "Clipboard",
            description: "Read or replace the clipboard text. Reading asks the user first by default, since the clipboard may hold passwords.",
            schema: object(
                vec![
                    ("action", one_of("read or write.", &["read", "write"])),
                    ("text", string("Text to put on the clipboard (write).")),
                ],
                &["action"],
            ),
            read_only: false,
            destructive: true,
            open_world: false,
        },
        ToolDef {
            name: "batch",
            title: "Run several steps",
            description: "Run tool calls in order, stopping at the first error. Saves round trips for known sequences, e.g. click a field, type, press Enter.",
            schema: object(
                vec![
                    (
                        "steps",
                        array(
                            "The calls, in order (no nested batch).",
                            object(
                                vec![
                                    ("tool", string("Tool name, e.g. click.")),
                                    (
                                        "args",
                                        json!({"type": "object", "description": "That tool's arguments."}),
                                    ),
                                ],
                                &["tool"],
                            ),
                        ),
                    ),
                    (
                        "stop_on_error",
                        boolean("Stop at the first failed step (default true)."),
                    ),
                ],
                &["steps"],
            ),
            read_only: false,
            destructive: true,
            open_world: false,
        },
    ]
}

pub fn find_def(name: &str) -> Option<ToolDef> {
    definitions().into_iter().find(|d| d.name == name)
}

// ---------------------------------------------------------------- arguments

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Space {
    #[default]
    Image,
    Screen,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClickMethod {
    #[default]
    Auto,
    Mouse,
    Invoke,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TypeMethod {
    #[default]
    Keys,
    Value,
    Paste,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElementActionArg {
    Invoke,
    Toggle,
    Select,
    Expand,
    Collapse,
    SetValue,
    Focus,
    ScrollIntoView,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WindowActionArg {
    Focus,
    Minimize,
    Maximize,
    Restore,
    Close,
    Move,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClipboardAction {
    Read,
    Write,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WaitUntil {
    Element,
    Gone,
    Window,
    Change,
    Idle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegionArg {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ObserveArgs {
    pub window: Option<String>,
    pub mode: Option<OutlineMode>,
    pub max_elements: Option<usize>,
    pub screenshot: Option<bool>,
    pub marks: Option<bool>,
    pub bounds: Option<bool>,
    pub include_offscreen: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScreenshotArgs {
    pub window: Option<String>,
    pub display: Option<u32>,
    pub region: Option<RegionArg>,
    pub marks: Option<bool>,
    pub format: Option<crate::image::Format>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FindArgs {
    pub name: Option<String>,
    pub role: Option<String>,
    pub text: Option<String>,
    pub automation_id: Option<String>,
    pub class_name: Option<String>,
    pub exact: Option<bool>,
    pub window: Option<String>,
    pub all_windows: Option<bool>,
    pub limit: Option<usize>,
    pub include_offscreen: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReadArgs {
    #[serde(rename = "ref")]
    pub reference: Option<String>,
    pub window: Option<String>,
    pub ocr: Option<bool>,
    pub region: Option<RegionArg>,
    pub max_chars: Option<usize>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WindowsArgs {
    pub filter: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StatusArgs {}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WaitArgs {
    pub seconds: Option<f64>,
    pub until: Option<WaitUntil>,
    pub name: Option<String>,
    pub role: Option<String>,
    pub text: Option<String>,
    pub automation_id: Option<String>,
    pub window: Option<String>,
    pub timeout: Option<f64>,
}

/// Where a pointer action lands.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TargetArg {
    pub reference: Option<String>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub space: Space,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClickArgs {
    #[serde(rename = "ref")]
    pub reference: Option<String>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub space: Space,
    pub button: MouseButton,
    pub count: Option<u32>,
    pub modifiers: Vec<String>,
    pub method: ClickMethod,
    pub screenshot: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TypeArgs {
    pub text: String,
    #[serde(rename = "ref")]
    pub reference: Option<String>,
    pub replace: bool,
    pub submit: bool,
    pub method: TypeMethod,
    pub screenshot: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct KeyArgs {
    pub keys: String,
    #[serde(rename = "ref")]
    pub reference: Option<String>,
    pub window: Option<String>,
    pub repeat: Option<u32>,
    pub screenshot: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScrollArgs {
    #[serde(rename = "ref", default)]
    pub reference: Option<String>,
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
    #[serde(default)]
    pub space: Space,
    pub direction: Direction,
    #[serde(default)]
    pub amount: Option<u32>,
    #[serde(default)]
    pub screenshot: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DragArgs {
    pub from_ref: Option<String>,
    pub from_x: Option<f64>,
    pub from_y: Option<f64>,
    pub to_ref: Option<String>,
    pub to_x: Option<f64>,
    pub to_y: Option<f64>,
    pub space: Space,
    pub button: MouseButton,
    pub screenshot: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MoveArgs {
    #[serde(rename = "ref")]
    pub reference: Option<String>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub space: Space,
    pub screenshot: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElementArgs {
    #[serde(rename = "ref")]
    pub reference: String,
    pub action: ElementActionArg,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub screenshot: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowArgs {
    pub window: String,
    pub action: WindowActionArg,
    #[serde(default)]
    pub x: Option<i32>,
    #[serde(default)]
    pub y: Option<i32>,
    #[serde(default)]
    pub width: Option<i32>,
    #[serde(default)]
    pub height: Option<i32>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchArgs {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub wait: Option<bool>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClipboardArgs {
    pub action: ClipboardAction,
    #[serde(default)]
    pub text: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchStep {
    pub tool: String,
    #[serde(default)]
    pub args: Value,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchArgs {
    pub steps: Vec<BatchStep>,
    #[serde(default)]
    pub stop_on_error: Option<bool>,
}

/// A parsed tool call.
#[derive(Clone, Debug)]
pub enum Call {
    Observe(ObserveArgs),
    Screenshot(ScreenshotArgs),
    Find(FindArgs),
    Read(ReadArgs),
    Windows(WindowsArgs),
    Status(StatusArgs),
    Wait(WaitArgs),
    Click(ClickArgs),
    Type(TypeArgs),
    Key(KeyArgs),
    Scroll(ScrollArgs),
    Drag(DragArgs),
    MoveMouse(MoveArgs),
    Element(ElementArgs),
    Window(WindowArgs),
    Launch(LaunchArgs),
    Clipboard(ClipboardArgs),
    Batch(BatchArgs),
}

impl Call {
    pub fn is_read_only(&self) -> bool {
        matches!(
            self,
            Call::Observe(_)
                | Call::Screenshot(_)
                | Call::Find(_)
                | Call::Read(_)
                | Call::Windows(_)
                | Call::Status(_)
                | Call::Wait(_)
        )
    }
}

fn parse<T: DeserializeOwned>(tool: &str, args: Value) -> ToolResult<T> {
    serde_json::from_value(args).map_err(|e| {
        ToolError::invalid(format!("{tool}: {e}")).with_recovery(format!(
            "Check the {tool} tool's input schema and call it again."
        ))
    })
}

/// Make common near-misses from weaker models valid, guided by the schema:
/// numbers and booleans sent as strings, a single string where a list is
/// expected, and `null` for an optional value.
pub fn coerce(def: &ToolDef, args: Value) -> Value {
    let Value::Object(mut map) = (match args {
        Value::Null => Value::Object(Map::new()),
        Value::String(s) if s.trim().starts_with('{') => {
            serde_json::from_str(&s).unwrap_or(Value::String(s))
        }
        other => other,
    }) else {
        return Value::Null;
    };
    let props = def.schema["properties"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    let required: Vec<&str> = def.schema["required"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let keys: Vec<String> = map.keys().cloned().collect();
    for k in keys {
        let Some(p) = props.get(&k) else { continue };
        let v = map.remove(&k).unwrap_or(Value::Null);
        if v.is_null() && !required.contains(&k.as_str()) {
            continue; // absent
        }
        let ty = p["type"].as_str().unwrap_or("");
        let fixed = match (ty, v) {
            ("number", Value::String(s)) => s
                .trim()
                .parse::<f64>()
                .ok()
                .map(Value::from)
                .unwrap_or(Value::String(s)),
            ("integer", Value::String(s)) => s
                .trim()
                .parse::<i64>()
                .ok()
                .map(Value::from)
                .unwrap_or(Value::String(s)),
            ("integer", Value::Number(n)) if n.as_i64().is_none() => n
                .as_f64()
                .filter(|f| f.fract() == 0.0)
                .map(|f| Value::from(f as i64))
                .unwrap_or(Value::Number(n)),
            ("boolean", Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
                "true" | "yes" | "1" => Value::Bool(true),
                "false" | "no" | "0" => Value::Bool(false),
                _ => Value::String(s),
            },
            // "ctrl+shift" for a list of modifier names; any other single
            // string becomes a one-item list ("1+1" stays one argument).
            ("array", Value::String(s)) if p["items"].get("enum").is_some() => Value::Array(
                s.split([',', '+'])
                    .map(str::trim)
                    .filter(|x| !x.is_empty())
                    .map(|x| Value::String(x.to_ascii_lowercase()))
                    .collect(),
            ),
            ("array", Value::String(s)) => Value::Array(vec![Value::String(s)]),
            ("string", Value::Number(n)) => Value::String(n.to_string()),
            ("string", Value::String(s)) if p.get("enum").is_some() => {
                Value::String(s.trim().to_ascii_lowercase())
            }
            ("object", Value::String(s)) if s.trim().starts_with('{') => {
                serde_json::from_str(&s).unwrap_or(Value::String(s))
            }
            (_, v) => v,
        };
        map.insert(k, fixed);
    }
    Value::Object(map)
}

/// Parse a call by tool name. Unknown tools and invalid arguments are
/// `InvalidArguments` errors that say what to fix.
pub fn parse_call(tool: &str, args: Value) -> ToolResult<Call> {
    let def = find_def(tool).ok_or_else(|| {
        let names: Vec<&str> = definitions().iter().map(|d| d.name).collect();
        ToolError::invalid(format!("there is no tool named '{tool}'"))
            .with_recovery(format!("Use one of: {}.", names.join(", ")))
    })?;
    let args = coerce(&def, args);
    if !args.is_object() {
        return Err(ToolError::invalid(format!(
            "{tool}: arguments must be a JSON object"
        )));
    }
    Ok(match tool {
        "observe" => Call::Observe(parse(tool, args)?),
        "screenshot" => Call::Screenshot(parse(tool, args)?),
        "find" => Call::Find(parse(tool, args)?),
        "read" => Call::Read(parse(tool, args)?),
        "windows" => Call::Windows(parse(tool, args)?),
        "status" => Call::Status(parse(tool, args)?),
        "wait" => Call::Wait(parse(tool, args)?),
        "click" => Call::Click(parse(tool, args)?),
        "type" => {
            let a: TypeArgs = parse(tool, args.clone())?;
            if args.get("text").is_none() {
                return Err(ToolError::invalid("type: missing field `text`"));
            }
            Call::Type(a)
        }
        "key" => {
            let a: KeyArgs = parse(tool, args)?;
            if a.keys.trim().is_empty() {
                return Err(ToolError::invalid("key: missing field `keys`")
                    .with_recovery("Pass keys like \"ctrl+s\" or \"enter\"."));
            }
            Call::Key(a)
        }
        "scroll" => Call::Scroll(parse(tool, args)?),
        "drag" => Call::Drag(parse(tool, args)?),
        "move_mouse" => Call::MoveMouse(parse(tool, args)?),
        "element" => Call::Element(parse(tool, args)?),
        "window" => Call::Window(parse(tool, args)?),
        "launch" => Call::Launch(parse(tool, args)?),
        "clipboard" => Call::Clipboard(parse(tool, args)?),
        "batch" => Call::Batch(parse(tool, args)?),
        _ => {
            return Err(ToolError::invalid(format!(
                "there is no tool named '{tool}'"
            )));
        }
    })
}

/// Normalise a ref as agents write it: "e12", "E12", "[ref=e12]", "ref=e12".
pub fn normalize_ref(r: &str) -> String {
    let t = r
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim();
    let t = t
        .strip_prefix("ref=")
        .or_else(|| t.strip_prefix("ref:"))
        .unwrap_or(t)
        .trim();
    t.trim_matches(|c| c == '"' || c == '\'')
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(p: &Value) -> Value {
        if let Some(e) = p.get("enum").and_then(Value::as_array) {
            return e[0].clone();
        }
        match p["type"].as_str() {
            Some("string") => json!("e1"),
            Some("number") => json!(1.5),
            Some("integer") => json!(p.get("minimum").and_then(Value::as_i64).unwrap_or(1).max(1)),
            Some("boolean") => json!(true),
            Some("array") => json!([sample(&p["items"])]),
            Some("object") => {
                let mut o = Map::new();
                if let Some(props) = p["properties"].as_object() {
                    for (k, v) in props {
                        o.insert(k.clone(), sample(v));
                    }
                }
                Value::Object(o)
            }
            _ => Value::Null,
        }
    }

    fn required_args(def: &ToolDef) -> Map<String, Value> {
        let mut m = Map::new();
        for r in def.schema["required"].as_array().unwrap() {
            let k = r.as_str().unwrap();
            let mut v = sample(&def.schema["properties"][k]);
            if def.name == "batch" && k == "steps" {
                v = json!([{"tool": "status", "args": {}}]);
            }
            if def.name == "key" && k == "keys" {
                v = json!("ctrl+s");
            }
            m.insert(k.to_string(), v);
        }
        m
    }

    #[test]
    fn every_schema_property_parses_and_nothing_else_does() {
        for def in definitions() {
            assert_eq!(def.schema["type"], "object", "{}", def.name);
            let base = required_args(&def);
            parse_call(def.name, Value::Object(base.clone()))
                .unwrap_or_else(|e| panic!("{} with required args: {e}", def.name));
            for (k, p) in def.schema["properties"].as_object().unwrap() {
                assert!(
                    p.get("description").is_some(),
                    "{}.{k} has no description",
                    def.name
                );
                let mut args = base.clone();
                if !args.contains_key(k) {
                    let mut v = sample(p);
                    if def.name == "batch" && k == "steps" {
                        v = json!([]);
                    }
                    args.insert(k.clone(), v);
                }
                parse_call(def.name, Value::Object(args))
                    .unwrap_or_else(|e| panic!("{}.{k}: {e}", def.name));
            }
            let mut extra = base.clone();
            extra.insert("no_such_argument".into(), json!(1));
            assert!(
                parse_call(def.name, Value::Object(extra)).is_err(),
                "{} accepts unknown arguments",
                def.name
            );
        }
    }

    #[test]
    fn required_fields_are_enforced() {
        for (tool, args) in [
            ("type", json!({})),
            ("key", json!({})),
            ("scroll", json!({})),
            ("element", json!({"ref": "e1"})),
            ("window", json!({"action": "close"})),
            ("launch", json!({})),
            ("clipboard", json!({})),
            ("batch", json!({})),
        ] {
            assert!(
                parse_call(tool, args).is_err(),
                "{tool} accepted missing required args"
            );
        }
    }

    #[test]
    fn names_are_unique_and_unknown_tools_explain() {
        let defs = definitions();
        let mut names: Vec<&str> = defs.iter().map(|d| d.name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), defs.len());
        let e = parse_call("tap", json!({})).unwrap_err();
        assert!(e.to_string().contains("click"), "{e}");
    }

    #[test]
    fn coercion_fixes_common_mistakes() {
        let c = parse_call("click", json!({"x": "100", "y": "200.5", "count": "2", "modifiers": "ctrl+shift", "button": "Right"})).unwrap();
        let Call::Click(a) = c else { panic!() };
        assert_eq!(a.x, Some(100.0));
        assert_eq!(a.y, Some(200.5));
        assert_eq!(a.count, Some(2));
        assert_eq!(a.modifiers, vec!["ctrl", "shift"]);
        assert_eq!(a.button, MouseButton::Right);
        let c = parse_call("type", json!({"text": 42, "submit": "true", "ref": null})).unwrap();
        let Call::Type(a) = c else { panic!() };
        assert_eq!(a.text, "42");
        assert!(a.submit);
        assert!(parse_call("observe", Value::Null).is_ok());
        assert!(parse_call("observe", json!("{\"mode\": \"interactive\"}")).is_ok());
        assert!(parse_call("click", json!({"x": "left"})).is_err());
        let Call::Launch(l) =
            parse_call("launch", json!({"program": "calc", "args": "1+1"})).unwrap()
        else {
            panic!()
        };
        assert_eq!(l.args, vec!["1+1"]);
        let Call::Click(a) = parse_call("click", json!({"count": 2.0})).unwrap() else {
            panic!()
        };
        assert_eq!(a.count, Some(2));
    }

    #[test]
    fn refs_normalise() {
        for r in ["e12", "E12", "[ref=e12]", " ref=e12 ", "\"e12\"", "ref:e12"] {
            assert_eq!(normalize_ref(r), "e12", "{r}");
        }
    }
}
