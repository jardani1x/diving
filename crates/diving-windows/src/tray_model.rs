//! What the tray icon shows: its state, tooltip, menu header and picture.
//! Pure functions, compiled and tested on every platform; `tray.rs` puts
//! them in the notification area.

use diving_core::text::one_line_cut;

/// What the icon tells the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayView {
    /// No agent is acting.
    Ready,
    /// An agent holds the desktop: who, as the actor lease names it
    /// ("<agent>, process <id>"). Written by any Diving process, so not
    /// trusted as text.
    Acting(String),
    /// Agents are stopped until the user resumes them.
    Stopped,
}

/// The view from the session's stop and the actor lease's holder.
pub fn view(stopped: bool, holder: Option<&str>) -> TrayView {
    if stopped {
        return TrayView::Stopped;
    }
    match holder.map(|h| one_line_cut(h, 80)) {
        Some(h) if !h.is_empty() => TrayView::Acting(h),
        _ => TrayView::Ready,
    }
}

/// The longest tooltip Windows shows, in UTF-16 units (128 with the NUL).
pub const TIP_MAX: usize = 127;

/// The icon's tooltip, at most [`TIP_MAX`] UTF-16 units.
pub fn tip(v: &TrayView) -> String {
    let s = match v {
        TrayView::Ready => "Diving: no agent is acting".to_string(),
        TrayView::Acting(who) => format!("Diving: an agent is acting ({who})"),
        TrayView::Stopped => "Diving: agents are stopped".to_string(),
    };
    cut_utf16(&s, TIP_MAX)
}

/// The first, disabled line of the menu: the state in a few words. Menus
/// read `&` as a mnemonic marker, so it is doubled.
pub fn header(v: &TrayView) -> String {
    let s = match v {
        TrayView::Ready => "No agent is acting".to_string(),
        TrayView::Acting(who) => format!("Acting: {who}"),
        TrayView::Stopped => "Agents are stopped".to_string(),
    };
    s.replace('&', "&&")
}

/// `s` cut to at most `max` UTF-16 units, ending in "…" when cut, never
/// splitting a character.
pub fn cut_utf16(s: &str, max: usize) -> String {
    if s.encode_utf16().count() <= max {
        return s.to_string();
    }
    let mut out = String::new();
    let mut used = 1; // the ellipsis
    for c in s.chars() {
        if used + c.len_utf16() > max {
            break;
        }
        used += c.len_utf16();
        out.push(c);
    }
    out.truncate(out.trim_end().len());
    out.push('…');
    out
}

/// The icon's colours (red, green, blue).
const READY: [u8; 3] = [0x5a, 0x6b, 0x7d];
const ACTING: [u8; 3] = [0x1f, 0x6f, 0xeb];
const STOPPED: [u8; 3] = [0xd1, 0x24, 0x2f];
const GLYPH: [u8; 3] = [0xff, 0xff, 0xff];

/// The icon, `size` pixels square: a disc in the state's colour with a
/// white sign (a ring when ready, a dot while acting, a square when
/// stopped). Top-down rows of BGRA pixels with straight (not premultiplied)
/// alpha, as icons take them; edges are anti-aliased.
pub fn icon_pixels(size: u32, v: &TrayView) -> Vec<u8> {
    const SUB: u32 = 4; // samples per pixel, each way
    let n = size.max(1);
    let fill = match v {
        TrayView::Ready => READY,
        TrayView::Acting(_) => ACTING,
        TrayView::Stopped => STOPPED,
    };
    let c = n as f32 / 2.0;
    let r = c;
    let mut out = Vec::with_capacity((n * n * 4) as usize);
    for py in 0..n {
        for px in 0..n {
            let (mut covered, mut sum) = (0u32, [0u32; 3]);
            for sy in 0..SUB {
                for sx in 0..SUB {
                    let x = px as f32 + (sx as f32 + 0.5) / SUB as f32 - c;
                    let y = py as f32 + (sy as f32 + 0.5) / SUB as f32 - c;
                    let d = (x * x + y * y).sqrt();
                    if d > r {
                        continue;
                    }
                    let colour = if in_glyph(v, x / r, y / r, d / r) {
                        GLYPH
                    } else {
                        fill
                    };
                    covered += 1;
                    for (s, ch) in sum.iter_mut().zip(colour) {
                        *s += u32::from(ch);
                    }
                }
            }
            if covered == 0 {
                out.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                let avg = |i: usize| ((sum[i] + covered / 2) / covered) as u8;
                let alpha = ((covered * 255 + SUB * SUB / 2) / (SUB * SUB)) as u8;
                out.extend_from_slice(&[avg(2), avg(1), avg(0), alpha]);
            }
        }
    }
    out
}

/// Whether a point (relative to the centre, in radii) is on the white sign.
fn in_glyph(v: &TrayView, x: f32, y: f32, d: f32) -> bool {
    match v {
        TrayView::Ready => (0.34..=0.58).contains(&d),
        TrayView::Acting(_) => d <= 0.42,
        TrayView::Stopped => x.abs() <= 0.36 && y.abs() <= 0.36,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(img: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * size + x) * 4) as usize;
        [img[i], img[i + 1], img[i + 2], img[i + 3]]
    }

    #[test]
    fn the_view_follows_the_stop_then_the_lease() {
        assert_eq!(view(false, None), TrayView::Ready);
        assert_eq!(view(false, Some("  ")), TrayView::Ready);
        assert_eq!(
            view(false, Some("Agent A, process 42")),
            TrayView::Acting("Agent A, process 42".into())
        );
        assert_eq!(view(true, Some("Agent A, process 42")), TrayView::Stopped);
        // Whoever wrote the lease's text cannot break lines or reorder it.
        assert_eq!(
            view(false, Some("Evil\r\n\u{202e}Agent")),
            TrayView::Acting("Evil Agent".into())
        );
        let long = "x".repeat(300);
        let TrayView::Acting(cut) = view(false, Some(&long)) else {
            panic!("acting")
        };
        assert_eq!(cut.chars().count(), 80);
    }

    #[test]
    fn tooltips_fit_and_say_the_state() {
        assert_eq!(tip(&TrayView::Ready), "Diving: no agent is acting");
        assert_eq!(tip(&TrayView::Stopped), "Diving: agents are stopped");
        assert_eq!(
            tip(&TrayView::Acting("Agent A, process 42".into())),
            "Diving: an agent is acting (Agent A, process 42)"
        );
        // Emoji take two UTF-16 units each: the limit is in those units.
        let t = tip(&TrayView::Acting("😀".repeat(80)));
        assert!(t.encode_utf16().count() <= TIP_MAX, "{}", t.len());
        assert!(t.ends_with('…'));
    }

    #[test]
    fn cut_utf16_never_splits_a_character() {
        assert_eq!(cut_utf16("abc", 3), "abc");
        assert_eq!(cut_utf16("abcd", 3), "ab…");
        assert_eq!(cut_utf16("a😀b", 3), "a…");
        assert_eq!(cut_utf16("ab   cd", 5), "ab…");
    }

    #[test]
    fn the_menu_header_cannot_add_mnemonics() {
        assert_eq!(
            header(&TrayView::Acting("R&D bot".into())),
            "Acting: R&&D bot"
        );
        assert_eq!(header(&TrayView::Stopped), "Agents are stopped");
    }

    #[test]
    fn icons_are_discs_with_a_white_sign_per_state() {
        for size in [16, 20, 24, 32, 48] {
            for v in [
                TrayView::Ready,
                TrayView::Acting("a".into()),
                TrayView::Stopped,
            ] {
                let img = icon_pixels(size, &v);
                assert_eq!(img.len(), (size * size * 4) as usize);
                // Corners are transparent; the disc's edge is opaque.
                assert_eq!(px(&img, size, 0, 0)[3], 0, "{v:?} {size}");
                assert_eq!(px(&img, size, size - 1, size - 1)[3], 0);
                let edge = px(&img, size, size / 2, 1);
                assert_eq!(edge[3], 255, "{v:?} {size}: {edge:?}");
            }
            let fill = |v: &TrayView, c: [u8; 3]| {
                let p = px(&icon_pixels(size, v), size, size / 2, 1);
                assert_eq!([p[2], p[1], p[0]], c, "{v:?} {size}");
            };
            fill(&TrayView::Ready, READY);
            fill(&TrayView::Acting("a".into()), ACTING);
            fill(&TrayView::Stopped, STOPPED);
            // The centre: white dot and square, but the ring is hollow.
            let centre = |v: &TrayView| {
                let img = icon_pixels(size, v);
                let p = px(&img, size, size / 2, size / 2);
                [p[2], p[1], p[0], p[3]]
            };
            assert_eq!(centre(&TrayView::Stopped), [255, 255, 255, 255]);
            assert_eq!(centre(&TrayView::Acting("a".into())), [255, 255, 255, 255]);
            let [r, g, b, a] = centre(&TrayView::Ready);
            assert_eq!([r, g, b, a], [READY[0], READY[1], READY[2], 255]);
        }
    }

    #[test]
    fn stopped_and_acting_differ_off_the_diagonal() {
        // The square's corner is white; the dot does not reach it.
        let size = 32;
        let at = |v: &TrayView| px(&icon_pixels(size, v), size, 11, 11);
        assert_eq!(at(&TrayView::Stopped)[..3], [255, 255, 255]);
        assert_ne!(at(&TrayView::Acting("a".into()))[..3], [255, 255, 255]);
    }
}
