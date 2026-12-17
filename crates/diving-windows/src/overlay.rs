//! Where Diving's overlays go and what the pill says. Pure functions,
//! compiled and tested on every platform; `ui.rs` puts them on screen.

use diving_core::geometry::{Point, Rect};
use diving_core::text::one_line_cut;

/// Sizes at 100 % scaling (96 DPI); [`scale`] converts them.
pub const PILL_WIDTH: i32 = 440;
pub const PILL_HEIGHT: i32 = 34;
/// Space between the pill and the edge of the work area.
pub const PILL_MARGIN: i32 = 8;
/// The pill's button, wide enough for "Resume…" as well as "Stop".
pub const BUTTON_WIDTH: i32 = 80;
pub const OUTLINE_THICKNESS: i32 = 3;
/// Space between the outline and its target, so it never covers it.
pub const OUTLINE_GAP: i32 = 2;

/// `v` device-independent pixels at `dpi`, rounded.
pub fn scale(v: i32, dpi: u32) -> i32 {
    let dpi = if dpi == 0 { 96 } else { dpi };
    ((i64::from(v) * i64::from(dpi) + 48) / 96) as i32
}

/// The pill's place in `work` (the primary monitor's work area): centred
/// at the top, or at the bottom when the top place would cover `avoid` (the
/// target of the action, or a point an agent is about to click). When both
/// places would cover it, the one that leaves its centre free.
pub fn pill_rect(work: Rect, width: i32, height: i32, margin: i32, avoid: Option<Rect>) -> Rect {
    let width = width.min(work.w - 2 * margin).max(1);
    let height = height.min(work.h - 2 * margin).max(1);
    let x = work.x + (work.w - width) / 2;
    let top = Rect::new(x, work.y + margin, width, height);
    let bottom = Rect::new(x, work.bottom() - margin - height, width, height);
    let Some(a) = avoid else {
        return top;
    };
    let near = a.inflate(margin);
    if !top.intersects(&near) {
        top
    } else if !bottom.intersects(&near) || top.contains(a.center()) {
        bottom
    } else {
        top
    }
}

/// Whether the pill at `pill` is in the way of a click at `p`.
pub fn in_the_way(pill: Rect, p: Point, margin: i32) -> bool {
    pill.inflate(margin).contains(p)
}

/// The four bars of the outline around `target` (top, bottom, left,
/// right): `gap` pixels away from it and `thickness` wide, so no bar
/// covers the target itself.
pub fn outline_bars(target: Rect, thickness: i32, gap: i32) -> [Rect; 4] {
    let t = thickness.max(1);
    let d = gap.max(0) + t;
    let o = Rect::new(
        target.x - d,
        target.y - d,
        target.w + 2 * d,
        target.h + 2 * d,
    );
    let side = (o.h - 2 * t).max(0);
    [
        Rect::new(o.x, o.y, o.w, t),
        Rect::new(o.x, o.bottom() - t, o.w, t),
        Rect::new(o.x, o.y + t, t, side),
        Rect::new(o.right() - t, o.y + t, t, side),
    ]
}

/// What the pill says: "<agent>: <action>", on one line. The agent's name
/// and the action (which names on-screen elements) are not trusted: see
/// [`one_line_cut`].
pub fn pill_text(client: &str, action: &str) -> String {
    let client = one_line_cut(client, 60);
    let client = if client.is_empty() {
        "agent".to_string()
    } else {
        client
    };
    let action = one_line_cut(action, 140);
    if action.is_empty() {
        client
    } else {
        format!("{client}: {action}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: Rect = Rect {
        x: 0,
        y: 0,
        w: 1920,
        h: 1040,
    };

    #[test]
    fn scale_rounds_at_common_dpis() {
        assert_eq!(scale(440, 96), 440);
        assert_eq!(scale(440, 144), 660);
        assert_eq!(scale(3, 120), 4);
        assert_eq!(scale(3, 0), 3);
        assert_eq!(scale(34, 192), 68);
    }

    #[test]
    fn the_pill_sits_at_the_top_centre_unless_that_covers_the_target() {
        let top = pill_rect(WORK, 440, 34, 8, None);
        assert_eq!(top, Rect::new(740, 8, 440, 34));
        // A target far from the top leaves it there.
        let far = Rect::new(100, 500, 80, 30);
        assert_eq!(pill_rect(WORK, 440, 34, 8, Some(far)), top);
        // A browser tab under it sends the pill to the bottom.
        let tab = Rect::new(900, 0, 200, 36);
        let p = pill_rect(WORK, 440, 34, 8, Some(tab));
        assert_eq!(p, Rect::new(740, 1040 - 8 - 34, 440, 34));
        assert!(!p.intersects(&tab));
        // A target just below the pill still counts (the margin).
        let near = Rect::new(900, 45, 50, 20);
        assert!(pill_rect(WORK, 440, 34, 8, Some(near)).y > 500);
    }

    #[test]
    fn a_huge_target_keeps_its_centre_free() {
        let whole = Rect::new(0, 0, 1920, 1040);
        let p = pill_rect(WORK, 440, 34, 8, Some(whole));
        assert!(!p.contains(whole.center()));
        // A tall target whose centre is near the top: the pill goes down.
        let tall = Rect::new(800, 0, 300, 60);
        let p = pill_rect(WORK, 440, 34, 8, Some(tall));
        assert!(!p.contains(tall.center()), "{p:?}");
    }

    #[test]
    fn the_pill_fits_small_and_offset_work_areas() {
        // A taskbar on the left and top: the work area does not start at 0.
        let work = Rect::new(60, 40, 300, 200);
        let p = pill_rect(work, 440, 34, 8, None);
        assert_eq!(p, Rect::new(68, 48, 284, 34));
        let p = pill_rect(work, 440, 34, 8, Some(Rect::new(100, 40, 10, 10)));
        assert_eq!(p.bottom(), 240 - 8);
    }

    #[test]
    fn in_the_way_includes_a_margin() {
        let pill = Rect::new(740, 8, 440, 34);
        assert!(in_the_way(pill, Point::new(960, 20), 4));
        assert!(in_the_way(pill, Point::new(738, 20), 4));
        assert!(!in_the_way(pill, Point::new(960, 60), 4));
    }

    #[test]
    fn the_outline_surrounds_its_target_without_covering_it() {
        let target = Rect::new(100, 200, 80, 30);
        let bars = outline_bars(target, 3, 2);
        for b in &bars {
            assert!(!b.intersects(&target), "{b:?} covers the target");
            assert!(!b.is_empty());
        }
        for (i, a) in bars.iter().enumerate() {
            for b in &bars[i + 1..] {
                assert!(!a.intersects(b), "{a:?} overlaps {b:?}");
            }
        }
        let outer = Rect::new(95, 195, 90, 40);
        let area: i64 = bars.iter().map(Rect::area).sum();
        assert_eq!(area, outer.area() - Rect::new(98, 198, 84, 34).area());
        assert_eq!(bars[0], Rect::new(95, 195, 90, 3));
        assert_eq!(bars[1], Rect::new(95, 232, 90, 3));
        assert_eq!(bars[2], Rect::new(95, 198, 3, 34));
        assert_eq!(bars[3], Rect::new(182, 198, 3, 34));
    }

    #[test]
    fn an_empty_target_still_gets_a_visible_outline() {
        let bars = outline_bars(Rect::new(10, 10, 0, 0), 3, 2);
        assert!(bars.iter().all(|b| !b.is_empty()), "{bars:?}");
    }

    #[test]
    fn the_pill_text_is_one_line_and_names_the_agent() {
        assert_eq!(
            pill_text("Agent A", "click button \"OK\" in notepad.exe"),
            "Agent A: click button \"OK\" in notepad.exe"
        );
        assert_eq!(
            pill_text("Bad\nAgent\u{202e}", "type\r\ninto x"),
            "Bad Agent: type into x"
        );
        assert_eq!(pill_text("", ""), "agent");
        let long = pill_text(&"n".repeat(100), &"a".repeat(500));
        assert!(long.chars().count() <= 60 + 2 + 140, "{}", long.len());
        assert!(long.ends_with('…'));
    }
}
