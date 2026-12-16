//! Tools that act: click, type, key, scroll, drag, move_mouse, element,
//! window, launch, clipboard, batch.

use super::{Cx, Engine, Resolved, State, ToolOutput, app_facts, element_facts};
use crate::error::{ErrorCode, ToolError, ToolResult};
use crate::geometry::{Point, Rect};
use crate::keys::{self, Combo, Vk};
use crate::platform::{ElementAction, InputEvent, LaunchRequest, WindowAction};
use crate::policy::{ActionKind, Intent};
use crate::safety::Button;
use crate::tools::{
    BatchArgs, ClickArgs, ClickMethod, ClipboardAction, ClipboardArgs, Direction, DragArgs,
    ElementActionArg, ElementArgs, KeyArgs, LaunchArgs, MouseButton, MoveArgs, ScrollArgs,
    TargetArg, TypeArgs, TypeMethod, WindowActionArg, WindowArgs,
};
use crate::tree::{ElementNode, Patterns};
use std::fmt::Write as _;
use std::time::Duration;

fn button(b: MouseButton) -> Button {
    match b {
        MouseButton::Left => Button::Left,
        MouseButton::Right => Button::Right,
        MouseButton::Middle => Button::Middle,
    }
}

fn modifier_keys(names: &[String]) -> ToolResult<Vec<Vk>> {
    let mut out = Vec::new();
    for n in names {
        let vk = match n.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => keys::vk::CONTROL,
            "shift" => keys::vk::SHIFT,
            "alt" => keys::vk::MENU,
            "win" | "windows" | "meta" | "cmd" | "super" => keys::vk::LWIN,
            other => {
                return Err(ToolError::invalid(format!(
                    "unknown modifier \"{other}\"; use ctrl, shift, alt or win"
                )));
            }
        };
        if !out.contains(&vk) {
            out.push(vk);
        }
    }
    Ok(out)
}

fn element_action_supported(n: &ElementNode, a: &ElementAction) -> bool {
    let p = n.patterns;
    match a {
        ElementAction::Invoke => p.has(Patterns::INVOKE) || p.has(Patterns::LEGACY_DEFAULT_ACTION),
        ElementAction::Toggle => p.has(Patterns::TOGGLE),
        ElementAction::Select => p.has(Patterns::SELECTION_ITEM),
        ElementAction::Expand | ElementAction::Collapse => p.has(Patterns::EXPAND_COLLAPSE),
        ElementAction::SetValue(_) => p.has(Patterns::VALUE) || p.has(Patterns::RANGE_VALUE),
        ElementAction::Focus => n.state.focusable,
        ElementAction::ScrollIntoView => p.has(Patterns::SCROLL_ITEM),
    }
}

impl Engine {
    /// The point a pointer action lands on, and whether another window
    /// covers it there. Pure: nothing changes on screen.
    fn pointer_point(&self, t: &Resolved) -> ToolResult<(Point, bool)> {
        let p = t.point.ok_or_else(|| {
            ToolError::not_found(format!("{} has no visible point on screen", t.label))
                .with_recovery(
                    "Use the element tool (scroll_into_view, invoke, …), or scroll and observe again.",
                )
        })?;
        let covered = match (&t.element, &t.window) {
            (Some(_), Some(w)) => self.platform.window_at(p).ok().flatten() != Some(w.id),
            _ => false,
        };
        Ok((p, covered))
    }

    /// After permission is granted: if another window covers the target,
    /// bring the target's window forward, then check again.
    fn uncover(&self, t: &Resolved, p: Point, covered: bool) -> ToolResult<()> {
        let Some(w) = t.window.as_ref().filter(|_| covered) else {
            return Ok(());
        };
        let _ = self.platform.window_action(w.id, WindowAction::Focus);
        self.platform.sleep(Duration::from_millis(150));
        if self.platform.window_at(p).ok().flatten() != Some(w.id) {
            return Err(
                ToolError::not_found(format!("{} is covered by another window", t.label))
                    .with_recovery(
                        "Focus its window with the window tool, or use the element tool, which works without the pointer.",
                    ),
            );
        }
        Ok(())
    }

    pub(super) fn click(
        &self,
        st: &mut State,
        a: ClickArgs,
        cx: &mut Cx,
    ) -> ToolResult<ToolOutput> {
        let count = a.count.unwrap_or(1).clamp(1, 3);
        let mods = modifier_keys(&a.modifiers)?;
        let t = self.resolve_target(
            st,
            &TargetArg {
                reference: a.reference.clone(),
                x: a.x,
                y: a.y,
                space: a.space,
            },
        )?;
        let kind = match (a.button, count) {
            (MouseButton::Left, 1) => ActionKind::Click,
            (MouseButton::Left, _) => ActionKind::DoubleClick,
            (MouseButton::Right, _) => ActionKind::RightClick,
            (MouseButton::Middle, _) => ActionKind::MiddleClick,
        };
        let can_invoke = t
            .element
            .as_ref()
            .is_some_and(|(_, n)| element_action_supported(n, &ElementAction::Invoke))
            && a.button == MouseButton::Left
            && count == 1
            && mods.is_empty();
        let use_invoke = match a.method {
            ClickMethod::Invoke => {
                if !can_invoke {
                    return Err(ToolError::new(
                        ErrorCode::Unsupported,
                        format!("{} cannot be invoked through UI Automation", t.label),
                    )
                    .with_recovery("Use method=mouse, or another action from observe."));
                }
                true
            }
            ClickMethod::Mouse => false,
            ClickMethod::Auto => {
                // Fall back to invoke only when the pointer cannot reach it.
                let reachable = t.point.is_some()
                    && match (&t.element, &t.window) {
                        (Some(_), Some(w)) => {
                            let p = t.point.unwrap_or_default();
                            self.platform.window_at(p).ok().flatten() == Some(w.id) || w.foreground
                        }
                        _ => true,
                    };
                !reachable && can_invoke
            }
        };
        if use_invoke {
            let (r, node) = t
                .element
                .clone()
                .ok_or_else(|| ToolError::invalid("invoke needs a ref"))?;
            let mut intent = self.intent_for(ActionKind::Invoke, &t);
            intent.uses_input = false;
            if !self.gate(st, &intent, Some(node.rect), cx)? {
                return Self::dry_run_output(&intent.describe());
            }
            self.announce(st, &intent.describe(), Some(node.rect));
            self.platform
                .element_action(node.handle, &ElementAction::Invoke)?;
            return self.finish(
                st,
                format!(
                    "Invoked {} through UI Automation.",
                    Self::element_label(&r, &node)
                ),
                a.screenshot,
            );
        }

        let (point, covered) = self.pointer_point(&t)?;
        let mut intent = self.intent_for(kind, &t);
        intent.uses_input = true;
        let target_rect = t.element.as_ref().map(|(_, n)| n.rect).or(Some(Rect::new(
            point.x - 8,
            point.y - 8,
            16,
            16,
        )));
        if !self.gate(st, &intent, target_rect, cx)? {
            return Self::dry_run_output(&format!("{} {}", kind.as_str(), t.label));
        }
        self.uncover(&t, point, covered)?;
        self.announce(st, &intent.describe(), target_rect);
        let base = self.begin_input(st)?;
        let b = button(a.button);
        for m in &mods {
            self.send(st, base, InputEvent::Key { vk: *m, down: true })?;
        }
        self.send(st, base, InputEvent::MouseMove(point))?;
        for _ in 0..count {
            self.send(
                st,
                base,
                InputEvent::MouseButton {
                    button: b,
                    down: true,
                    at: point,
                },
            )?;
            self.send(
                st,
                base,
                InputEvent::MouseButton {
                    button: b,
                    down: false,
                    at: point,
                },
            )?;
        }
        for m in mods.iter().rev() {
            self.send(
                st,
                base,
                InputEvent::Key {
                    vk: *m,
                    down: false,
                },
            )?;
        }
        let verb = match (a.button, count) {
            (MouseButton::Left, 1) => "Clicked",
            (MouseButton::Left, 2) => "Double-clicked",
            (MouseButton::Left, _) => "Triple-clicked",
            (MouseButton::Right, _) => "Right-clicked",
            (MouseButton::Middle, _) => "Middle-clicked",
        };
        let at = if t.element.is_some() {
            format!(" at ({}, {})", point.x, point.y)
        } else {
            String::new()
        };
        self.finish(st, format!("{verb} {}{at}.", t.label), a.screenshot)
    }

    /// Focus an element before typing or pressing keys into it.
    fn focus_element(
        &self,
        st: &mut State,
        r: &str,
    ) -> ToolResult<(String, ElementNode, Option<crate::platform::WindowInfo>)> {
        let (r, node) = self.resolve_element(st, r)?;
        let wins = self.platform.windows()?;
        let window = self.window_of(&node, &wins);
        Ok((r, node, window))
    }

    pub(super) fn type_text(
        &self,
        st: &mut State,
        a: TypeArgs,
        cx: &mut Cx,
    ) -> ToolResult<ToolOutput> {
        if a.text.is_empty() && !a.submit {
            return Err(ToolError::invalid("text is empty"));
        }
        // Where the text goes.
        let (target, node, window) = match a.reference.as_deref() {
            Some(r) => {
                let (r, n, w) = self.focus_element(st, r)?;
                (Some(r), Some(n), w)
            }
            None => {
                let focused = self.platform.focused_element()?;
                let wins = self.platform.windows()?;
                // Unknown owner: judge by the foreground window, never by nothing.
                let w = focused
                    .as_ref()
                    .and_then(|n| self.window_of(n, &wins))
                    .or_else(|| wins.iter().find(|w| w.foreground).cloned());
                let r = focused.as_ref().map(|n| Self::element_ref(st, n));
                (r, focused, w)
            }
        };
        let label = match (&target, &node) {
            (Some(r), Some(n)) => Self::element_label(r, n),
            _ => "the focused window".to_string(),
        };
        if node.as_ref().is_some_and(|n| n.state.password) {
            cx.secret = true;
        }
        let kind = if a.method == TypeMethod::Value {
            ActionKind::SetValue
        } else {
            ActionKind::Type
        };
        let mut intent = Intent::new(kind);
        intent.app = window.as_ref().map(app_facts);
        intent.element = node.as_ref().map(element_facts);
        intent.text = Some(a.text.clone());
        intent.uses_input = a.method != TypeMethod::Value;
        if a.submit {
            intent.keys = vec![Combo {
                modifiers: vec![],
                key: keys::vk::RETURN,
            }];
        }
        let chars = a.text.chars().count();
        if !self.gate(st, &intent, node.as_ref().map(|n| n.rect), cx)? {
            return Self::dry_run_output(&format!("type {chars} characters into {label}"));
        }
        self.announce(st, &intent.describe(), node.as_ref().map(|n| n.rect));

        if a.method == TypeMethod::Value {
            let n = node.ok_or_else(|| {
                ToolError::not_found("no element has keyboard focus to set a value on")
                    .with_recovery("Pass ref.")
            })?;
            if !n.patterns.has(Patterns::VALUE) {
                return Err(ToolError::new(
                    ErrorCode::Unsupported,
                    format!("{label} has no value to set"),
                )
                .with_recovery("Use method=keys."));
            }
            if n.state.read_only == Some(true) {
                return Err(ToolError::new(
                    ErrorCode::Unsupported,
                    format!("{label} is read-only"),
                ));
            }
            let value = if a.replace || n.value.is_none() {
                a.text.clone()
            } else {
                format!("{}{}", n.value.clone().unwrap_or_default(), a.text)
            };
            self.platform
                .element_action(n.handle, &ElementAction::SetValue(value))?;
            let mut msg = format!("Set the value of {label} ({chars} characters).");
            if a.submit {
                let base = self.begin_input(st)?;
                self.tap(st, base, keys::vk::RETURN)?;
                msg.push_str(" Pressed Enter.");
            }
            return self.finish(st, msg, a.screenshot);
        }

        // Keyboard focus first, then real input.
        if let Some(n) = &node
            && !n.state.focused
        {
            if n.state.focusable {
                self.platform
                    .element_action(n.handle, &ElementAction::Focus)?;
            } else if let Some(p) = self.clickable_point(n, window.as_ref())? {
                let base = self.begin_input(st)?;
                self.send(st, base, InputEvent::MouseMove(p))?;
                self.send(
                    st,
                    base,
                    InputEvent::MouseButton {
                        button: Button::Left,
                        down: true,
                        at: p,
                    },
                )?;
                self.send(
                    st,
                    base,
                    InputEvent::MouseButton {
                        button: Button::Left,
                        down: false,
                        at: p,
                    },
                )?;
            }
        }
        let base = self.begin_input(st)?;
        if a.replace {
            self.clear_for_replace(st, base, node.as_ref())?;
        }
        let typed = match a.method {
            TypeMethod::Paste => {
                let saved = self.platform.clipboard_text().ok().flatten();
                self.platform.set_clipboard_text(&a.text)?;
                let paste = keys::parse_combo("ctrl+v").map_err(|e| ToolError::platform(e.0))?;
                let r = self.press_combo(st, base, &paste);
                // Let the app read the clipboard before restoring it.
                self.platform.sleep(Duration::from_millis(200));
                if let Some(s) = saved {
                    let _ = self.platform.set_clipboard_text(&s);
                }
                r?;
                chars
            }
            _ => self.send_text(st, base, &a.text)?,
        };
        let mut msg = format!(
            "{} {typed} characters into {label}.",
            if a.method == TypeMethod::Paste {
                "Pasted"
            } else {
                "Typed"
            }
        );
        if a.replace
            && let Some(now) = self.value_after_replace(node.as_ref(), &a.text)
        {
            let _ = write!(
                msg,
                " The field now reads {}, not just the new text.",
                crate::tree::quote(&now, 200)
            );
        }
        if a.submit {
            self.tap(st, base, keys::vk::RETURN)?;
            msg.push_str(" Pressed Enter.");
        }
        self.finish(st, msg, a.screenshot)
    }

    /// Empty a field before typing over it. The value pattern does it
    /// reliably (classic Win32 edit fields ignore Ctrl+A); Ctrl+A is the
    /// fallback where there is no value pattern or it did not take.
    fn clear_for_replace(
        &self,
        st: &mut State,
        base: u64,
        node: Option<&ElementNode>,
    ) -> ToolResult<()> {
        if let Some(n) = node
            && n.patterns.has(Patterns::VALUE)
            && n.state.read_only != Some(true)
            && self
                .platform
                .element_action(n.handle, &ElementAction::SetValue(String::new()))
                .is_ok()
        {
            // A password field's value cannot be read back: trust the call.
            let emptied = n.state.password
                || self
                    .platform
                    .element_refresh(n.handle)
                    .map(|r| r.value.is_none_or(|v| v.is_empty()))
                    .unwrap_or(false);
            if emptied {
                return Ok(());
            }
        }
        let all = keys::parse_combo("ctrl+a").map_err(|e| ToolError::platform(e.0))?;
        self.press_combo(st, base, &all)
    }

    /// After typing over a field: its value, if it is not the typed text
    /// (the app kept the old text, or reformatted the new). Typed input is
    /// processed asynchronously, so this waits briefly for it to arrive.
    /// Never for password fields, whose value Diving does not read.
    fn value_after_replace(&self, node: Option<&ElementNode>, text: &str) -> Option<String> {
        let n = node?;
        if n.state.password || !n.patterns.has(Patterns::VALUE) || text.chars().count() > 400 {
            return None;
        }
        let norm = |s: &str| s.replace("\r\n", "\n").replace('\r', "\n");
        let want = norm(text);
        let mut last = None;
        for i in 0..8 {
            if i > 0 {
                self.platform.sleep(Duration::from_millis(60));
            }
            let now = self.platform.element_refresh(n.handle).ok()?.value?;
            if norm(&now) == want {
                return None;
            }
            last = Some(now);
        }
        last
    }

    pub(super) fn key(&self, st: &mut State, a: KeyArgs, cx: &mut Cx) -> ToolResult<ToolOutput> {
        let combos = keys::parse_sequence(&a.keys).map_err(|e| {
            ToolError::invalid(format!("keys: {}", e.0)).with_recovery(
                "Write keys like \"enter\", \"ctrl+s\", \"alt+f4\" or \"ctrl+a, delete\".",
            )
        })?;
        let repeat = a.repeat.unwrap_or(1).clamp(1, 50);
        if a.reference.is_some() && a.window.is_some() {
            return Err(ToolError::invalid("give ref or window, not both"));
        }
        let mut focus_label = None;
        let (node, window) = if let Some(r) = a.reference.as_deref() {
            let (r, n, w) = self.focus_element(st, r)?;
            focus_label = Some(Self::element_label(&r, &n));
            (Some(n), w)
        } else if let Some(w) = a.window.as_deref() {
            let w = self.resolve_window(st, Some(w))?;
            focus_label = Some(self.window_label(st, &w));
            (None, Some(w))
        } else {
            let focused = self.platform.focused_element()?;
            let wins = self.platform.windows()?;
            let w = focused
                .as_ref()
                .and_then(|n| self.window_of(n, &wins))
                .or_else(|| wins.iter().find(|w| w.foreground).cloned());
            (focused, w)
        };
        let mut intent = Intent::new(ActionKind::Key);
        intent.app = window.as_ref().map(app_facts);
        intent.element = node.as_ref().map(element_facts);
        intent.keys = combos.clone();
        intent.uses_input = true;
        let names: Vec<String> = combos.iter().map(|c| c.canonical()).collect();
        if !self.gate(st, &intent, node.as_ref().map(|n| n.rect), cx)? {
            return Self::dry_run_output(&format!("press {}", names.join(", ")));
        }
        self.announce(st, &intent.describe(), node.as_ref().map(|n| n.rect));
        if a.reference.is_some() {
            if let Some(n) = &node
                && !n.state.focused
            {
                self.platform
                    .element_action(n.handle, &ElementAction::Focus)?;
            }
        } else if a.window.is_some()
            && let Some(w) = &window
            && !w.foreground
        {
            self.platform.window_action(w.id, WindowAction::Focus)?;
        }
        let base = self.begin_input(st)?;
        for _ in 0..repeat {
            for c in &combos {
                self.press_combo(st, base, c)?;
            }
        }
        let mut msg = format!("Pressed {}", names.join(", "));
        if repeat > 1 {
            let _ = write!(msg, " {repeat} times");
        }
        if let Some(l) = focus_label {
            let _ = write!(msg, " in {l}");
        }
        msg.push('.');
        self.finish(st, msg, a.screenshot)
    }

    pub(super) fn scroll(
        &self,
        st: &mut State,
        a: ScrollArgs,
        cx: &mut Cx,
    ) -> ToolResult<ToolOutput> {
        let amount = a.amount.unwrap_or(3).clamp(1, 50) as i32;
        let t = if a.reference.is_none() && a.x.is_none() && a.y.is_none() {
            let w = self.resolve_window(st, None)?;
            let wins = self.platform.windows()?;
            let c = w.rect.center();
            let mut r = self.resolve_target(
                st,
                &TargetArg {
                    reference: None,
                    x: Some(c.x as f64),
                    y: Some(c.y as f64),
                    space: crate::tools::Space::Screen,
                },
            )?;
            if r.window.is_none() {
                r.window = wins.into_iter().find(|x| x.id == w.id);
            }
            r
        } else {
            self.resolve_target(
                st,
                &TargetArg {
                    reference: a.reference.clone(),
                    x: a.x,
                    y: a.y,
                    space: a.space,
                },
            )?
        };
        let (point, covered) = self.pointer_point(&t)?;
        let mut intent = self.intent_for(ActionKind::Scroll, &t);
        intent.uses_input = true;
        let dir = match a.direction {
            Direction::Up => "up",
            Direction::Down => "down",
            Direction::Left => "left",
            Direction::Right => "right",
        };
        if !self.gate(st, &intent, t.element.as_ref().map(|(_, n)| n.rect), cx)? {
            return Self::dry_run_output(&format!("scroll {dir} {amount} over {}", t.label));
        }
        self.uncover(&t, point, covered)?;
        self.announce(
            st,
            &intent.describe(),
            t.element.as_ref().map(|(_, n)| n.rect),
        );
        let base = self.begin_input(st)?;
        let (delta, horizontal) = match a.direction {
            Direction::Up => (120, false),
            Direction::Down => (-120, false),
            Direction::Right => (120, true),
            Direction::Left => (-120, true),
        };
        for _ in 0..amount {
            self.send(
                st,
                base,
                InputEvent::Wheel {
                    at: point,
                    delta,
                    horizontal,
                },
            )?;
            self.platform.sleep(Duration::from_millis(15));
        }
        self.finish(
            st,
            format!(
                "Scrolled {dir} {amount} notch{} over {}.",
                if amount == 1 { "" } else { "es" },
                t.label
            ),
            a.screenshot,
        )
    }

    pub(super) fn drag(&self, st: &mut State, a: DragArgs, cx: &mut Cx) -> ToolResult<ToolOutput> {
        let from = self
            .resolve_target(
                st,
                &TargetArg {
                    reference: a.from_ref.clone(),
                    x: a.from_x,
                    y: a.from_y,
                    space: a.space,
                },
            )
            .map_err(|e| ToolError {
                message: format!("from: {}", e.message),
                ..e
            })?;
        let to = self
            .resolve_target(
                st,
                &TargetArg {
                    reference: a.to_ref.clone(),
                    x: a.to_x,
                    y: a.to_y,
                    space: a.space,
                },
            )
            .map_err(|e| ToolError {
                message: format!("to: {}", e.message),
                ..e
            })?;
        let (p0, covered) = self.pointer_point(&from)?;
        let p1 = to.point.ok_or_else(|| {
            ToolError::not_found(format!("{} has no visible point on screen", to.label))
        })?;
        // Both ends must be allowed.
        let mut intent = self.intent_for(ActionKind::Drag, &from);
        intent.uses_input = true;
        let mut end = self.intent_for(ActionKind::Drag, &to);
        end.uses_input = true;
        if let crate::policy::Decision::Deny(reason) = st.policy.evaluate(&end) {
            cx.decision = Some("denied");
            return Err(ToolError::new(
                ErrorCode::DeniedByPolicy,
                format!("Not allowed: {reason}."),
            ));
        }
        if !self.gate(st, &intent, from.element.as_ref().map(|(_, n)| n.rect), cx)? {
            return Self::dry_run_output(&format!("drag from {} to {}", from.label, to.label));
        }
        self.uncover(&from, p0, covered)?;
        self.announce(
            st,
            &intent.describe(),
            from.element.as_ref().map(|(_, n)| n.rect),
        );
        let base = self.begin_input(st)?;
        let b = button(a.button);
        self.send(st, base, InputEvent::MouseMove(p0))?;
        self.send(
            st,
            base,
            InputEvent::MouseButton {
                button: b,
                down: true,
                at: p0,
            },
        )?;
        self.platform.sleep(Duration::from_millis(60));
        let steps = 12;
        for i in 1..=steps {
            let p = Point::new(
                p0.x + (p1.x - p0.x) * i / steps,
                p0.y + (p1.y - p0.y) * i / steps,
            );
            self.send(st, base, InputEvent::MouseMove(p))?;
            self.platform.sleep(Duration::from_millis(15));
        }
        self.platform.sleep(Duration::from_millis(60));
        self.send(
            st,
            base,
            InputEvent::MouseButton {
                button: b,
                down: false,
                at: p1,
            },
        )?;
        self.finish(
            st,
            format!("Dragged from {} to {}.", from.label, to.label),
            a.screenshot,
        )
    }

    pub(super) fn move_mouse(
        &self,
        st: &mut State,
        a: MoveArgs,
        cx: &mut Cx,
    ) -> ToolResult<ToolOutput> {
        let t = self.resolve_target(
            st,
            &TargetArg {
                reference: a.reference.clone(),
                x: a.x,
                y: a.y,
                space: a.space,
            },
        )?;
        let (point, covered) = self.pointer_point(&t)?;
        let mut intent = self.intent_for(ActionKind::Hover, &t);
        intent.uses_input = true;
        if !self.gate(st, &intent, t.element.as_ref().map(|(_, n)| n.rect), cx)? {
            return Self::dry_run_output(&format!("move the pointer to {}", t.label));
        }
        self.uncover(&t, point, covered)?;
        let base = self.begin_input(st)?;
        self.send(st, base, InputEvent::MouseMove(point))?;
        self.finish(
            st,
            format!("Moved the pointer to {}.", t.label),
            a.screenshot,
        )
    }

    pub(super) fn element(
        &self,
        st: &mut State,
        a: ElementArgs,
        cx: &mut Cx,
    ) -> ToolResult<ToolOutput> {
        let (r, node) = self.resolve_element(st, &a.reference)?;
        let (action, kind) = match a.action {
            ElementActionArg::Invoke => (ElementAction::Invoke, ActionKind::Invoke),
            ElementActionArg::Toggle => (ElementAction::Toggle, ActionKind::Toggle),
            ElementActionArg::Select => (ElementAction::Select, ActionKind::Select),
            ElementActionArg::Expand => (ElementAction::Expand, ActionKind::Expand),
            ElementActionArg::Collapse => (ElementAction::Collapse, ActionKind::Collapse),
            ElementActionArg::SetValue => {
                let v = a
                    .value
                    .clone()
                    .ok_or_else(|| ToolError::invalid("set_value needs value"))?;
                (ElementAction::SetValue(v), ActionKind::SetValue)
            }
            ElementActionArg::Focus => (ElementAction::Focus, ActionKind::Focus),
            ElementActionArg::ScrollIntoView => {
                (ElementAction::ScrollIntoView, ActionKind::ScrollIntoView)
            }
        };
        let label = Self::element_label(&r, &node);
        if !element_action_supported(&node, &action) {
            let can = node.patterns.actions();
            return Err(ToolError::new(
                ErrorCode::Unsupported,
                format!("{label} does not support {}", action.name()),
            )
            .with_recovery(if can.is_empty() {
                "It has no UI Automation actions; use click (pointer) instead.".to_string()
            } else {
                format!("It supports: {}. Or use click.", can.join(", "))
            }));
        }
        if node.state.password {
            cx.secret = true;
        }
        let wins = self.platform.windows()?;
        let window = self.window_of(&node, &wins);
        let mut intent = Intent::new(kind);
        intent.app = window.as_ref().map(app_facts);
        intent.element = Some(element_facts(&node));
        if let ElementAction::SetValue(v) = &action {
            intent.text = Some(v.clone());
        }
        if !self.gate(st, &intent, Some(node.rect), cx)? {
            return Self::dry_run_output(&format!("{} {label}", action.name()));
        }
        self.announce(st, &intent.describe(), Some(node.rect));
        self.platform.element_action(node.handle, &action)?;
        self.finish(
            st,
            format!("Did {} on {label}.", action.name()),
            a.screenshot,
        )
    }

    pub(super) fn window(
        &self,
        st: &mut State,
        a: WindowArgs,
        cx: &mut Cx,
    ) -> ToolResult<ToolOutput> {
        let w = self.resolve_window(st, Some(&a.window))?;
        let (action, kind) = match a.action {
            WindowActionArg::Focus => (WindowAction::Focus, ActionKind::WindowFocus),
            WindowActionArg::Minimize => (WindowAction::Minimize, ActionKind::WindowMinimize),
            WindowActionArg::Maximize => (WindowAction::Maximize, ActionKind::WindowMaximize),
            WindowActionArg::Restore => (WindowAction::Restore, ActionKind::WindowRestore),
            WindowActionArg::Close => (WindowAction::Close, ActionKind::WindowClose),
            WindowActionArg::Move => {
                if a.x.is_none() && a.y.is_none() && a.width.is_none() && a.height.is_none() {
                    return Err(ToolError::invalid("move needs x, y, width or height"));
                }
                let r = Rect::new(
                    a.x.unwrap_or(w.rect.x),
                    a.y.unwrap_or(w.rect.y),
                    a.width.unwrap_or(w.rect.w).max(1),
                    a.height.unwrap_or(w.rect.h).max(1),
                );
                (WindowAction::Move(r), ActionKind::WindowMove)
            }
        };
        let label = self.window_label(st, &w);
        let mut intent = Intent::new(kind);
        intent.app = Some(app_facts(&w));
        if !self.gate(st, &intent, Some(w.rect), cx)? {
            return Self::dry_run_output(&format!("{} {label}", kind.as_str()));
        }
        self.announce(st, &intent.describe(), None);
        self.platform.window_action(w.id, action)?;
        let done = match a.action {
            WindowActionArg::Focus => "Brought to the front",
            WindowActionArg::Minimize => "Minimized",
            WindowActionArg::Maximize => "Maximized",
            WindowActionArg::Restore => "Restored",
            WindowActionArg::Close => "Asked to close",
            WindowActionArg::Move => "Moved",
        };
        self.finish(st, format!("{done} {label}."), false)
    }

    pub(super) fn launch(
        &self,
        st: &mut State,
        a: LaunchArgs,
        cx: &mut Cx,
    ) -> ToolResult<ToolOutput> {
        let program = a.program.trim().to_string();
        if program.is_empty() {
            return Err(ToolError::invalid("program is empty"));
        }
        let mut intent = Intent::new(ActionKind::Launch);
        intent.program = Some(program.clone());
        intent.arguments = Some(a.args.join(" "));
        if !self.gate(st, &intent, None, cx)? {
            return Self::dry_run_output(&intent.describe());
        }
        self.announce(st, &intent.describe(), None);
        let before: Vec<i64> = self.platform.windows()?.iter().map(|w| w.id).collect();
        let launched = self.platform.launch(&LaunchRequest {
            target: program.clone(),
            args: a.args.clone(),
            cwd: a.cwd.clone(),
        })?;
        let mut msg = match launched.pid {
            Some(pid) => format!("Started {program} (process {pid})."),
            None => format!("Opened {program}."),
        };
        if a.wait.unwrap_or(true) {
            let start = self.platform.now();
            let mut found = None;
            while self.platform.now().duration_since(start) < Duration::from_secs(10) {
                if self.safety.is_stopped() {
                    return Err(super::stopped_error(&self.safety));
                }
                let wins = self.platform.windows()?;
                let new: Vec<_> = wins.iter().filter(|w| !before.contains(&w.id)).collect();
                let pick = new
                    .iter()
                    .find(|w| launched.pid.is_some_and(|p| p == w.pid))
                    .or_else(|| new.iter().find(|w| w.foreground))
                    .or_else(|| new.first());
                if let Some(w) = pick {
                    found = Some((*w).clone());
                    break;
                }
                self.platform.sleep(Duration::from_millis(250));
            }
            match found {
                Some(w) => {
                    let l = self.window_label(st, &w);
                    let _ = write!(msg, " New window: {l}.");
                }
                None => msg.push_str(" No new window appeared within 10 s (it may have reused an open window; call windows)."),
            }
        }
        self.finish(st, msg, false)
    }

    pub(super) fn clipboard(
        &self,
        st: &mut State,
        a: ClipboardArgs,
        cx: &mut Cx,
    ) -> ToolResult<ToolOutput> {
        match a.action {
            ClipboardAction::Read => {
                let intent = Intent::new(ActionKind::ClipboardRead);
                if !self.gate(st, &intent, None, cx)? {
                    return Self::dry_run_output("read the clipboard");
                }
                cx.secret = true;
                match self.platform.clipboard_text()? {
                    None => Ok(ToolOutput::text("The clipboard holds no text.")),
                    Some(t) => {
                        let n = t.chars().count();
                        let shown: String = t.chars().take(20_000).collect();
                        Ok(ToolOutput::text(format!(
                            "Clipboard text ({n} characters):\n{shown}"
                        )))
                    }
                }
            }
            ClipboardAction::Write => {
                let text = a
                    .text
                    .ok_or_else(|| ToolError::invalid("write needs text"))?;
                let mut intent = Intent::new(ActionKind::ClipboardWrite);
                intent.text = Some(text.clone());
                if !self.gate(st, &intent, None, cx)? {
                    return Self::dry_run_output("replace the clipboard text");
                }
                self.platform.set_clipboard_text(&text)?;
                Ok(ToolOutput::text(format!(
                    "Put {} characters on the clipboard.",
                    text.chars().count()
                )))
            }
        }
    }

    pub(super) fn batch(&self, st: &mut State, a: BatchArgs) -> ToolResult<ToolOutput> {
        if a.steps.is_empty() {
            return Err(ToolError::invalid("steps is empty"));
        }
        if a.steps.len() > 50 {
            return Err(ToolError::invalid("at most 50 steps"));
        }
        let stop_on_error = a.stop_on_error.unwrap_or(true);
        let mut text = String::new();
        let mut image = None;
        let mut failed = 0;
        for (i, step) in a.steps.into_iter().enumerate() {
            if step.tool == "batch" {
                return Err(ToolError::invalid("a batch cannot contain another batch"));
            }
            let out = self.audited(st, &step.tool, step.args, 1);
            let _ = writeln!(
                text,
                "{}. {}: {}",
                i + 1,
                step.tool,
                out.text.replace('\n', "\n   ")
            );
            if out.image.is_some() {
                image = out.image;
            }
            if out.is_error {
                failed += 1;
                if stop_on_error {
                    let _ = writeln!(text, "Stopped at step {} because it failed.", i + 1);
                    return Ok(ToolOutput {
                        text: text.trim_end().to_string(),
                        image,
                        is_error: true,
                    });
                }
            }
        }
        Ok(ToolOutput {
            text: text.trim_end().to_string(),
            image,
            is_error: failed > 0,
        })
    }
}
