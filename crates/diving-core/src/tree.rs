//! UI elements as read from UI Automation, the compact outline agents read,
//! and element queries.
//!
//! The outline follows the shape agents already know from browser
//! accessibility snapshots:
//!
//! ```text
//! - window "Untitled - Notepad" [ref=e1]
//!   - menuitem "File" [ref=e2] [collapsed]
//!   - edit "Text editor" [ref=e4] [focused]: hello
//! ```
//!
//! Structural nodes without a name (unnamed panes, groups, custom) are not
//! printed; their children move up a level. Password fields never carry a
//! value.

use crate::geometry::{ImageMap, Rect};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

/// The platform's opaque handle for a live element.
pub type ElementHandle = u64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Button,
    Calendar,
    CheckBox,
    ComboBox,
    Edit,
    Hyperlink,
    Image,
    ListItem,
    List,
    Menu,
    MenuBar,
    MenuItem,
    ProgressBar,
    RadioButton,
    ScrollBar,
    Slider,
    Spinner,
    StatusBar,
    Tab,
    TabItem,
    Text,
    ToolBar,
    ToolTip,
    Tree,
    TreeItem,
    Custom,
    Group,
    Thumb,
    DataGrid,
    DataItem,
    Document,
    SplitButton,
    Window,
    Pane,
    Header,
    HeaderItem,
    Table,
    TitleBar,
    Separator,
    SemanticZoom,
    AppBar,
    #[default]
    Unknown,
}

const ROLES: [Role; 41] = [
    Role::Button,
    Role::Calendar,
    Role::CheckBox,
    Role::ComboBox,
    Role::Edit,
    Role::Hyperlink,
    Role::Image,
    Role::ListItem,
    Role::List,
    Role::Menu,
    Role::MenuBar,
    Role::MenuItem,
    Role::ProgressBar,
    Role::RadioButton,
    Role::ScrollBar,
    Role::Slider,
    Role::Spinner,
    Role::StatusBar,
    Role::Tab,
    Role::TabItem,
    Role::Text,
    Role::ToolBar,
    Role::ToolTip,
    Role::Tree,
    Role::TreeItem,
    Role::Custom,
    Role::Group,
    Role::Thumb,
    Role::DataGrid,
    Role::DataItem,
    Role::Document,
    Role::SplitButton,
    Role::Window,
    Role::Pane,
    Role::Header,
    Role::HeaderItem,
    Role::Table,
    Role::TitleBar,
    Role::Separator,
    Role::SemanticZoom,
    Role::AppBar,
];

impl Role {
    /// From a UIA ControlTypeId (50000 = Button ... 50040 = AppBar).
    pub fn from_control_type(id: i32) -> Role {
        if (50000..=50040).contains(&id) {
            ROLES[(id - 50000) as usize]
        } else {
            Role::Unknown
        }
    }

    /// The name printed in outlines.
    pub fn name(&self) -> &'static str {
        match self {
            Role::Button => "button",
            Role::Calendar => "calendar",
            Role::CheckBox => "checkbox",
            Role::ComboBox => "combobox",
            Role::Edit => "edit",
            Role::Hyperlink => "link",
            Role::Image => "image",
            Role::ListItem => "listitem",
            Role::List => "list",
            Role::Menu => "menu",
            Role::MenuBar => "menubar",
            Role::MenuItem => "menuitem",
            Role::ProgressBar => "progressbar",
            Role::RadioButton => "radio",
            Role::ScrollBar => "scrollbar",
            Role::Slider => "slider",
            Role::Spinner => "spinner",
            Role::StatusBar => "statusbar",
            Role::Tab => "tablist",
            Role::TabItem => "tab",
            Role::Text => "text",
            Role::ToolBar => "toolbar",
            Role::ToolTip => "tooltip",
            Role::Tree => "tree",
            Role::TreeItem => "treeitem",
            Role::Custom => "custom",
            Role::Group => "group",
            Role::Thumb => "thumb",
            Role::DataGrid => "grid",
            Role::DataItem => "dataitem",
            Role::Document => "document",
            Role::SplitButton => "splitbutton",
            Role::Window => "window",
            Role::Pane => "pane",
            Role::Header => "header",
            Role::HeaderItem => "columnheader",
            Role::Table => "table",
            Role::TitleBar => "titlebar",
            Role::Separator => "separator",
            Role::SemanticZoom => "semanticzoom",
            Role::AppBar => "appbar",
            Role::Unknown => "unknown",
        }
    }

    /// Parse a role name as an agent may write it.
    pub fn parse(s: &str) -> Option<Role> {
        let s = s.trim().to_ascii_lowercase().replace(['_', '-', ' '], "");
        let alias = match s.as_str() {
            "textbox" | "input" | "textfield" | "field" | "text_box" | "searchbox" => {
                Some(Role::Edit)
            }
            "hyperlink" | "anchor" => Some(Role::Hyperlink),
            "radiobutton" | "radio" => Some(Role::RadioButton),
            "dropdown" | "select" | "combo" => Some(Role::ComboBox),
            "check" => Some(Role::CheckBox),
            "tabitem" | "tab" => Some(Role::TabItem),
            "tabs" | "tablist" | "tabcontrol" => Some(Role::Tab),
            "datagrid" | "grid" => Some(Role::DataGrid),
            "row" | "cell" | "dataitem" => Some(Role::DataItem),
            "columnheader" | "headeritem" => Some(Role::HeaderItem),
            "label" | "statictext" => Some(Role::Text),
            "img" | "picture" | "icon" => Some(Role::Image),
            "option" => Some(Role::ListItem),
            _ => None,
        };
        alias.or_else(|| {
            ROLES
                .iter()
                .copied()
                .find(|r| r.name() == s || format!("{r:?}").to_ascii_lowercase() == s)
        })
    }

    /// Roles an agent typically acts on.
    pub fn is_control(&self) -> bool {
        matches!(
            self,
            Role::Button
                | Role::CheckBox
                | Role::ComboBox
                | Role::Edit
                | Role::Hyperlink
                | Role::ListItem
                | Role::MenuItem
                | Role::RadioButton
                | Role::Slider
                | Role::Spinner
                | Role::SplitButton
                | Role::TabItem
                | Role::TreeItem
                | Role::DataItem
                | Role::HeaderItem
                | Role::Document
                | Role::Calendar
        )
    }

    /// Containers that are only printed when they have a name.
    pub fn is_structural(&self) -> bool {
        matches!(
            self,
            Role::Pane | Role::Group | Role::Custom | Role::Unknown | Role::Thumb | Role::Separator
        )
    }
}

/// UI Automation control patterns an element supports (what can be done to it).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Patterns(pub u32);

impl Patterns {
    pub const INVOKE: u32 = 1;
    pub const TOGGLE: u32 = 1 << 1;
    pub const VALUE: u32 = 1 << 2;
    pub const SELECTION_ITEM: u32 = 1 << 3;
    pub const EXPAND_COLLAPSE: u32 = 1 << 4;
    pub const SCROLL: u32 = 1 << 5;
    pub const SCROLL_ITEM: u32 = 1 << 6;
    pub const RANGE_VALUE: u32 = 1 << 7;
    pub const TEXT: u32 = 1 << 8;
    pub const WINDOW: u32 = 1 << 9;
    pub const LEGACY_DEFAULT_ACTION: u32 = 1 << 10;
    pub const TRANSFORM: u32 = 1 << 11;
    pub const SELECTION: u32 = 1 << 12;

    pub fn has(&self, p: u32) -> bool {
        self.0 & p != 0
    }

    pub fn with(self, p: u32) -> Self {
        Patterns(self.0 | p)
    }

    /// The element actions these patterns allow, as listed to agents.
    pub fn actions(&self) -> Vec<&'static str> {
        let mut v = Vec::new();
        if self.has(Self::INVOKE) || self.has(Self::LEGACY_DEFAULT_ACTION) {
            v.push("invoke");
        }
        if self.has(Self::TOGGLE) {
            v.push("toggle");
        }
        if self.has(Self::SELECTION_ITEM) {
            v.push("select");
        }
        if self.has(Self::EXPAND_COLLAPSE) {
            v.push("expand");
            v.push("collapse");
        }
        if self.has(Self::VALUE) {
            v.push("set_value");
        }
        if self.has(Self::RANGE_VALUE) {
            v.push("set_range");
        }
        if self.has(Self::SCROLL_ITEM) {
            v.push("scroll_into_view");
        }
        v
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Toggle {
    Off,
    On,
    Indeterminate,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElementState {
    pub enabled: bool,
    pub focused: bool,
    pub focusable: bool,
    pub offscreen: bool,
    pub password: bool,
    pub read_only: Option<bool>,
    pub toggle: Option<Toggle>,
    pub expanded: Option<bool>,
    pub selected: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ElementNode {
    /// The platform's handle; meaningful only to the platform that made it.
    pub handle: ElementHandle,
    /// Identity across reads (UIA runtime id, control type and process id),
    /// so the same element keeps its ref between observations.
    pub key: String,
    pub role: Role,
    pub name: String,
    /// The current value (text fields, combo boxes, sliders). Never set for
    /// password fields or anything inside one.
    pub value: Option<String>,
    pub automation_id: String,
    pub class_name: String,
    /// Screen rectangle in physical pixels.
    pub rect: Rect,
    pub state: ElementState,
    pub patterns: Patterns,
    pub pid: u32,
    /// The top-level window this element belongs to.
    pub window: i64,
    pub children: Vec<ElementNode>,
}

impl ElementNode {
    /// Whether an agent is likely to act on this element.
    pub fn is_interactive(&self) -> bool {
        self.role.is_control()
            || self.patterns.has(
                Patterns::INVOKE
                    | Patterns::TOGGLE
                    | Patterns::VALUE
                    | Patterns::SELECTION_ITEM
                    | Patterns::EXPAND_COLLAPSE
                    | Patterns::RANGE_VALUE,
            )
    }

    /// Whether the outline prints this node (otherwise it is transparent).
    pub fn is_printed(&self, mode: OutlineMode) -> bool {
        let named = !self.name.trim().is_empty();
        match mode {
            OutlineMode::Interactive => self.is_interactive() || self.role == Role::Window,
            OutlineMode::Full => {
                if self.is_interactive() || self.role == Role::Window {
                    return true;
                }
                if self.role.is_structural() {
                    return named;
                }
                named || self.value.is_some()
            }
        }
    }

    /// Depth-first walk over this node and its descendants.
    pub fn walk<'a>(&'a self, f: &mut dyn FnMut(&'a ElementNode, &[&'a ElementNode])) {
        fn go<'a>(
            n: &'a ElementNode,
            path: &mut Vec<&'a ElementNode>,
            f: &mut dyn FnMut(&'a ElementNode, &[&'a ElementNode]),
        ) {
            f(n, path);
            path.push(n);
            for c in &n.children {
                go(c, path, f);
            }
            path.pop();
        }
        let mut path = Vec::new();
        go(self, &mut path, f);
    }

    pub fn count(&self) -> usize {
        1 + self.children.iter().map(|c| c.count()).sum::<usize>()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutlineMode {
    /// Controls and named content.
    #[default]
    Full,
    /// Controls only (and windows for context).
    Interactive,
}

#[derive(Clone, Debug)]
pub struct OutlineOptions {
    pub mode: OutlineMode,
    pub max_elements: usize,
    pub include_offscreen: bool,
    /// Print each element's bounds, in this image's coordinates when given,
    /// else in screen pixels.
    pub bounds: bool,
    pub image_map: Option<ImageMap>,
    pub max_name: usize,
    pub max_value: usize,
}

impl Default for OutlineOptions {
    fn default() -> Self {
        Self {
            mode: OutlineMode::Full,
            max_elements: 300,
            include_offscreen: false,
            bounds: false,
            image_map: None,
            max_name: 100,
            max_value: 160,
        }
    }
}

/// A rendered outline and what it left out.
#[derive(Clone, Debug, Default)]
pub struct Outline {
    pub text: String,
    pub printed: usize,
    /// Printable elements not shown because of `max_elements`.
    pub truncated: usize,
    pub offscreen_skipped: usize,
    /// Each printed ref and its screen rectangle (for set-of-marks labels).
    pub marks: Vec<(String, Rect)>,
}

/// Quote a string for the outline: JSON escaping, cut to `max` characters.
pub fn quote(s: &str, max: usize) -> String {
    let s = s.trim();
    let cut: String = s.chars().take(max).collect();
    let mut q = serde_json::to_string(&cut).unwrap_or_else(|_| "\"\"".into());
    if s.chars().count() > max {
        q.insert(q.len() - 1, '…');
    }
    q
}

fn state_flags(n: &ElementNode) -> String {
    let mut f = String::new();
    let s = &n.state;
    if !s.enabled {
        f.push_str(" [disabled]");
    }
    if s.focused {
        f.push_str(" [focused]");
    }
    match s.toggle {
        Some(Toggle::On) => f.push_str(" [checked]"),
        Some(Toggle::Off) if matches!(n.role, Role::CheckBox | Role::RadioButton) => {
            f.push_str(" [unchecked]")
        }
        Some(Toggle::Indeterminate) => f.push_str(" [mixed]"),
        _ => {}
    }
    match s.expanded {
        Some(true) => f.push_str(" [expanded]"),
        Some(false) => f.push_str(" [collapsed]"),
        None => {}
    }
    if s.selected == Some(true) {
        f.push_str(" [selected]");
    }
    if s.password {
        f.push_str(" [password]");
    }
    if s.read_only == Some(true) && matches!(n.role, Role::Edit | Role::ComboBox | Role::Document) {
        f.push_str(" [readonly]");
    }
    if s.offscreen {
        f.push_str(" [offscreen]");
    }
    f
}

/// Render roots (usually one per window) as an outline. `assign` gives the
/// ref for each printed element.
pub fn render_outline(
    roots: &[ElementNode],
    opts: &OutlineOptions,
    assign: &mut dyn FnMut(&ElementNode) -> String,
) -> Outline {
    let mut out = Outline::default();
    for r in roots {
        render_node(r, 0, opts, assign, &mut out);
    }
    if out.truncated > 0 {
        let _ = writeln!(
            out.text,
            "… {} more elements not shown (max_elements={}). Use find, or observe a smaller window.",
            out.truncated, opts.max_elements
        );
    }
    out
}

fn render_node(
    n: &ElementNode,
    depth: usize,
    opts: &OutlineOptions,
    assign: &mut dyn FnMut(&ElementNode) -> String,
    out: &mut Outline,
) {
    if n.state.offscreen && !opts.include_offscreen && n.role != Role::Window {
        out.offscreen_skipped += n.count();
        return;
    }
    let printed = n.is_printed(opts.mode);
    let child_depth = if printed { depth + 1 } else { depth };
    if printed {
        if out.printed >= opts.max_elements {
            out.truncated += 1;
        } else {
            out.printed += 1;
            let r = assign(n);
            let indent = "  ".repeat(depth);
            let _ = write!(out.text, "{indent}- {}", n.role.name());
            if !n.name.trim().is_empty() {
                let _ = write!(out.text, " {}", quote(&n.name, opts.max_name));
            }
            let _ = write!(out.text, " [ref={r}]");
            out.text.push_str(&state_flags(n));
            if opts.bounds {
                let rect = match &opts.image_map {
                    Some(m) => m.rect_to_image(&n.rect),
                    None => Some(n.rect),
                };
                if let Some(b) = rect {
                    let _ = write!(out.text, " @{},{},{},{}", b.x, b.y, b.w, b.h);
                }
            }
            if n.state.password {
                // Never a value, not even its length.
            } else if let Some(v) = &n.value
                && !v.is_empty()
                && v.trim() != n.name.trim()
            {
                let _ = write!(out.text, ": {}", quote(v, opts.max_value));
            }
            out.text.push('\n');
            if !n.rect.is_empty() {
                out.marks.push((r, n.rect));
            }
        }
    }
    for c in &n.children {
        render_node(c, child_depth, opts, assign, out);
    }
}

/// What to look for. Every given field must match.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ElementQuery {
    /// Case-insensitive substring of the name (or exact with `exact`).
    pub name: Option<String>,
    pub exact: bool,
    pub role: Option<Role>,
    pub automation_id: Option<String>,
    /// Case-insensitive substring of the name or the value.
    pub text: Option<String>,
    pub class_name: Option<String>,
    /// Only enabled elements.
    pub enabled_only: bool,
}

impl ElementQuery {
    pub fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.role.is_none()
            && self.automation_id.is_none()
            && self.text.is_none()
            && self.class_name.is_none()
    }

    pub fn matches(&self, n: &ElementNode) -> bool {
        let lower = |s: &str| s.to_lowercase();
        if let Some(role) = self.role
            && n.role != role
        {
            return false;
        }
        if let Some(name) = &self.name {
            let ok = if self.exact {
                n.name.trim().eq_ignore_ascii_case(name.trim()) || n.name.trim() == name.trim()
            } else {
                lower(&n.name).contains(&lower(name.trim()))
            };
            if !ok {
                return false;
            }
        }
        if let Some(id) = &self.automation_id
            && n.automation_id != *id
        {
            return false;
        }
        if let Some(cls) = &self.class_name
            && !n.class_name.eq_ignore_ascii_case(cls)
        {
            return false;
        }
        if let Some(text) = &self.text {
            let t = lower(text.trim());
            let in_name = lower(&n.name).contains(&t);
            let in_value =
                !n.state.password && n.value.as_deref().is_some_and(|v| lower(v).contains(&t));
            if !in_name && !in_value {
                return false;
            }
        }
        if self.enabled_only && !n.state.enabled {
            return false;
        }
        true
    }

    /// A short description for messages: `button "Save"`.
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(r) = self.role {
            parts.push(r.name().to_string());
        }
        if let Some(n) = &self.name {
            parts.push(quote(n, 60));
        }
        if let Some(t) = &self.text {
            parts.push(format!("text {}", quote(t, 60)));
        }
        if let Some(a) = &self.automation_id {
            parts.push(format!("automation_id {}", quote(a, 60)));
        }
        if let Some(c) = &self.class_name {
            parts.push(format!("class {}", quote(c, 60)));
        }
        if parts.is_empty() {
            "any element".into()
        } else {
            parts.join(" ")
        }
    }
}

/// A match and the names of its printed ancestors, for context.
#[derive(Clone, Debug)]
pub struct Found<'a> {
    pub node: &'a ElementNode,
    pub path: Vec<String>,
}

/// Elements matching `q`, in tree order, at most `limit`, skipping offscreen
/// ones unless asked. Exact name matches sort before partial ones.
pub fn find<'a>(
    roots: &'a [ElementNode],
    q: &ElementQuery,
    limit: usize,
    include_offscreen: bool,
) -> Vec<Found<'a>> {
    let mut hits: Vec<Found<'a>> = Vec::new();
    for r in roots {
        r.walk(&mut |n, path| {
            if (!include_offscreen && n.state.offscreen && n.role != Role::Window) || !q.matches(n)
            {
                return;
            }
            let path = path
                .iter()
                .filter(|a| !a.name.trim().is_empty())
                .map(|a| format!("{} {}", a.role.name(), quote(&a.name, 40)))
                .collect();
            hits.push(Found { node: n, path });
        });
    }
    if let Some(name) = &q.name {
        let exact = |f: &Found| f.node.name.trim().eq_ignore_ascii_case(name.trim());
        hits.sort_by_key(|f| !exact(f)); // stable: exact first, tree order kept
    }
    hits.truncate(limit);
    hits
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn node(role: Role, name: &str, children: Vec<ElementNode>) -> ElementNode {
        ElementNode {
            role,
            name: name.into(),
            rect: Rect::new(0, 0, 10, 10),
            state: ElementState {
                enabled: true,
                ..Default::default()
            },
            children,
            ..Default::default()
        }
    }

    fn sample() -> ElementNode {
        let mut edit = node(Role::Edit, "Name", vec![]);
        edit.value = Some("Ada".into());
        edit.state.focused = true;
        let mut pw = node(Role::Edit, "Password", vec![]);
        pw.state.password = true;
        pw.value = None;
        let mut cb = node(Role::CheckBox, "Remember me", vec![]);
        cb.state.toggle = Some(Toggle::Off);
        let mut off = node(Role::ListItem, "Hidden row", vec![]);
        off.state.offscreen = true;
        let mut disabled = node(Role::Button, "Submit", vec![]);
        disabled.state.enabled = false;
        node(
            Role::Window,
            "Sign in",
            vec![node(
                Role::Pane,
                "",
                vec![
                    node(Role::Text, "Welcome back", vec![]),
                    edit,
                    pw,
                    cb,
                    node(
                        Role::Group,
                        "",
                        vec![node(Role::Button, "OK", vec![]), disabled],
                    ),
                    off,
                ],
            )],
        )
    }

    fn refs() -> impl FnMut(&ElementNode) -> String {
        let mut i = 0;
        move |_| {
            i += 1;
            format!("e{i}")
        }
    }

    #[test]
    fn roles_map_from_uia_ids_and_parse_aliases() {
        assert_eq!(Role::from_control_type(50000), Role::Button);
        assert_eq!(Role::from_control_type(50004), Role::Edit);
        assert_eq!(Role::from_control_type(50032), Role::Window);
        assert_eq!(Role::from_control_type(50040), Role::AppBar);
        assert_eq!(Role::from_control_type(49999), Role::Unknown);
        assert_eq!(Role::from_control_type(50041), Role::Unknown);
        assert_eq!(Role::parse("textbox"), Some(Role::Edit));
        assert_eq!(Role::parse("Link"), Some(Role::Hyperlink));
        assert_eq!(Role::parse("check box"), Some(Role::CheckBox));
        assert_eq!(Role::parse("tab"), Some(Role::TabItem));
        assert_eq!(Role::parse("menu_item"), Some(Role::MenuItem));
        assert_eq!(Role::parse("nonsense"), None);
        // Every printed name parses back to its role.
        for r in ROLES {
            assert_eq!(Role::parse(r.name()), Some(r), "{}", r.name());
        }
    }

    #[test]
    fn outline_hides_structure_and_secrets() {
        let o = render_outline(&[sample()], &OutlineOptions::default(), &mut refs());
        let expected = "\
- window \"Sign in\" [ref=e1]
  - text \"Welcome back\" [ref=e2]
  - edit \"Name\" [ref=e3] [focused]: \"Ada\"
  - edit \"Password\" [ref=e4] [password]
  - checkbox \"Remember me\" [ref=e5] [unchecked]
  - button \"OK\" [ref=e6]
  - button \"Submit\" [ref=e7] [disabled]
";
        assert_eq!(o.text, expected);
        assert_eq!(o.printed, 7);
        assert_eq!(o.offscreen_skipped, 1);
        assert_eq!(o.marks.len(), 7);
    }

    #[test]
    fn interactive_mode_drops_text() {
        let opts = OutlineOptions {
            mode: OutlineMode::Interactive,
            ..Default::default()
        };
        let o = render_outline(&[sample()], &opts, &mut refs());
        assert!(!o.text.contains("Welcome back"));
        assert!(o.text.contains("button \"OK\""));
    }

    #[test]
    fn truncation_is_reported() {
        let opts = OutlineOptions {
            max_elements: 3,
            ..Default::default()
        };
        let o = render_outline(&[sample()], &opts, &mut refs());
        assert_eq!(o.printed, 3);
        assert_eq!(o.truncated, 4);
        assert!(o.text.contains("4 more elements not shown"));
    }

    #[test]
    fn bounds_in_image_coordinates() {
        let mut w = sample();
        w.rect = Rect::new(100, 100, 200, 100);
        let opts = OutlineOptions {
            bounds: true,
            image_map: Some(ImageMap {
                region: Rect::new(0, 0, 400, 400),
                width: 200,
                height: 200,
            }),
            mode: OutlineMode::Interactive,
            ..Default::default()
        };
        let o = render_outline(&[w], &opts, &mut refs());
        assert!(
            o.text
                .starts_with("- window \"Sign in\" [ref=e1] @50,50,100,50\n"),
            "{}",
            o.text
        );
    }

    #[test]
    fn quote_escapes_and_truncates() {
        assert_eq!(quote("a\"b\nc", 10), "\"a\\\"b\\nc\"");
        assert_eq!(quote("abcdefgh", 3), "\"abc…\"");
        assert_eq!(quote("  padded ", 20), "\"padded\"");
    }

    #[test]
    fn queries() {
        let tree = [sample()];
        let q = ElementQuery {
            name: Some("ok".into()),
            role: Some(Role::Button),
            ..Default::default()
        };
        let hits = find(&tree, &q, 10, false);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].node.name, "OK");
        assert_eq!(hits[0].path, vec!["window \"Sign in\"".to_string()]);
        // Text matches values, but never a password field's.
        let q = ElementQuery {
            text: Some("ada".into()),
            ..Default::default()
        };
        assert_eq!(find(&tree, &q, 10, false)[0].node.name, "Name");
        // Offscreen elements only when asked.
        let q = ElementQuery {
            name: Some("hidden".into()),
            ..Default::default()
        };
        assert!(find(&tree, &q, 10, false).is_empty());
        assert_eq!(find(&tree, &q, 10, true).len(), 1);
        // Exact matches first.
        let tree = [node(
            Role::Window,
            "w",
            vec![
                node(Role::Button, "Save as", vec![]),
                node(Role::Button, "Save", vec![]),
            ],
        )];
        let q = ElementQuery {
            name: Some("save".into()),
            ..Default::default()
        };
        let hits = find(&tree, &q, 10, false);
        assert_eq!(hits[0].node.name, "Save");
        assert_eq!(hits[1].node.name, "Save as");
        assert_eq!(q.describe(), "\"save\"");
    }

    #[test]
    fn patterns_list_actions() {
        let p = Patterns::default()
            .with(Patterns::INVOKE)
            .with(Patterns::EXPAND_COLLAPSE);
        assert_eq!(p.actions(), vec!["invoke", "expand", "collapse"]);
        assert!(Patterns::default().actions().is_empty());
    }
}
