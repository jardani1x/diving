//! Screenshots as agents receive them: scaled down to a size models handle
//! well, masked where Diving must not show pixels (password fields, denied
//! apps), optionally labelled with element refs ("set of marks"), encoded
//! as PNG or JPEG. Also the pixel comparison used by `wait` for screen
//! changes.

use crate::geometry::Rect;
use serde::{Deserialize, Serialize};

/// A 32-bit image in BGRA byte order, top row first (what GDI produces).
#[derive(Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Image({}x{})", self.width, self.height)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    Png,
    Jpeg,
}

impl Format {
    pub fn mime(&self) -> &'static str {
        match self {
            Format::Png => "image/png",
            Format::Jpeg => "image/jpeg",
        }
    }

    pub fn extension(&self) -> &'static str {
        match self {
            Format::Png => "png",
            Format::Jpeg => "jpg",
        }
    }
}

impl Image {
    pub fn new(width: u32, height: u32, fill: Rgb) -> Self {
        let mut bgra = Vec::with_capacity(width as usize * height as usize * 4);
        for _ in 0..(width as usize * height as usize) {
            bgra.extend_from_slice(&[fill.2, fill.1, fill.0, 255]);
        }
        Self {
            width,
            height,
            bgra,
        }
    }

    /// From BGRA bytes; None if the length does not match.
    pub fn from_bgra(width: u32, height: u32, bgra: Vec<u8>) -> Option<Self> {
        (bgra.len() == width as usize * height as usize * 4).then_some(Self {
            width,
            height,
            bgra,
        })
    }

    pub fn pixel(&self, x: u32, y: u32) -> Rgb {
        let i = (y as usize * self.width as usize + x as usize) * 4;
        Rgb(self.bgra[i + 2], self.bgra[i + 1], self.bgra[i])
    }

    fn put(&mut self, x: i32, y: i32, c: Rgb) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let i = (y as usize * self.width as usize + x as usize) * 4;
        self.bgra[i] = c.2;
        self.bgra[i + 1] = c.1;
        self.bgra[i + 2] = c.0;
        self.bgra[i + 3] = 255;
    }

    /// The part inside `r` (image coordinates), clipped to the image.
    pub fn crop(&self, r: Rect) -> Option<Image> {
        let r = r.intersect(&Rect::new(0, 0, self.width as i32, self.height as i32))?;
        let mut out = Vec::with_capacity(r.area() as usize * 4);
        for y in r.y..r.bottom() {
            let start = (y as usize * self.width as usize + r.x as usize) * 4;
            out.extend_from_slice(&self.bgra[start..start + r.w as usize * 4]);
        }
        Some(Image {
            width: r.w as u32,
            height: r.h as u32,
            bgra: out,
        })
    }

    /// Scale down to exactly `w` by `h` by averaging the source pixels each
    /// output pixel covers (fractional coverage at block edges). Text stays
    /// readable down to about half size, unlike nearest-neighbour sampling.
    pub fn resize_area(&self, w: u32, h: u32) -> Image {
        if w == self.width && h == self.height {
            return self.clone();
        }
        if w == 0 || h == 0 || self.width == 0 || self.height == 0 {
            return Image {
                width: w,
                height: h,
                bgra: vec![0; w as usize * h as usize * 4],
            };
        }
        let horizontal = weights(self.width, w);
        let vertical = weights(self.height, h);
        // Horizontal pass into f32 rows, then vertical pass.
        let sw = self.width as usize;
        let mut tmp = vec![0f32; self.height as usize * w as usize * 3];
        for y in 0..self.height as usize {
            let row = &self.bgra[y * sw * 4..(y + 1) * sw * 4];
            for (ox, taps) in horizontal.iter().enumerate() {
                let (mut b, mut g, mut r) = (0f32, 0f32, 0f32);
                for &(sx, wgt) in taps {
                    let p = sx * 4;
                    b += row[p] as f32 * wgt;
                    g += row[p + 1] as f32 * wgt;
                    r += row[p + 2] as f32 * wgt;
                }
                let o = (y * w as usize + ox) * 3;
                tmp[o] = b;
                tmp[o + 1] = g;
                tmp[o + 2] = r;
            }
        }
        let mut out = vec![0u8; w as usize * h as usize * 4];
        for (oy, taps) in vertical.iter().enumerate() {
            for ox in 0..w as usize {
                let (mut b, mut g, mut r) = (0f32, 0f32, 0f32);
                for &(sy, wgt) in taps {
                    let p = (sy * w as usize + ox) * 3;
                    b += tmp[p] * wgt;
                    g += tmp[p + 1] * wgt;
                    r += tmp[p + 2] * wgt;
                }
                let o = (oy * w as usize + ox) * 4;
                out[o] = b.round().clamp(0.0, 255.0) as u8;
                out[o + 1] = g.round().clamp(0.0, 255.0) as u8;
                out[o + 2] = r.round().clamp(0.0, 255.0) as u8;
                out[o + 3] = 255;
            }
        }
        Image {
            width: w,
            height: h,
            bgra: out,
        }
    }

    pub fn fill_rect(&mut self, r: Rect, c: Rgb) {
        let Some(r) = r.intersect(&Rect::new(0, 0, self.width as i32, self.height as i32)) else {
            return;
        };
        for y in r.y..r.bottom() {
            for x in r.x..r.right() {
                self.put(x, y, c);
            }
        }
    }

    /// Cover `r` so nothing under it can be read: a dark fill with a
    /// diagonal hatch, so the agent can tell it is masked, not black.
    pub fn mask_rect(&mut self, r: Rect) {
        let Some(r) = r.intersect(&Rect::new(0, 0, self.width as i32, self.height as i32)) else {
            return;
        };
        for y in r.y..r.bottom() {
            for x in r.x..r.right() {
                let c = if (x + y).rem_euclid(12) < 2 {
                    Rgb(96, 96, 96)
                } else {
                    Rgb(40, 40, 40)
                };
                self.put(x, y, c);
            }
        }
    }

    pub fn stroke_rect(&mut self, r: Rect, c: Rgb, thickness: i32) {
        for t in 0..thickness.max(1) {
            let rr = r.inflate(-t);
            if rr.is_empty() {
                break;
            }
            for x in rr.x..rr.right() {
                self.put(x, rr.y, c);
                self.put(x, rr.bottom() - 1, c);
            }
            for y in rr.y..rr.bottom() {
                self.put(rr.x, y, c);
                self.put(rr.right() - 1, y, c);
            }
        }
    }

    /// Draw `text` (digits, lowercase e, a few symbols) in a filled box
    /// whose top-left corner is at `x`, `y`.
    pub fn label(&mut self, x: i32, y: i32, text: &str, bg: Rgb, fg: Rgb, scale: i32) -> Rect {
        let scale = scale.max(1);
        let (cw, ch) = (5 * scale, 7 * scale);
        let pad = scale;
        let n = text.chars().count() as i32;
        let w = n * cw + (n - 1).max(0) * scale + 2 * pad;
        let h = ch + 2 * pad;
        let bx = Rect::new(x, y, w, h);
        self.fill_rect(bx, bg);
        let mut cx = x + pad;
        for c in text.chars() {
            let rows = glyph(c);
            for (ry, bits) in rows.iter().enumerate() {
                for col in 0..5 {
                    if bits & (0b10000 >> col) != 0 {
                        self.fill_rect(
                            Rect::new(cx + col * scale, y + pad + ry as i32 * scale, scale, scale),
                            fg,
                        );
                    }
                }
            }
            cx += cw + scale;
        }
        bx
    }

    /// Draw a numbered box around each rectangle (image coordinates).
    /// Labels are placed above the box when there is room, else inside.
    pub fn annotate(&mut self, marks: &[(String, Rect)]) {
        let scale = if self.width >= 1000 { 2 } else { 1 };
        for (i, (text, r)) in marks.iter().enumerate() {
            let c = PALETTE[i % PALETTE.len()];
            self.stroke_rect(*r, c, scale);
            let label_h = 7 * scale + 2 * scale;
            let ly = if r.y >= label_h { r.y - label_h } else { r.y };
            self.label(r.x.max(0), ly, text, c, Rgb(255, 255, 255), scale);
        }
    }

    /// Encode for an agent. JPEG quality is 1-100.
    pub fn encode(&self, format: Format, jpeg_quality: u8) -> Result<Vec<u8>, String> {
        let mut rgb = Vec::with_capacity(self.width as usize * self.height as usize * 3);
        for px in self.bgra.chunks_exact(4) {
            rgb.extend_from_slice(&[px[2], px[1], px[0]]);
        }
        match format {
            Format::Png => {
                let mut out = Vec::new();
                {
                    let mut enc = png::Encoder::new(&mut out, self.width, self.height);
                    enc.set_color(png::ColorType::Rgb);
                    enc.set_depth(png::BitDepth::Eight);
                    enc.set_compression(png::Compression::Fast);
                    let mut writer = enc.write_header().map_err(|e| format!("png: {e}"))?;
                    writer
                        .write_image_data(&rgb)
                        .map_err(|e| format!("png: {e}"))?;
                }
                Ok(out)
            }
            Format::Jpeg => {
                if self.width > u16::MAX as u32 || self.height > u16::MAX as u32 {
                    return Err("jpeg: image too large".into());
                }
                let mut out = Vec::new();
                let enc = jpeg_encoder::Encoder::new(&mut out, jpeg_quality.clamp(1, 100));
                enc.encode(
                    &rgb,
                    self.width as u16,
                    self.height as u16,
                    jpeg_encoder::ColorType::Rgb,
                )
                .map_err(|e| format!("jpeg: {e}"))?;
                Ok(out)
            }
        }
    }

    /// The fraction of sampled pixels that differ by more than `tolerance`
    /// in any channel. Images of different sizes differ completely.
    pub fn difference(&self, other: &Image, tolerance: u8) -> f64 {
        if self.width != other.width || self.height != other.height {
            return 1.0;
        }
        let n = self.width as usize * self.height as usize;
        if n == 0 {
            return 0.0;
        }
        // Sample at most ~200k pixels on a stride coprime with common widths.
        let step = (n / 200_000).max(1) | 1;
        let (mut changed, mut total) = (0usize, 0usize);
        let mut i = 0;
        while i < n {
            let a = &self.bgra[i * 4..i * 4 + 3];
            let b = &other.bgra[i * 4..i * 4 + 3];
            if a.iter().zip(b).any(|(x, y)| x.abs_diff(*y) > tolerance) {
                changed += 1;
            }
            total += 1;
            i += step;
        }
        changed as f64 / total as f64
    }
}

/// For each output index, the source indices it covers and their weights
/// (coverage fraction, summing to 1).
fn weights(src: u32, dst: u32) -> Vec<Vec<(usize, f32)>> {
    let ratio = src as f64 / dst as f64;
    (0..dst)
        .map(|o| {
            let start = o as f64 * ratio;
            let end = ((o + 1) as f64 * ratio).min(src as f64);
            let mut taps = Vec::new();
            let mut s = start.floor() as usize;
            while (s as f64) < end && s < src as usize {
                let lo = (s as f64).max(start);
                let hi = ((s + 1) as f64).min(end);
                if hi > lo {
                    taps.push((s, ((hi - lo) / (end - start)) as f32));
                }
                s += 1;
            }
            if taps.is_empty() {
                taps.push(((start as usize).min(src as usize - 1), 1.0));
            }
            taps
        })
        .collect()
}

const PALETTE: [Rgb; 8] = [
    Rgb(230, 25, 75),
    Rgb(0, 112, 192),
    Rgb(0, 150, 60),
    Rgb(170, 0, 170),
    Rgb(220, 100, 0),
    Rgb(0, 140, 140),
    Rgb(120, 80, 20),
    Rgb(90, 90, 200),
];

/// 5x7 glyphs, one byte per row, high bit = leftmost column.
fn glyph(c: char) -> [u8; 7] {
    match c {
        '0' => [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111,
        ],
        '3' => [
            0b11111, 0b00010, 0b00100, 0b00010, 0b00001, 0b10001, 0b01110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ],
        '6' => [
            0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
        ],
        'e' => [
            0b00000, 0b00000, 0b01110, 0b10001, 0b11111, 0b10000, 0b01110,
        ],
        '-' => [
            0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000,
        ],
        _ => [
            0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b00000, 0b00100,
        ], // '?'
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checker(w: u32, h: u32) -> Image {
        let mut img = Image::new(w, h, Rgb(0, 0, 0));
        for y in 0..h {
            for x in 0..w {
                if (x + y) % 2 == 0 {
                    img.put(x as i32, y as i32, Rgb(255, 255, 255));
                }
            }
        }
        img
    }

    #[test]
    fn area_resize_averages() {
        // A 2x2 checkerboard block averages to mid grey.
        let small = checker(4, 4).resize_area(2, 2);
        for y in 0..2 {
            for x in 0..2 {
                let p = small.pixel(x, y);
                assert!((127..=128).contains(&p.0), "{p:?}");
            }
        }
        // Solid colours stay exact at any ratio (weights sum to 1).
        let solid = Image::new(1920, 1080, Rgb(10, 200, 30)).resize_area(1280, 720);
        assert_eq!(solid.pixel(0, 0), Rgb(10, 200, 30));
        assert_eq!(solid.pixel(1279, 719), Rgb(10, 200, 30));
        assert_eq!(solid.pixel(640, 333), Rgb(10, 200, 30));
        // Identity returns the same pixels.
        let c = checker(7, 5);
        assert_eq!(c.resize_area(7, 5), c);
    }

    #[test]
    fn weights_sum_to_one() {
        for (src, dst) in [(1920u32, 1280u32), (1000, 3), (5, 5), (3, 2), (2560, 1568)] {
            for taps in weights(src, dst) {
                let sum: f32 = taps.iter().map(|t| t.1).sum();
                assert!((sum - 1.0).abs() < 1e-4, "{src}->{dst}: {sum}");
            }
        }
    }

    #[test]
    fn crop_and_clip() {
        let img = checker(10, 10);
        let c = img.crop(Rect::new(8, 8, 5, 5)).unwrap();
        assert_eq!((c.width, c.height), (2, 2));
        assert_eq!(c.pixel(0, 0), img.pixel(8, 8));
        assert!(img.crop(Rect::new(20, 20, 2, 2)).is_none());
    }

    #[test]
    fn masking_hides_original_pixels() {
        let mut img = Image::new(50, 50, Rgb(255, 0, 0));
        img.mask_rect(Rect::new(10, 10, 20, 20));
        for y in 10..30 {
            for x in 10..30 {
                assert_ne!(img.pixel(x, y), Rgb(255, 0, 0));
            }
        }
        assert_eq!(img.pixel(5, 5), Rgb(255, 0, 0));
        // Off-image rects are ignored.
        img.mask_rect(Rect::new(100, 100, 5, 5));
    }

    #[test]
    fn png_and_jpeg_encode() {
        let img = checker(64, 48);
        let png = img.encode(Format::Png, 80).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let jpg = img.encode(Format::Jpeg, 80).unwrap();
        assert_eq!(&jpg[..2], &[0xFF, 0xD8]);
        assert_eq!(&jpg[jpg.len() - 2..], &[0xFF, 0xD9]);
    }

    #[test]
    fn labels_and_marks_draw_inside_the_image() {
        let mut img = Image::new(200, 100, Rgb(255, 255, 255));
        let r = img.label(5, 5, "e12", Rgb(0, 0, 0), Rgb(255, 255, 255), 2);
        assert_eq!(r.h, 7 * 2 + 4);
        assert_eq!(img.pixel(5, 5), Rgb(0, 0, 0));
        img.annotate(&[
            ("e1".into(), Rect::new(50, 40, 60, 30)),
            ("e2".into(), Rect::new(190, 0, 50, 50)),
        ]);
        assert_eq!(img.pixel(50, 40), PALETTE[0]);
    }

    #[test]
    fn difference_detects_change() {
        let a = Image::new(100, 100, Rgb(0, 0, 0));
        let mut b = a.clone();
        assert_eq!(a.difference(&b, 0), 0.0);
        b.fill_rect(Rect::new(0, 0, 100, 50), Rgb(255, 255, 255));
        let d = a.difference(&b, 8);
        assert!((0.45..=0.55).contains(&d), "{d}");
        assert_eq!(a.difference(&Image::new(10, 10, Rgb(0, 0, 0)), 0), 1.0);
    }
}
