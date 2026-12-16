//! Tools that look: observe, screenshot, find, read, windows, status, wait.

use super::{Cx, EncodedImage, Engine, State, ToolOutput, app_facts};
use crate::error::{ErrorCode, ToolError, ToolResult};
use crate::geometry::{self, Rect};
use crate::image::Image;
use crate::tools::{
    FindArgs, ObserveArgs, ReadArgs, ScreenshotArgs, WaitArgs, WaitUntil, WindowsArgs,
};
use crate::tree::{self, ElementNode, ElementQuery, OutlineMode, OutlineOptions, Role};
use std::fmt::Write as _;
use std::time::Duration;

const POLL: Duration = Duration::from_millis(250);

fn parse_role(s: Option<&str>) -> ToolResult<Option<Role>> {
    match s.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(r) => Role::parse(r).map(Some).ok_or_else(|| {
            ToolError::invalid(format!("unknown role \"{r}\"")).with_recovery(
                "Use a role as observe prints it: button, edit, link, checkbox, radio, combobox, list, listitem, menuitem, tab, tree, treeitem, text, document, window, …",
            )
        }),
    }
}

impl Engine {
    pub(super) fn observe(&self, st: &mut State, a: ObserveArgs) -> ToolResult<ToolOutput> {
        let win = self.resolve_window(st, a.window.as_deref())?;
        if let Err(why) = st.policy.check_observe(&app_facts(&win)) {
            return Err(ToolError::new(
                ErrorCode::DeniedByPolicy,
                format!("Not shown: {why}."),
            ));
        }
        let max_elements = a.max_elements.unwrap_or(300).clamp(1, 5000);
        let tree = self.tree_of(&win, (max_elements * 4).clamp(2000, 20_000))?;
        let want_shot = a.screenshot.unwrap_or(false) || a.marks.unwrap_or(false);

        // The screenshot first, so bounds can be given in its pixels.
        let mut image: Option<EncodedImage> = None;
        let mut notes = Vec::new();
        let mut region = Rect::default();
        if want_shot {
            let (_, desk) = self.desktop()?;
            region = win
                .rect
                .intersect(&desk)
                .ok_or_else(|| ToolError::invalid("the window is off screen"))?;
            image = Some(self.capture_view(st, region, None, &[], &mut notes)?);
        }
        let opts = OutlineOptions {
            mode: a.mode.unwrap_or(OutlineMode::Full),
            max_elements,
            include_offscreen: a.include_offscreen.unwrap_or(false),
            bounds: a.bounds.unwrap_or(false),
            image_map: if want_shot { st.last_map } else { None },
            ..Default::default()
        };
        let outline = tree::render_outline(std::slice::from_ref(&tree), &opts, &mut |n| {
            Self::element_ref(st, n)
        });
        if a.marks.unwrap_or(false) {
            // Redraw with labels on the interactive elements.
            let marks: Vec<(String, Rect)> = outline
                .marks
                .iter()
                .filter(|(r, _)| st.elements.get(r).is_some_and(|e| e.interactive))
                .cloned()
                .collect();
            image = Some(self.capture_view(st, region, None, &marks, &mut Vec::new())?);
        }

        let mut text = String::new();
        let label = self.window_label(st, &win);
        let mut flags = Vec::new();
        if win.foreground {
            flags.push("foreground");
        }
        if win.minimized {
            flags.push("minimized");
        }
        if win.maximized {
            flags.push("maximized");
        }
        let _ = writeln!(
            text,
            "Window {label}, {}x{} at ({}, {}){}",
            win.rect.w,
            win.rect.h,
            win.rect.x,
            win.rect.y,
            if flags.is_empty() {
                String::new()
            } else {
                format!(" [{}]", flags.join(", "))
            }
        );
        let fw = self.framework_of(st, &win);
        if fw != crate::framework::Framework::Win32 {
            let _ = write!(text, "UI toolkit: {}.", fw.name());
            if outline.printed < 10
                && let Some(h) = fw.hint()
            {
                let _ = write!(text, " {h}");
            }
            text.push('\n');
        }
        text.push_str(&outline.text);
        if outline.printed == 0 {
            text.push_str("(no elements: the window exposes no accessible UI; use screenshot and coordinates)\n");
        }
        if outline.offscreen_skipped > 0 {
            let _ = writeln!(
                text,
                "({} elements scrolled out of view not shown; include_offscreen=true lists them)",
                outline.offscreen_skipped
            );
        }
        // Other windows, briefly.
        let wins = self.platform.windows()?;
        let others: Vec<String> = wins
            .iter()
            .filter(|w| w.id != win.id && !w.minimized)
            .take(8)
            .map(|w| self.window_label(st, w))
            .collect();
        if !others.is_empty() {
            let _ = writeln!(text, "Other windows: {}", others.join("; "));
        }
        if let Some(img) = &image {
            let _ = writeln!(
                text,
                "{}",
                Self::describe_capture(img, region, "this window", &notes)
            );
        }
        Ok(ToolOutput {
            text: text.trim_end().to_string(),
            image,
            is_error: false,
        })
    }

    pub(super) fn screenshot(&self, st: &mut State, a: ScreenshotArgs) -> ToolResult<ToolOutput> {
        let (displays, _) = self.desktop()?;
        let given = [a.window.is_some(), a.display.is_some(), a.region.is_some()]
            .iter()
            .filter(|b| **b)
            .count();
        if given > 1 {
            return Err(ToolError::invalid(
                "give at most one of window, display and region",
            ));
        }
        let mut marks_window = None;
        let (region, what) = if let Some(w) = a.window.as_deref() {
            let win = self.resolve_window(st, Some(w))?;
            if let Err(why) = st.policy.check_observe(&app_facts(&win)) {
                return Err(ToolError::new(
                    ErrorCode::DeniedByPolicy,
                    format!("Not shown: {why}."),
                ));
            }
            let what = format!("window {}", self.window_label(st, &win));
            let r = win.rect;
            marks_window = Some(win);
            (r, what)
        } else if let Some(n) = a.display {
            let d = displays.iter().find(|d| d.index == n).ok_or_else(|| {
                ToolError::invalid(format!(
                    "there is no display {n}; there are {}",
                    displays.len()
                ))
            })?;
            (d.rect, format!("display {n}"))
        } else if let Some(r) = a.region {
            (
                Rect::new(r.x, r.y, r.width, r.height),
                "the region".to_string(),
            )
        } else {
            self.default_region(st)?
        };
        let mut marks = Vec::new();
        if a.marks.unwrap_or(false) {
            let win = match marks_window {
                Some(w) => w,
                None => self.resolve_window(st, None)?,
            };
            if !self.is_hidden(st, &win) {
                let tree = self.tree_of(&win, 4000)?;
                let opts = OutlineOptions {
                    mode: OutlineMode::Interactive,
                    max_elements: 400,
                    ..Default::default()
                };
                let outline = tree::render_outline(std::slice::from_ref(&tree), &opts, &mut |n| {
                    Self::element_ref(st, n)
                });
                marks = outline.marks;
            }
        }
        let mut notes = Vec::new();
        let img = self.capture_view(st, region, a.format, &marks, &mut notes)?;
        let region = st.last_map.map(|m| m.region).unwrap_or(region);
        let mut text = Self::describe_capture(&img, region, &what, &notes);
        if !marks.is_empty() {
            text.push_str(" Labels show element refs.");
        }
        if displays.len() > 1 && a.display.is_none() && a.window.is_none() && a.region.is_none() {
            let _ = write!(text, " Other displays: {}.", displays.len() - 1);
        }
        Ok(ToolOutput {
            text,
            image: Some(img),
            is_error: false,
        })
    }

    pub(super) fn find(&self, st: &mut State, a: FindArgs) -> ToolResult<ToolOutput> {
        let q = ElementQuery {
            name: a.name.clone().filter(|s| !s.trim().is_empty()),
            exact: a.exact.unwrap_or(false),
            role: parse_role(a.role.as_deref())?,
            automation_id: a.automation_id.clone().filter(|s| !s.is_empty()),
            text: a.text.clone().filter(|s| !s.trim().is_empty()),
            class_name: a.class_name.clone().filter(|s| !s.is_empty()),
            enabled_only: false,
        };
        if q.is_empty() {
            return Err(ToolError::invalid(
                "give at least one of name, role, text, automation_id or class_name",
            ));
        }
        let limit = a.limit.unwrap_or(20).clamp(1, 500);
        let targets = if a.all_windows.unwrap_or(false) {
            self.platform
                .windows()?
                .into_iter()
                .filter(|w| !w.minimized && !self.is_hidden(st, w))
                .take(12)
                .collect()
        } else {
            let w = self.resolve_window(st, a.window.as_deref())?;
            if let Err(why) = st.policy.check_observe(&app_facts(&w)) {
                return Err(ToolError::new(
                    ErrorCode::DeniedByPolicy,
                    format!("Not shown: {why}."),
                ));
            }
            vec![w]
        };
        let mut lines = Vec::new();
        let mut errors = Vec::new();
        for w in &targets {
            let tree = match self.tree_of(w, 20_000) {
                Ok(t) => t,
                Err(e) => {
                    errors.push(format!("{}: {}", w.process, e.message));
                    continue;
                }
            };
            let wl = self.window_label(st, w);
            let hits = tree::find(
                std::slice::from_ref(&tree),
                &q,
                limit.saturating_sub(lines.len()),
                a.include_offscreen.unwrap_or(false),
            );
            let found: Vec<(ElementNode, Vec<String>)> =
                hits.into_iter().map(|f| (f.node.clone(), f.path)).collect();
            for (n, path) in found {
                let r = Self::element_ref(st, &n);
                let mut line = format!("- {}", Self::element_label(&r, &n));
                if !n.state.enabled {
                    line.push_str(" [disabled]");
                }
                if let Some(parent) = path.last() {
                    let _ = write!(line, " in {parent}");
                }
                if targets.len() > 1 {
                    let _ = write!(line, " — {wl}");
                }
                lines.push(line);
            }
            if lines.len() >= limit {
                break;
            }
        }
        let scope = if targets.len() == 1 {
            self.window_label(st, &targets[0])
        } else {
            format!("{} windows", targets.len())
        };
        let mut text = if lines.is_empty() {
            format!(
                "No element matches {} in {scope}. Try a shorter name, another role, or observe the window.",
                q.describe()
            )
        } else {
            format!(
                "{} match{} for {} in {scope}:\n{}",
                lines.len(),
                if lines.len() == 1 { "" } else { "es" },
                q.describe(),
                lines.join("\n")
            )
        };
        if !errors.is_empty() {
            let _ = write!(text, "\nCould not read: {}", errors.join("; "));
        }
        Ok(ToolOutput::text(text))
    }

    pub(super) fn read(&self, st: &mut State, a: ReadArgs, cx: &mut Cx) -> ToolResult<ToolOutput> {
        let max_chars = a.max_chars.unwrap_or(20_000).clamp(1, 1_000_000);
        if a.ocr.unwrap_or(false) {
            return self.read_ocr(st, &a);
        }
        if a.region.is_some() {
            return Err(ToolError::invalid("region works with ocr=true"));
        }
        if let Some(r) = a.reference.as_deref() {
            let (r, node) = self.resolve_element(st, r)?;
            let wins = self.platform.windows()?;
            if let Some(w) = self.window_of(&node, &wins)
                && let Err(why) = st.policy.check_observe(&app_facts(&w))
            {
                return Err(ToolError::new(
                    ErrorCode::DeniedByPolicy,
                    format!("Not shown: {why}."),
                ));
            }
            if node.state.password {
                cx.secret = true;
                return Err(ToolError::new(
                    ErrorCode::DeniedByPolicy,
                    format!(
                        "{} is a password field; Diving never reads password fields.",
                        Self::element_label(&r, &node)
                    ),
                ));
            }
            let text = self.platform.element_text(node.handle, max_chars + 1)?;
            let n = text.chars().count();
            let shown: String = text.chars().take(max_chars).collect();
            let more = if n > max_chars {
                format!(" (first {max_chars} shown; pass a larger max_chars for more)")
            } else {
                String::new()
            };
            return Ok(ToolOutput::text(format!(
                "Text of {} — {} characters{more}:\n{shown}",
                Self::element_label(&r, &node),
                n.min(max_chars)
            )));
        }
        // All text of a window, as a full outline with long values.
        let win = self.resolve_window(st, a.window.as_deref())?;
        if let Err(why) = st.policy.check_observe(&app_facts(&win)) {
            return Err(ToolError::new(
                ErrorCode::DeniedByPolicy,
                format!("Not shown: {why}."),
            ));
        }
        let tree = self.tree_of(&win, 20_000)?;
        let opts = OutlineOptions {
            mode: OutlineMode::Full,
            max_elements: 3000,
            max_name: 1000,
            max_value: 4000,
            ..Default::default()
        };
        let outline = tree::render_outline(std::slice::from_ref(&tree), &opts, &mut |n| {
            Self::element_ref(st, n)
        });
        let mut body: String = outline.text.chars().take(max_chars).collect();
        if outline.text.chars().count() > max_chars {
            let _ = write!(body, "\n… cut at {max_chars} characters");
        }
        let label = self.window_label(st, &win);
        Ok(ToolOutput::text(format!("Text of window {label}:\n{body}")))
    }

    fn read_ocr(&self, st: &mut State, a: &ReadArgs) -> ToolResult<ToolOutput> {
        let (region, what) = if let Some(r) = a.region {
            (
                Rect::new(r.x, r.y, r.width, r.height),
                "the region".to_string(),
            )
        } else if let Some(r) = a.reference.as_deref() {
            let (r, node) = self.resolve_element(st, r)?;
            (node.rect, Self::element_label(&r, &node))
        } else {
            let w = self.resolve_window(st, a.window.as_deref())?;
            if let Err(why) = st.policy.check_observe(&app_facts(&w)) {
                return Err(ToolError::new(
                    ErrorCode::DeniedByPolicy,
                    format!("Not shown: {why}."),
                ));
            }
            let what = format!("window {}", self.window_label(st, &w));
            (w.rect, what)
        };
        let (_, desk) = self.desktop()?;
        let region = region
            .intersect(&desk)
            .ok_or_else(|| ToolError::invalid("that area is outside the screen"))?;
        let mut img: Image = self.platform.capture(region)?;
        let wins = self.platform.windows()?;
        let mut notes = Vec::new();
        self.mask_private(st, &mut img, region, &wins, &mut notes);
        let lines = self.platform.ocr(&img)?;
        st.texts.clear();
        let mut text = format!(
            "Text recognised in {what} ({} lines). Refs like t1 work with click, move_mouse, scroll and drag:",
            lines.len()
        );
        for l in lines {
            let screen = l.rect.translate(region.x, region.y);
            let key = format!("{},{},{},{}", screen.x, screen.y, screen.w, screen.h);
            let r = st.texts.assign(&key, screen);
            let _ = write!(text, "\n- {r}: {}", tree::quote(&l.text, 500));
        }
        if !notes.is_empty() {
            let _ = write!(text, "\nNote: {}.", notes.join("; "));
        }
        Ok(ToolOutput::text(text))
    }

    pub(super) fn list_windows(&self, st: &mut State, a: WindowsArgs) -> ToolResult<ToolOutput> {
        let (displays, _) = self.desktop()?;
        let mut text = String::from("Displays:");
        for d in &displays {
            let _ = write!(
                text,
                "\n- display {}: {}x{} at ({}, {}), scale {}%{}",
                d.index,
                d.rect.w,
                d.rect.h,
                d.rect.x,
                d.rect.y,
                (d.scale * 100.0).round(),
                if d.primary { ", primary" } else { "" }
            );
        }
        let wins = self.platform.windows()?;
        let filter = a
            .filter
            .as_deref()
            .map(str::to_lowercase)
            .filter(|f| !f.trim().is_empty());
        text.push_str("\nWindows, front to back:");
        let mut n = 0;
        for w in &wins {
            let hidden = self.is_hidden(st, w);
            if let Some(f) = &filter {
                let hay = if hidden {
                    w.process.to_lowercase()
                } else {
                    format!("{} {}", w.title, w.process).to_lowercase()
                };
                if !hay.contains(f.as_str()) {
                    continue;
                }
            }
            n += 1;
            let label = self.window_label(st, w);
            let mut flags = Vec::new();
            if w.foreground {
                flags.push("foreground");
            }
            if w.minimized {
                flags.push("minimized");
            }
            if w.maximized {
                flags.push("maximized");
            }
            if w.elevated {
                flags.push("administrator");
            }
            let display = Self::display_for(&displays, &w.rect)
                .map(|d| d.index)
                .unwrap_or(0);
            let _ = write!(
                text,
                "\n- {label}, {}x{} at ({}, {}) on display {display}{}",
                w.rect.w,
                w.rect.h,
                w.rect.x,
                w.rect.y,
                if flags.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", flags.join(", "))
                }
            );
        }
        if n == 0 {
            text.push_str("\n(none)");
        }
        Ok(ToolOutput::text(text))
    }

    pub(super) fn status(&self, st: &mut State) -> ToolResult<ToolOutput> {
        let cfg = st.cfg().clone();
        let mut t = format!(
            "Diving {} — profile \"{}\"{}{}.",
            env!("CARGO_PKG_VERSION"),
            cfg.policy.profile.as_str(),
            if cfg.policy.dry_run {
                ", dry run (actions are only described)"
            } else {
                ""
            },
            if cfg.policy.allow_input {
                ""
            } else {
                ", real mouse and keyboard input off"
            },
        );
        let _ = write!(
            t,
            "\nStopped: {}",
            if self.safety.is_stopped() {
                format!(
                    "YES ({}). Only the user can resume, from the Diving tray icon or with `diving resume`.",
                    self.safety.stop_reason()
                )
            } else {
                "no".to_string()
            }
        );
        let mut ways = Vec::new();
        if cfg.stop.double_escape {
            ways.push("Esc twice".to_string());
        }
        if !cfg.stop.hotkey.is_empty() {
            ways.push(cfg.stop.hotkey.clone());
        }
        let _ = write!(
            t,
            "\nEmergency stop: {} ({})",
            if self.safety.hooks_alive() {
                "armed"
            } else {
                "not armed yet (it arms on the first action)"
            },
            ways.join(", ")
        );
        let desk = match self.platform.desktop_state() {
            crate::platform::DesktopState::Normal => "normal",
            crate::platform::DesktopState::Locked => "locked",
            crate::platform::DesktopState::Secure => "secure screen showing",
        };
        let _ = write!(t, "\nDesktop: {desk}");
        if let Ok(w) = self.resolve_window(st, None) {
            let l = self.window_label(st, &w);
            let _ = write!(t, "\nForeground: {l}");
        }
        let _ = write!(t, "\nClient: {}", st.client);
        if self.audit.is_enabled() {
            let _ = write!(t, "\nAudit log: {}", self.audit.path().display());
        }
        Ok(ToolOutput::text(t))
    }

    pub(super) fn wait(&self, st: &mut State, a: WaitArgs) -> ToolResult<ToolOutput> {
        let start = self.platform.now();
        let Some(until) = a.until else {
            let secs = a
                .seconds
                .ok_or_else(|| ToolError::invalid("give seconds, or until with a condition"))?;
            if !(0.0..=30.0).contains(&secs) || !secs.is_finite() {
                return Err(ToolError::invalid("seconds must be between 0 and 30"));
            }
            let end = Duration::from_secs_f64(secs);
            while self.platform.now().duration_since(start) < end {
                if self.safety.is_stopped() {
                    return Err(super::stopped_error(&self.safety));
                }
                let left = end.saturating_sub(self.platform.now().duration_since(start));
                self.platform.sleep(left.min(Duration::from_millis(100)));
            }
            return Ok(ToolOutput::text(format!("Waited {secs} s.")));
        };
        let timeout = a.timeout.unwrap_or(10.0);
        if !(0.0..=60.0).contains(&timeout) || !timeout.is_finite() {
            return Err(ToolError::invalid(
                "timeout must be between 0 and 60 seconds",
            ));
        }
        let timeout = Duration::from_secs_f64(timeout);
        let mut baseline: Option<(Rect, Image)> = None;
        let mut previous: Option<Image> = None;
        loop {
            if self.safety.is_stopped() {
                return Err(super::stopped_error(&self.safety));
            }
            let elapsed = self.platform.now().duration_since(start);
            match until {
                WaitUntil::Element | WaitUntil::Gone => {
                    let q = ElementQuery {
                        name: a.name.clone().filter(|s| !s.trim().is_empty()),
                        role: parse_role(a.role.as_deref())?,
                        text: a.text.clone().filter(|s| !s.trim().is_empty()),
                        automation_id: a.automation_id.clone().filter(|s| !s.is_empty()),
                        ..Default::default()
                    };
                    if q.is_empty() {
                        return Err(ToolError::invalid(
                            "until=element/gone needs name, role, text or automation_id",
                        ));
                    }
                    let w = self.resolve_window(st, a.window.as_deref())?;
                    if let Err(why) = st.policy.check_observe(&app_facts(&w)) {
                        return Err(ToolError::new(
                            ErrorCode::DeniedByPolicy,
                            format!("Not shown: {why}."),
                        ));
                    }
                    let found = match self.tree_of(&w, 20_000) {
                        Ok(tree) => tree::find(std::slice::from_ref(&tree), &q, 1, false)
                            .first()
                            .map(|f| f.node.clone()),
                        Err(_) => None,
                    };
                    match (until, found) {
                        (WaitUntil::Element, Some(n)) => {
                            let r = Self::element_ref(st, &n);
                            return Ok(ToolOutput::text(format!(
                                "{} appeared after {:.1} s.",
                                Self::element_label(&r, &n),
                                elapsed.as_secs_f64()
                            )));
                        }
                        (WaitUntil::Gone, None) => {
                            return Ok(ToolOutput::text(format!(
                                "{} is gone after {:.1} s.",
                                q.describe(),
                                elapsed.as_secs_f64()
                            )));
                        }
                        _ => {}
                    }
                }
                WaitUntil::Window => {
                    let needle = a
                        .window
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            ToolError::invalid(
                                "until=window needs window: part of the title or program name",
                            )
                        })?;
                    if let Ok(w) = self.resolve_window(st, Some(needle)) {
                        let l = self.window_label(st, &w);
                        return Ok(ToolOutput::text(format!(
                            "Window {l} is open (after {:.1} s).",
                            elapsed.as_secs_f64()
                        )));
                    }
                }
                WaitUntil::Change | WaitUntil::Idle => {
                    let region = match &baseline {
                        Some((r, _)) => *r,
                        None => match a.window.as_deref() {
                            Some(w) => self.resolve_window(st, Some(w))?.rect,
                            None => self.default_region(st)?.0,
                        },
                    };
                    let (_, desk) = self.desktop()?;
                    let region = region
                        .intersect(&desk)
                        .ok_or_else(|| ToolError::invalid("that area is outside the screen"))?;
                    // Compare small copies: fast, and blind to noise like a caret.
                    let small = |img: Image| {
                        let (w, h) = geometry::fit_within(img.width, img.height, 320, 320);
                        img.resize_area(w, h)
                    };
                    let now = small(self.platform.capture(region)?);
                    match until {
                        WaitUntil::Change => match &baseline {
                            None => baseline = Some((region, now)),
                            Some((_, b)) => {
                                if b.difference(&now, 24) > 0.002 {
                                    return Ok(ToolOutput::text(format!(
                                        "The screen changed after {:.1} s.",
                                        elapsed.as_secs_f64()
                                    )));
                                }
                            }
                        },
                        _ => {
                            if baseline.is_none() {
                                baseline = Some((region, now.clone()));
                            }
                            if let Some(p) = &previous
                                && p.difference(&now, 24) < 0.001
                            {
                                return Ok(ToolOutput::text(format!(
                                    "The screen is still (after {:.1} s).",
                                    elapsed.as_secs_f64()
                                )));
                            }
                            previous = Some(now);
                        }
                    }
                }
            }
            if elapsed >= timeout {
                return Err(ToolError::new(
                    ErrorCode::Timeout,
                    format!(
                        "Waited {:.1} s and the condition did not happen.",
                        elapsed.as_secs_f64()
                    ),
                ));
            }
            self.platform.sleep(POLL);
        }
    }
}
