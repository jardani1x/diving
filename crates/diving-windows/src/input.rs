//! Injected input with SendInput. Every record carries
//! [`INPUT_TAG`](diving_core::safety::INPUT_TAG) so hooks can tell Diving's
//! input from the user's. Absolute pointer moves are checked against the
//! cursor position and corrected, so a click lands on the exact pixel on
//! any monitor layout.

use crate::coords::normalize;
use crate::display;
use crate::util::{point_of, win_error_code};
use diving_core::error::{ErrorCode, ToolError, ToolResult};
use diving_core::geometry::{Point, Rect};
use diving_core::keys::{self, Vk};
use diving_core::platform::InputEvent;
use diving_core::safety::{Button, INPUT_TAG};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, MOUSE_EVENT_FLAGS,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, MapVirtualKeyW,
    SendInput, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Calibrated {
    at: Point,
    screen: Rect,
    nx: i32,
    ny: i32,
    /// False when only SetCursorPos got the pointer there; button events
    /// then press where the pointer is instead of moving it again.
    exact: bool,
}

#[derive(Default)]
pub struct Input {
    last_move: Mutex<Option<Calibrated>>,
    /// Input records Windows accepted (the hook liveness check compares
    /// this with what the hooks saw).
    sent: AtomicU64,
}

fn mouse_input(nx: i32, ny: i32, flags: MOUSE_EVENT_FLAGS, data: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: nx,
                dy: ny,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: INPUT_TAG,
            },
        },
    }
}

fn key_input(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: INPUT_TAG,
            },
        },
    }
}

fn button_flags(b: Button, down: bool) -> MOUSE_EVENT_FLAGS {
    match (b, down) {
        (Button::Left, true) => MOUSEEVENTF_LEFTDOWN,
        (Button::Left, false) => MOUSEEVENTF_LEFTUP,
        (Button::Right, true) => MOUSEEVENTF_RIGHTDOWN,
        (Button::Right, false) => MOUSEEVENTF_RIGHTUP,
        (Button::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
        (Button::Middle, false) => MOUSEEVENTF_MIDDLEUP,
    }
}

const ABS: MOUSE_EVENT_FLAGS =
    MOUSE_EVENT_FLAGS(MOUSEEVENTF_MOVE.0 | MOUSEEVENTF_ABSOLUTE.0 | MOUSEEVENTF_VIRTUALDESK.0);

pub fn cursor_pos() -> ToolResult<Point> {
    let mut p = POINT::default();
    // SAFETY: valid out pointer.
    unsafe { GetCursorPos(&mut p) }.map_err(|e| {
        win_error_code(ErrorCode::SecureDesktop, "Reading the pointer position", &e)
    })?;
    Ok(point_of(p))
}

/// Poll the cursor until it reaches `p` or `within` passes; returns where it is.
fn wait_cursor(p: Point, within: Duration) -> ToolResult<Point> {
    let start = Instant::now();
    loop {
        let now = cursor_pos()?;
        if now == p || start.elapsed() >= within {
            return Ok(now);
        }
        if start.elapsed() < Duration::from_millis(3) {
            std::thread::yield_now();
        } else {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

impl Input {
    pub fn sent(&self) -> u64 {
        self.sent.load(Ordering::SeqCst)
    }

    fn send_raw(&self, inputs: &[INPUT]) -> ToolResult<()> {
        // SAFETY: every INPUT is fully initialised and cbSize matches.
        let n = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
        self.sent.fetch_add(u64::from(n), Ordering::SeqCst);
        if n as usize != inputs.len() {
            let e = windows::core::Error::from_thread();
            return Err(win_error_code(
                ErrorCode::SecureDesktop,
                "Windows refused the input",
                &e,
            )
            .with_recovery(
                "A secure desktop (UAC prompt, lock screen) may be showing; check status and try again.",
            ));
        }
        Ok(())
    }

    fn calibration(&self) -> Option<Calibrated> {
        *self.last_move.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_calibration(&self, c: Option<Calibrated>) {
        *self.last_move.lock().unwrap_or_else(|e| e.into_inner()) = c;
    }

    /// Move the pointer to `p` and check that it got there.
    fn move_to(&self, p: Point) -> ToolResult<()> {
        let screen = display::virtual_screen();
        if !screen.contains(p) {
            return Err(ToolError::invalid(format!(
                "({}, {}) is outside the screen ({}x{} at {}, {}).",
                p.x, p.y, screen.w, screen.h, screen.x, screen.y
            )));
        }
        if let Some(c) = self.calibration()
            && c.at == p
            && c.screen == screen
            && c.exact
        {
            self.send_raw(&[mouse_input(c.nx, c.ny, ABS, 0)])?;
            if wait_cursor(p, Duration::from_millis(60))? == p {
                return Ok(());
            }
        }
        let unit_x = (65535 / (screen.w - 1).max(1)).max(2);
        let unit_y = (65535 / (screen.h - 1).max(1)).max(2);
        let mut nx = normalize(p.x, screen.x, screen.w);
        let mut ny = normalize(p.y, screen.y, screen.h);
        for _ in 0..4 {
            self.send_raw(&[mouse_input(nx, ny, ABS, 0)])?;
            let got = wait_cursor(p, Duration::from_millis(60))?;
            if got == p {
                self.set_calibration(Some(Calibrated {
                    at: p,
                    screen,
                    nx,
                    ny,
                    exact: true,
                }));
                return Ok(());
            }
            let (ex, ey) = (p.x - got.x, p.y - got.y);
            if ex.abs() > 2 || ey.abs() > 2 {
                // Not a rounding difference: something else moved the
                // pointer (the user) or confines it (a game, ClipCursor).
                break;
            }
            // Half-pixel steps cannot jump over the target pixel.
            nx = (nx + ex * unit_x / 2).clamp(0, 65535);
            ny = (ny + ey * unit_y / 2).clamp(0, 65535);
        }
        // SAFETY: plain call.
        let _ = unsafe { SetCursorPos(p.x, p.y) };
        let got = wait_cursor(p, Duration::from_millis(60))?;
        if got == p {
            self.set_calibration(Some(Calibrated {
                at: p,
                screen,
                nx,
                ny,
                exact: false,
            }));
            return Ok(());
        }
        self.set_calibration(None);
        Err(ToolError::platform(format!(
            "The pointer did not reach ({}, {}); it is at ({}, {}).",
            p.x, p.y, got.x, got.y
        ))
        .with_recovery(
            "Something else is moving or confining the pointer. Observe again before retrying.",
        ))
    }

    /// Send a pointer event that happens at `at`: in one record with an
    /// exact absolute move when possible, so it cannot land elsewhere.
    fn pointer_event(&self, at: Point, flags: MOUSE_EVENT_FLAGS, data: u32) -> ToolResult<()> {
        let screen = display::virtual_screen();
        let calibrated = self
            .calibration()
            .filter(|c| c.at == at && c.screen == screen);
        match calibrated {
            Some(c) if c.exact => self.send_raw(&[mouse_input(
                c.nx,
                c.ny,
                MOUSE_EVENT_FLAGS(flags.0 | ABS.0),
                data,
            )]),
            _ => {
                if cursor_pos()? != at {
                    self.move_to(at)?;
                    if let Some(c) = self.calibration().filter(|c| c.exact && c.at == at) {
                        return self.send_raw(&[mouse_input(
                            c.nx,
                            c.ny,
                            MOUSE_EVENT_FLAGS(flags.0 | ABS.0),
                            data,
                        )]);
                    }
                }
                self.send_raw(&[mouse_input(0, 0, flags, data)])
            }
        }
    }

    pub fn send(&self, ev: &InputEvent) -> ToolResult<()> {
        match *ev {
            InputEvent::MouseMove(p) => self.move_to(p),
            InputEvent::MouseButton { button, down, at } => {
                self.pointer_event(at, button_flags(button, down), 0)
            }
            InputEvent::Wheel {
                at,
                delta,
                horizontal,
            } => {
                let flags = if horizontal {
                    MOUSEEVENTF_HWHEEL
                } else {
                    MOUSEEVENTF_WHEEL
                };
                self.pointer_event(at, flags, delta as u32)
            }
            InputEvent::Key { vk, down } => self.send_raw(&[key_record(vk, down)]),
            InputEvent::Unicode { unit, down } => {
                let mut flags = KEYEVENTF_UNICODE;
                if !down {
                    flags |= KEYEVENTF_KEYUP;
                }
                self.send_raw(&[key_input(0, unit, flags)])
            }
        }
    }
}

fn key_record(vk: Vk, down: bool) -> INPUT {
    // SAFETY: plain table lookup.
    let scan = unsafe { MapVirtualKeyW(u32::from(vk.0), MAPVK_VK_TO_VSC) } as u16;
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if keys::is_extended(vk) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    key_input(vk.0, scan, flags)
}
