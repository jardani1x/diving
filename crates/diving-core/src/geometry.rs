//! Points, rectangles, displays and the coordinate maps between the screen
//! (physical pixels on the virtual desktop) and the images agents look at.
//!
//! Diving runs per-monitor DPI aware (v2), so every screen coordinate it
//! handles is a physical pixel on the virtual desktop. Agents never see
//! those directly: they see screenshots, possibly scaled, and give points in
//! the screenshot's own pixel space. [`ImageMap`] converts between the two.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

/// A rectangle in physical pixels: `x`, `y` is the top-left corner and the
/// rectangle covers `x..x+w` by `y..y+h`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    /// From left, top, right and bottom edges (right and bottom exclusive).
    pub fn from_ltrb(l: i32, t: i32, r: i32, b: i32) -> Self {
        Self {
            x: l,
            y: t,
            w: (r - l).max(0),
            h: (b - t).max(0),
        }
    }

    pub fn right(&self) -> i32 {
        self.x.saturating_add(self.w)
    }

    pub fn bottom(&self) -> i32 {
        self.y.saturating_add(self.h)
    }

    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    pub fn area(&self) -> i64 {
        if self.is_empty() {
            0
        } else {
            self.w as i64 * self.h as i64
        }
    }

    /// The pixel at the centre (rounded towards the top-left).
    pub fn center(&self) -> Point {
        Point::new(self.x + self.w / 2, self.y + self.h / 2)
    }

    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.y >= self.y && p.x < self.right() && p.y < self.bottom()
    }

    pub fn intersect(&self, o: &Rect) -> Option<Rect> {
        let l = self.x.max(o.x);
        let t = self.y.max(o.y);
        let r = self.right().min(o.right());
        let b = self.bottom().min(o.bottom());
        (r > l && b > t).then(|| Rect::from_ltrb(l, t, r, b))
    }

    pub fn intersects(&self, o: &Rect) -> bool {
        self.intersect(o).is_some()
    }

    /// The smallest rectangle containing both.
    pub fn union(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        Rect::from_ltrb(
            self.x.min(o.x),
            self.y.min(o.y),
            self.right().max(o.right()),
            self.bottom().max(o.bottom()),
        )
    }

    /// The parts of `self` not covered by `o`, as at most four rectangles.
    pub fn subtract(&self, o: &Rect) -> Vec<Rect> {
        let Some(i) = self.intersect(o) else {
            return if self.is_empty() { vec![] } else { vec![*self] };
        };
        let mut out = Vec::with_capacity(4);
        // Band above and below the intersection, full width.
        if i.y > self.y {
            out.push(Rect::from_ltrb(self.x, self.y, self.right(), i.y));
        }
        if i.bottom() < self.bottom() {
            out.push(Rect::from_ltrb(
                self.x,
                i.bottom(),
                self.right(),
                self.bottom(),
            ));
        }
        // Left and right of the intersection, its height only.
        if i.x > self.x {
            out.push(Rect::from_ltrb(self.x, i.y, i.x, i.bottom()));
        }
        if i.right() < self.right() {
            out.push(Rect::from_ltrb(i.right(), i.y, self.right(), i.bottom()));
        }
        out
    }

    /// Grow (or shrink, with a negative amount) on every side.
    pub fn inflate(&self, d: i32) -> Rect {
        Rect::new(
            self.x - d,
            self.y - d,
            (self.w + 2 * d).max(0),
            (self.h + 2 * d).max(0),
        )
    }

    pub fn translate(&self, dx: i32, dy: i32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
    }
}

/// The parts of `region` not covered by any of `covers`.
pub fn subtract_all(region: Rect, covers: &[Rect]) -> Vec<Rect> {
    let mut parts = vec![region];
    for c in covers {
        parts = parts.iter().flat_map(|p| p.subtract(c)).collect();
        if parts.is_empty() {
            break;
        }
    }
    parts
}

/// One monitor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Display {
    /// 1-based index in the order Windows enumerates monitors; the primary
    /// monitor is not necessarily 1.
    pub index: u32,
    pub name: String,
    pub rect: Rect,
    /// The work area (without the taskbar).
    pub work: Rect,
    /// Effective DPI divided by 96 (1.0, 1.25, 1.5, 2.0, ...).
    pub scale: f32,
    pub primary: bool,
}

/// The bounding rectangle of all displays (the virtual desktop).
pub fn virtual_desktop(displays: &[Display]) -> Rect {
    displays
        .iter()
        .fold(Rect::default(), |acc, d| acc.union(&d.rect))
}

/// How an image an agent saw maps onto the screen: the screen region it
/// shows and the size it was scaled to.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImageMap {
    pub region: Rect,
    pub width: u32,
    pub height: u32,
}

impl ImageMap {
    pub fn identity(region: Rect) -> Self {
        Self {
            region,
            width: region.w.max(0) as u32,
            height: region.h.max(0) as u32,
        }
    }

    pub fn scale_x(&self) -> f64 {
        self.region.w as f64 / self.width.max(1) as f64
    }

    pub fn scale_y(&self) -> f64 {
        self.region.h as f64 / self.height.max(1) as f64
    }

    /// An image point (pixel coordinates, fractions allowed) to the screen
    /// pixel it shows. Points outside the image are refused.
    pub fn to_screen(&self, x: f64, y: f64) -> Option<Point> {
        if !x.is_finite() || !y.is_finite() || x < 0.0 || y < 0.0 {
            return None;
        }
        if x >= self.width as f64 || y >= self.height as f64 {
            return None;
        }
        // The image pixel the point falls in, then the screen pixel under
        // that image pixel's centre: always inside the block it covers.
        let sx = self.region.x as f64 + (x.floor() + 0.5) * self.scale_x();
        let sy = self.region.y as f64 + (y.floor() + 0.5) * self.scale_y();
        let p = Point::new(sx.floor() as i32, sy.floor() as i32);
        // Clamp into the region against rounding at the far edge.
        Some(Point::new(
            p.x.clamp(self.region.x, self.region.right() - 1),
            p.y.clamp(self.region.y, self.region.bottom() - 1),
        ))
    }

    /// A screen rectangle to image coordinates (clipped to the image), or
    /// None when it does not overlap the image.
    pub fn rect_to_image(&self, r: &Rect) -> Option<Rect> {
        let clipped = r.intersect(&self.region)?;
        let sx = self.scale_x();
        let sy = self.scale_y();
        let l = ((clipped.x - self.region.x) as f64 / sx).floor() as i32;
        let t = ((clipped.y - self.region.y) as f64 / sy).floor() as i32;
        let rr = ((clipped.right() - self.region.x) as f64 / sx).ceil() as i32;
        let b = ((clipped.bottom() - self.region.y) as f64 / sy).ceil() as i32;
        let out = Rect::from_ltrb(
            l.max(0),
            t.max(0),
            rr.min(self.width as i32),
            b.min(self.height as i32),
        );
        (!out.is_empty()).then_some(out)
    }
}

/// The size an image of `w` by `h` gets when scaled down (never up) to fit
/// within `max_w` by `max_h`, keeping its aspect ratio.
pub fn fit_within(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    if w == 0 || h == 0 {
        return (w, h);
    }
    let max_w = max_w.max(1);
    let max_h = max_h.max(1);
    if w <= max_w && h <= max_h {
        return (w, h);
    }
    let s = (max_w as f64 / w as f64).min(max_h as f64 / h as f64);
    (
        ((w as f64 * s).round() as u32).max(1),
        ((h as f64 * s).round() as u32).max(1),
    )
}

/// SendInput's normalized absolute coordinate (0..=65535 across the virtual
/// desktop, with MOUSEEVENTF_VIRTUALDESK) for a physical pixel. Windows maps
/// a normalized value n back to pixel `floor(n * size / 65536)`; this picks
/// the smallest n that lands exactly on the pixel.
pub fn normalized_absolute(p: Point, desktop: Rect) -> (i32, i32) {
    fn axis(v: i32, origin: i32, size: i32) -> i32 {
        let size = size.max(1) as i64;
        let offset = (v - origin).clamp(0, size as i32 - 1) as i64;
        let n = (offset * 65536 + size - 1) / size;
        n.min(65535) as i32
    }
    (
        axis(p.x, desktop.x, desktop.w),
        axis(p.y, desktop.y, desktop.h),
    )
}

/// The pixel Windows moves the pointer to for a normalized coordinate (the
/// inverse of [`normalized_absolute`]), used to check it.
pub fn denormalize(n: (i32, i32), desktop: Rect) -> Point {
    let x = (n.0 as i64 * desktop.w as i64) >> 16;
    let y = (n.1 as i64 * desktop.h as i64) >> 16;
    Point::new(desktop.x + x as i32, desktop.y + y as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_basics() {
        let r = Rect::new(10, 20, 30, 40);
        assert_eq!(r.right(), 40);
        assert_eq!(r.bottom(), 60);
        assert_eq!(r.center(), Point::new(25, 40));
        assert!(r.contains(Point::new(10, 20)));
        assert!(!r.contains(Point::new(40, 20)), "right edge is exclusive");
        assert_eq!(r.area(), 1200);
        assert!(Rect::new(0, 0, 0, 5).is_empty());
        assert_eq!(Rect::new(0, 0, -3, 5).area(), 0);
    }

    #[test]
    fn intersect_and_union() {
        let a = Rect::new(0, 0, 10, 10);
        let b = Rect::new(5, 5, 10, 10);
        assert_eq!(a.intersect(&b), Some(Rect::new(5, 5, 5, 5)));
        assert_eq!(
            a.intersect(&Rect::new(10, 0, 5, 5)),
            None,
            "touching edges do not overlap"
        );
        assert_eq!(a.union(&b), Rect::new(0, 0, 15, 15));
        assert_eq!(Rect::default().union(&b), b);
    }

    #[test]
    fn subtract_covers_exactly_the_uncovered_area() {
        let a = Rect::new(0, 0, 100, 100);
        let hole = Rect::new(20, 30, 40, 10);
        let parts = a.subtract(&hole);
        let total: i64 = parts.iter().map(|r| r.area()).sum();
        assert_eq!(total, a.area() - hole.area());
        for (i, p) in parts.iter().enumerate() {
            assert!(!p.intersects(&hole), "part {i} overlaps the hole");
            for q in &parts[i + 1..] {
                assert!(!p.intersects(q), "parts overlap");
            }
        }
        assert_eq!(a.subtract(&Rect::new(200, 200, 5, 5)), vec![a]);
        assert!(a.subtract(&Rect::new(-5, -5, 200, 200)).is_empty());
    }

    #[test]
    fn subtract_all_handles_overlapping_covers() {
        let region = Rect::new(0, 0, 50, 50);
        let covers = [Rect::new(0, 0, 30, 50), Rect::new(20, 0, 30, 25)];
        let parts = subtract_all(region, &covers);
        let total: i64 = parts.iter().map(|r| r.area()).sum();
        assert_eq!(total, 20 * 25);
    }

    #[test]
    fn image_map_round_trips_at_scale_one() {
        let m = ImageMap::identity(Rect::new(-1920, 0, 1920, 1080));
        assert_eq!(m.to_screen(0.0, 0.0), Some(Point::new(-1920, 0)));
        assert_eq!(m.to_screen(1919.0, 1079.0), Some(Point::new(-1, 1079)));
        assert_eq!(m.to_screen(1920.0, 0.0), None);
        assert_eq!(m.to_screen(-1.0, 0.0), None);
        assert_eq!(m.to_screen(f64::NAN, 0.0), None);
    }

    #[test]
    fn image_map_scaled_points_land_inside_the_covered_block() {
        // 2560x1440 shown as 1280x720: each image pixel covers 2x2 screen pixels.
        let m = ImageMap {
            region: Rect::new(0, 0, 2560, 1440),
            width: 1280,
            height: 720,
        };
        for (ix, iy) in [(0.0, 0.0), (10.0, 20.0), (1279.0, 719.0), (640.5, 360.5)] {
            let p = m.to_screen(ix, iy).unwrap();
            let block = Rect::new((ix as i32) * 2, (iy as i32) * 2, 2, 2);
            assert!(block.contains(p), "{ix},{iy} -> {p:?} not in {block:?}");
        }
        // Screen rect back to image space.
        let r = m.rect_to_image(&Rect::new(100, 100, 50, 50)).unwrap();
        assert_eq!(r, Rect::new(50, 50, 25, 25));
        assert_eq!(m.rect_to_image(&Rect::new(3000, 0, 10, 10)), None);
    }

    #[test]
    fn fit_within_keeps_aspect_and_never_upscales() {
        assert_eq!(fit_within(2560, 1440, 1280, 1280), (1280, 720));
        assert_eq!(fit_within(800, 600, 1280, 1280), (800, 600));
        assert_eq!(fit_within(1000, 4000, 1000, 1000), (250, 1000));
        assert_eq!(fit_within(0, 10, 5, 5), (0, 10));
    }

    #[test]
    fn normalized_absolute_round_trips_every_pixel() {
        // Exhaustive over several real desktop widths, including a desktop
        // with negative origin (monitor left of the primary).
        for desktop in [
            Rect::new(0, 0, 1920, 1080),
            Rect::new(0, 0, 1366, 768),
            Rect::new(-1920, -200, 4480, 1640),
            Rect::new(0, 0, 7680, 4320),
            Rect::new(0, 0, 1, 1),
        ] {
            for x in desktop.x..desktop.right() {
                let y = desktop.y + (x - desktop.x).rem_euclid(desktop.h.max(1));
                let n = normalized_absolute(Point::new(x, y), desktop);
                assert!((0..=65535).contains(&n.0) && (0..=65535).contains(&n.1));
                assert_eq!(
                    denormalize(n, desktop),
                    Point::new(x, y),
                    "desktop {desktop:?}"
                );
            }
        }
    }

    #[test]
    fn virtual_desktop_spans_all_displays() {
        let d = |x, y, w, h| Display {
            index: 1,
            name: String::new(),
            rect: Rect::new(x, y, w, h),
            work: Rect::new(x, y, w, h),
            scale: 1.0,
            primary: false,
        };
        let v = virtual_desktop(&[d(0, 0, 1920, 1080), d(-1280, 200, 1280, 1024)]);
        assert_eq!(v, Rect::new(-1280, 0, 3200, 1224));
    }
}

#[cfg(test)]
mod scale_tests {
    use super::*;

    /// Every image pixel maps to a screen pixel inside the block it covers,
    /// for the scale factors downscaling produces (1.5 = 1920 -> 1280).
    #[test]
    fn every_image_pixel_lands_in_its_block() {
        for (region, w, h) in [
            (Rect::new(0, 0, 1920, 1080), 1280u32, 720u32),
            (Rect::new(-2560, 100, 2560, 1440), 1280, 720),
            (Rect::new(0, 0, 3840, 2160), 1568, 882),
            (Rect::new(10, 10, 800, 600), 800, 600),
        ] {
            let m = ImageMap {
                region,
                width: w,
                height: h,
            };
            for ix in 0..w {
                let p = m.to_screen(ix as f64 + 0.3, 0.0).unwrap();
                let left = region.x as f64 + ix as f64 * m.scale_x();
                let right = left + m.scale_x();
                assert!(
                    (p.x as f64) >= left.floor() && (p.x as f64) < right.ceil(),
                    "pixel {ix} -> {} outside [{left}, {right})",
                    p.x
                );
            }
        }
    }
}
