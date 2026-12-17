//! Screen capture with GDI. Reads what the user sees (DWM-composed), in
//! physical pixels; windows marked WDA_EXCLUDEFROMCAPTURE (Diving's own
//! indicator) are left out by Windows itself.

use diving_core::error::{ErrorCode, ToolError, ToolResult};
use diving_core::geometry::Rect;
use diving_core::image::Image;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HGDIOBJ, ReleaseDC, SRCCOPY, SelectObject,
};

/// Largest side Diving captures in one go (a 16K wide desktop is plenty).
const MAX_SIDE: i32 = 16384;

pub fn capture(region: Rect) -> ToolResult<Image> {
    if region.w <= 0 || region.h <= 0 {
        return Err(ToolError::invalid("The capture region is empty."));
    }
    if region.w > MAX_SIDE || region.h > MAX_SIDE {
        return Err(ToolError::invalid(format!(
            "The capture region {}x{} is larger than {MAX_SIDE} pixels on a side.",
            region.w, region.h
        )));
    }
    let (w, h) = (region.w, region.h);
    // SAFETY: every GDI object created here is released on every path below;
    // the DIB's pixel memory is read only while the bitmap is alive.
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return Err(ToolError::new(
                ErrorCode::SecureDesktop,
                "The screen cannot be read right now.",
            ));
        }
        let mem = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                // Negative height: rows top to bottom.
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let result = match CreateDIBSection(Some(mem), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bmp) if !bits.is_null() => {
                let old = SelectObject(mem, HGDIOBJ(bmp.0));
                let blt = BitBlt(
                    mem,
                    0,
                    0,
                    w,
                    h,
                    Some(screen),
                    region.x,
                    region.y,
                    SRCCOPY | CAPTUREBLT,
                );
                let out = match blt {
                    Ok(()) => {
                        let len = w as usize * h as usize * 4;
                        let mut bgra = std::slice::from_raw_parts(bits as *const u8, len).to_vec();
                        // GDI leaves the alpha byte undefined (usually 0).
                        for px in bgra.chunks_exact_mut(4) {
                            px[3] = 255;
                        }
                        Image::from_bgra(w as u32, h as u32, bgra).ok_or_else(|| {
                            ToolError::platform("The captured image had an unexpected size.")
                        })
                    }
                    Err(e) => Err(ToolError::new(
                        ErrorCode::SecureDesktop,
                        format!("The screen cannot be read right now ({e})."),
                    )
                    .with_recovery(
                        "The workstation may be locked or a secure desktop may be showing; try again later.",
                    )),
                };
                SelectObject(mem, old);
                let _ = DeleteObject(HGDIOBJ(bmp.0));
                out
            }
            Ok(bmp) => {
                let _ = DeleteObject(HGDIOBJ(bmp.0));
                Err(ToolError::platform(
                    "Could not allocate the capture bitmap.",
                ))
            }
            Err(e) => Err(ToolError::platform(format!(
                "Could not allocate a {w}x{h} capture bitmap ({e})."
            ))),
        };
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        result
    }
}
