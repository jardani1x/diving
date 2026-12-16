//! Text recognition with the OCR engine built into Windows
//! (Windows.Media.Ocr), in the user's display languages. Needs no download
//! and sends nothing anywhere.

use diving_core::error::{ErrorCode, ToolError, ToolResult};
use diving_core::geometry::Rect;
use diving_core::image::Image;
use diving_core::platform::OcrLine;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;

fn unavailable(detail: &str) -> ToolError {
    ToolError::new(
        ErrorCode::Unsupported,
        format!("Windows text recognition is not available ({detail})."),
    )
    .with_recovery(
        "Install a language with OCR support (Settings > Time & language > Language), or read the screenshot directly.",
    )
}

pub fn recognize(img: &Image) -> ToolResult<Vec<OcrLine>> {
    if img.width == 0 || img.height == 0 {
        return Ok(Vec::new());
    }
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|e| unavailable(&format!("no OCR language: {}", e.message())))?;
    // Larger images must be scaled down; results are mapped back.
    let max = OcrEngine::MaxImageDimension().unwrap_or(4096).max(64);
    let scale = (max as f64 / img.width.max(img.height) as f64).min(1.0);
    let scaled;
    let src = if scale < 1.0 {
        let w = ((img.width as f64 * scale) as u32).max(1);
        let h = ((img.height as f64 * scale) as u32).max(1);
        scaled = img.resize_area(w, h);
        &scaled
    } else {
        img
    };
    let fail = |what: &str, e: windows::core::Error| {
        ToolError::platform(format!("Text recognition failed ({what}): {}", e.message()))
    };
    let writer = DataWriter::new().map_err(|e| fail("buffer", e))?;
    writer
        .WriteBytes(&src.bgra)
        .map_err(|e| fail("buffer", e))?;
    let buffer = writer.DetachBuffer().map_err(|e| fail("buffer", e))?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        src.width as i32,
        src.height as i32,
    )
    .map_err(|e| fail("bitmap", e))?;
    let result = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| fail("start", e))?
        .join()
        .map_err(|e| fail("recognize", e))?;
    let back = 1.0 / scale;
    let mut out = Vec::new();
    for line in result.Lines().map_err(|e| fail("lines", e))? {
        let text = line.Text().map(|t| t.to_string_lossy()).unwrap_or_default();
        if text.trim().is_empty() {
            continue;
        }
        let mut rect: Option<Rect> = None;
        if let Ok(words) = line.Words() {
            for word in words {
                if let Ok(b) = word.BoundingRect() {
                    let r = Rect::new(
                        (b.X as f64 * back).floor() as i32,
                        (b.Y as f64 * back).floor() as i32,
                        (b.Width as f64 * back).ceil() as i32,
                        (b.Height as f64 * back).ceil() as i32,
                    );
                    rect = Some(rect.map_or(r, |acc| acc.union(&r)));
                }
            }
        }
        out.push(OcrLine {
            text,
            rect: rect.unwrap_or_default(),
        });
    }
    Ok(out)
}
