//! Diving's questions to the user ("Allow this action?"; later "Resume
//! agents?"): a small dialog of its own, window class `Diving.Confirm`,
//! shown on the thread that asks and run by its own message loop until the
//! user answers, the time runs out, or the caller ends it.
//!
//! Buttons that grant something count only the user's own press:
//!
//! - The loop takes keyboard and mouse messages from the input queue apart
//!   from everything else, so a message a program posted is known as such,
//!   whatever Windows would report for it.
//! - Keyboard and mouse input that is not the user's (posted, `SendInput`
//!   by any program, Diving included, or made by the system) never reaches
//!   the controls: it cannot press a button, move the focus or close the
//!   question. A press of a granting button made that way is noted.
//! - When a granting button fires, the handler checks the input message
//!   being handled with `diving_core::safety::users_press`: not sent by
//!   another thread (`BM_CLICK`, UI Automation's Invoke), from the hardware,
//!   a press on that very button, for a key press on a button the user's
//!   own input selected, and only once the question has been in front,
//!   unmoved, for [`ARM_DELAY`]. The granting buttons stay disabled until
//!   then.
//! - Moving the question or opening its system menu needs the user's input
//!   too; closing it (which denies) does not.
//!
//! Denying needs no check: a program may deny.
//!
//! Not a Windows task dialog: those need ComCtl32 version 6 through a
//! manifest (an executable without one would not even start), and they
//! report clicks through internal notifications, too far from the input
//! message that made them to check it.

use crate::confirm_model::{self, ARM_DELAY, Metrics, Question, TEXT_WIDTH};
use crate::overlay::scale;
use crate::util::wide;
use diving_core::geometry::{Point, Rect};
use diving_core::safety::{MessageSource, NotTheUser, Press, users_press};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::time::Instant;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    COLOR_BTNFACE, COLOR_BTNTEXT, CreateFontIndirectW, DRAW_TEXT_FORMAT, DT_CALCRECT,
    DT_EDITCONTROL, DT_NOPREFIX, DT_SINGLELINE, DT_WORDBREAK, DeleteObject, DrawTextW, FW_SEMIBOLD,
    GetDC, GetSysColor, GetSysColorBrush, HDC, HFONT, HGDIOBJ, LOGFONTW, ReleaseDC, SelectObject,
    SetBkColor, SetTextColor,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemServices::{SS_EDITCONTROL, SS_LEFT, SS_NOPREFIX};
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForWindow, SystemParametersInfoForDpi,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetFocus, IsWindowEnabled, SetFocus, VK_ESCAPE, VK_RETURN, VK_SPACE,
};
use windows::Win32::UI::Input::{
    GetCurrentInputMessageSource, IMDT_UNAVAILABLE, IMO_HARDWARE, IMO_INJECTED, IMO_SYSTEM,
    INPUT_MESSAGE_SOURCE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BN_CLICKED, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CreateWindowExW, DC_HASDEFID, DM_GETDEFID,
    DefWindowProcW, DestroyWindow, DispatchMessageW, FLASHW_ALL, FLASHW_TIMERNOFG, FLASHWINFO,
    FlashWindowEx, GetDlgCtrlID, GetDlgItem, GetForegroundWindow, HMENU, ISMEX_CALLBACK,
    ISMEX_NOTIFY, ISMEX_SEND, InSendMessageEx, IsChild, IsDialogMessageW, IsIconic,
    IsWindowVisible, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, NONCLIENTMETRICSW,
    PEEK_MESSAGE_REMOVE_TYPE, PM_QS_INPUT, PM_QS_PAINT, PM_QS_POSTMESSAGE, PM_QS_SENDMESSAGE,
    PM_REMOVE, PeekMessageW, PostQuitMessage, QS_ALLINPUT, QS_POINTER, QS_TOUCH,
    QUEUE_STATUS_FLAGS, SC_CLOSE, SPI_GETNONCLIENTMETRICS, SW_SHOWNORMAL, SWP_HIDEWINDOW,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SendMessageW, SetForegroundWindow,
    SetWindowDisplayAffinity, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage,
    WA_INACTIVE, WDA_EXCLUDEFROMCAPTURE, WINDOW_EX_STYLE, WINDOW_STYLE, WINDOWPOS, WM_ACTIVATE,
    WM_CLOSE, WM_COMMAND, WM_CTLCOLORSTATIC, WM_DPICHANGED, WM_KEYDOWN, WM_KEYFIRST, WM_KEYLAST,
    WM_KEYUP, WM_LBUTTONUP, WM_MOUSEFIRST, WM_MOUSELAST, WM_NCMOUSEMOVE, WM_NCXBUTTONDBLCLK,
    WM_POINTERROUTEDRELEASED, WM_POINTERUP, WM_QUIT, WM_SETFONT, WM_SYSCOMMAND, WM_TOUCH,
    WM_WINDOWPOSCHANGED, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_DISABLED, WS_EX_APPWINDOW,
    WS_EX_CONTROLPARENT, WS_EX_DLGMODALFRAME, WS_EX_TOPMOST, WS_GROUP, WS_POPUP, WS_SYSMENU,
    WS_TABSTOP, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

pub const CONFIRM_CLASS: &str = "Diving.Confirm";
/// The status line under the text (who may answer, what was ignored, the
/// time left). The buttons' ids are their choices' ids.
pub const STATUS_ID: i32 = 10;
const HEADING_ID: i32 = 11;
const FIRST_PARAGRAPH_ID: i32 = 12;
/// The loop wakes at least this often to count down, arm the buttons and
/// call `end`.
const TICK_MS: u32 = 200;
/// Touch and pen input, which the SDK's `QS_INPUT` (older headers) leaves
/// out.
const QS_TOUCH_AND_PEN: u32 = QS_TOUCH | QS_POINTER;
/// Keyboard, mouse, touch and pen messages, from the input queue only.
const FROM_INPUT_QUEUE: PEEK_MESSAGE_REMOVE_TYPE = PEEK_MESSAGE_REMOVE_TYPE(
    PM_REMOVE.0 | PM_QS_INPUT.0 | (QS_TOUCH_AND_PEN << 16) | PM_QS_SENDMESSAGE.0,
);
/// Everything but the input queue: posted messages and timers, painting.
const FROM_OTHER_QUEUES: PEEK_MESSAGE_REMOVE_TYPE = PEEK_MESSAGE_REMOVE_TYPE(
    PM_REMOVE.0 | PM_QS_POSTMESSAGE.0 | PM_QS_PAINT.0 | PM_QS_SENDMESSAGE.0,
);

const STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_CLIPCHILDREN.0);
const EX_STYLE: WINDOW_EX_STYLE = WINDOW_EX_STYLE(
    WS_EX_TOPMOST.0 | WS_EX_DLGMODALFRAME.0 | WS_EX_CONTROLPARENT.0 | WS_EX_APPWINDOW.0,
);

/// How a question ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// This choice; one that grants only by the user's own press.
    Chosen(i32),
    TimedOut,
    /// The caller's `end` said so (a stop, or the call was cancelled), or
    /// the thread's message loop was told to quit.
    Ended,
    /// The dialog could not be shown.
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub outcome: Outcome,
    /// Presses of granting buttons that were not the user's, in order.
    pub ignored: Vec<NotTheUser>,
}

/// The keyboard, mouse, touch or pen message being handled.
#[derive(Clone, Copy, Debug)]
struct Captured {
    source: MessageSource,
    message: u32,
    window: isize,
    key: usize,
}

struct Dialog {
    question: Question,
    outcome: Option<Outcome>,
    ignored: Vec<NotTheUser>,
    last_ignored: Option<NotTheUser>,
    /// The timeout counts from here.
    shown_at: Instant,
    /// In front and unmoved since then; `None` while it is not.
    settled_since: Option<Instant>,
    /// The granting buttons are enabled.
    armed: bool,
    /// The countdown's last shown value, in seconds.
    shown_secs: u128,
    /// Body and heading fonts, for the current DPI.
    fonts: Option<(HFONT, HFONT)>,
    /// The control the keyboard focus was put on by the user's own input,
    /// or by Diving (only ever the default choice).
    user_focus: Option<HWND>,
}

thread_local! {
    static DIALOG: RefCell<Option<Dialog>> = const { RefCell::new(None) };
    static CURRENT: Cell<Option<Captured>> = const { Cell::new(None) };
}

/// Ask `question` and wait for the answer, on this thread. `end` is called
/// a few times a second; when it returns true the question goes away with
/// [`Outcome::Ended`].
pub fn ask(question: &Question, end: &dyn Fn() -> bool) -> Asked {
    let failed = |e: String| Asked {
        outcome: Outcome::Failed(e),
        ignored: Vec::new(),
    };
    if !question.is_well_formed() {
        return failed("the question is not well formed".into());
    }
    if DIALOG.with(|d| d.borrow().is_some()) {
        return failed("another question is open on this thread".into());
    }
    // SAFETY: the window and its controls are created, used and destroyed
    // on this thread, within this call.
    let window = match unsafe { create(question) } {
        Ok(w) => w,
        Err(e) => return failed(e),
    };
    // SAFETY: this thread's message loop for the window just created.
    let outcome = unsafe { run(window, end) };
    // SAFETY: our own window; its fonts are freed once the controls that
    // used them are gone.
    unsafe {
        let _ = DestroyWindow(window);
    }
    let state = DIALOG.with(|d| d.borrow_mut().take());
    if let Some((body, heading)) = state.as_ref().and_then(|s| s.fonts) {
        // SAFETY: fonts this module made and no window uses any more.
        unsafe {
            let _ = DeleteObject(HGDIOBJ(body.0));
            let _ = DeleteObject(HGDIOBJ(heading.0));
        }
    }
    Asked {
        outcome,
        ignored: state.map(|s| s.ignored).unwrap_or_default(),
    }
}

/// SAFETY: call on the thread that will run the dialog's loop.
unsafe fn create(q: &Question) -> Result<HWND, String> {
    // SAFETY: plain Win32 calls; every handle made here is this thread's.
    unsafe {
        let inst = GetModuleHandleW(None)
            .map(|m| HINSTANCE(m.0))
            .map_err(|e| format!("GetModuleHandleW: {e}"))?;
        let class = wide(CONFIRM_CLASS);
        crate::ui::register_class(
            inst,
            PCWSTR(class.as_ptr()),
            Some(dialog_proc),
            GetSysColorBrush(COLOR_BTNFACE),
        )?;
        // Made on the monitor it will show on, so it has that monitor's DPI
        // from the start.
        let (work, _) = crate::ui::work_area_near(q.near);
        let title = wide(&q.title);
        let window = CreateWindowExW(
            EX_STYLE,
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            STYLE,
            work.x,
            work.y,
            100,
            100,
            None,
            None,
            Some(inst),
            None,
        )
        .map_err(|e| format!("the question's window: {e}"))?;
        DIALOG.with(|d| {
            *d.borrow_mut() = Some(Dialog {
                question: q.clone(),
                outcome: None,
                ignored: Vec::new(),
                last_ignored: None,
                shown_at: Instant::now(),
                settled_since: None,
                armed: false,
                shown_secs: 0,
                fonts: None,
                user_focus: None,
            })
        });
        if let Err(e) = add_controls(window, inst, q) {
            DIALOG.with(|d| d.borrow_mut().take());
            let _ = DestroyWindow(window);
            return Err(e);
        }
        relayout(window, GetDpiForWindow(window), None);
        // Agents never see Diving's windows (invariant 7); where the
        // exclusion does not take, screenshots mask the window instead.
        let _ = SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE);
        let _ = ShowWindow(window, SW_SHOWNORMAL);
        // To the front if Windows lets this process; otherwise the taskbar
        // button flashes until the user brings it there.
        let _ = SetForegroundWindow(window);
        if GetForegroundWindow() != window {
            let flash = FLASHWINFO {
                cbSize: size_of::<FLASHWINFO>() as u32,
                hwnd: window,
                dwFlags: FLASHW_ALL | FLASHW_TIMERNOFG,
                uCount: 0,
                dwTimeout: 0,
            };
            let _ = FlashWindowEx(&flash);
        }
        focus_default(window);
        DIALOG.with(|d| {
            if let Some(d) = d.borrow_mut().as_mut() {
                d.shown_at = Instant::now();
            }
        });
        Ok(window)
    }
}

/// SAFETY: `window` is this thread's dialog window.
unsafe fn add_controls(window: HWND, inst: HINSTANCE, q: &Question) -> Result<(), String> {
    let text_style = WINDOW_STYLE(SS_LEFT.0 | SS_NOPREFIX.0 | SS_EDITCONTROL.0);
    let mut controls: Vec<(PCWSTR, String, WINDOW_STYLE, i32)> =
        vec![(w!("STATIC"), q.heading.clone(), text_style, HEADING_ID)];
    for (i, p) in q.paragraphs.iter().enumerate() {
        controls.push((
            w!("STATIC"),
            p.clone(),
            text_style,
            FIRST_PARAGRAPH_ID + i as i32,
        ));
    }
    controls.push((
        w!("STATIC"),
        q.status(q.timeout, None),
        text_style,
        STATUS_ID,
    ));
    for (i, c) in q.choices.iter().enumerate() {
        let kind = if c.id == q.default {
            BS_DEFPUSHBUTTON
        } else {
            BS_PUSHBUTTON
        };
        let mut style = WS_TABSTOP | WINDOW_STYLE(kind as u32);
        if i == 0 {
            style |= WS_GROUP;
        }
        // Granting buttons wake up once the question has settled.
        if c.grants {
            style |= WS_DISABLED;
        }
        controls.push((w!("BUTTON"), c.label.clone(), style, c.id));
    }
    for (class, text, style, id) in controls {
        let text = wide(&text);
        // SAFETY: a child of our own window; the strings outlive the call.
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                PCWSTR(text.as_ptr()),
                WS_CHILD | WS_VISIBLE | style,
                0,
                0,
                0,
                0,
                Some(window),
                Some(HMENU(id as isize as *mut c_void)),
                Some(inst),
                None,
            )
        }
        .map_err(|e| format!("a control of the question: {e}"))?;
    }
    Ok(())
}

/// Fonts, sizes and places for `dpi`; the window goes to `at` (the rectangle
/// Windows suggests after a DPI change) or to its place on the monitor.
///
/// SAFETY: `window` is this thread's dialog window.
unsafe fn relayout(window: HWND, dpi: u32, at: Option<RECT>) {
    let Some(q) = DIALOG.with(|d| d.borrow().as_ref().map(|d| d.question.clone())) else {
        return;
    };
    // SAFETY: GDI objects made, used and freed here or kept in DIALOG; the
    // device context is released before returning.
    unsafe {
        let mut ncm = NONCLIENTMETRICSW {
            cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
            ..Default::default()
        };
        let mut body_lf = if SystemParametersInfoForDpi(
            SPI_GETNONCLIENTMETRICS.0,
            ncm.cbSize,
            Some((&mut ncm as *mut NONCLIENTMETRICSW).cast()),
            0,
            dpi,
        )
        .is_ok()
        {
            ncm.lfMessageFont
        } else {
            let mut lf = LOGFONTW {
                lfHeight: -scale(12, dpi),
                ..Default::default()
            };
            let face: Vec<u16> = "Segoe UI".encode_utf16().collect();
            lf.lfFaceName[..face.len()].copy_from_slice(&face);
            lf
        };
        if body_lf.lfHeight == 0 {
            body_lf.lfHeight = -scale(12, dpi);
        }
        let mut heading_lf = body_lf;
        heading_lf.lfHeight = body_lf.lfHeight * 4 / 3;
        heading_lf.lfWeight = FW_SEMIBOLD.0 as i32;
        let body = CreateFontIndirectW(&body_lf);
        let heading = CreateFontIndirectW(&heading_lf);

        let width = scale(TEXT_WIDTH, dpi);
        let dc = GetDC(Some(window));
        let measure = |font: HFONT, text: &str, wrap: bool| -> (i32, i32) {
            let mut units: Vec<u16> = text.encode_utf16().collect();
            if units.is_empty() {
                units.push(u16::from(b' '));
            }
            let mut r = RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: 0,
            };
            let format: DRAW_TEXT_FORMAT = DT_CALCRECT
                | DT_NOPREFIX
                | if wrap {
                    DT_WORDBREAK | DT_EDITCONTROL
                } else {
                    DT_SINGLELINE
                };
            let old = SelectObject(dc, HGDIOBJ(font.0));
            DrawTextW(dc, &mut units, &mut r, format);
            SelectObject(dc, old);
            (r.right - r.left, r.bottom - r.top)
        };
        let metrics = Metrics {
            dpi,
            text_width: width,
            heading: measure(heading, &q.heading, true).1,
            paragraphs: q
                .paragraphs
                .iter()
                .map(|p| measure(body, p, true).1)
                .collect(),
            status: measure(body, &q.longest_status(), true).1,
            line: measure(body, "Ag", false).1,
            labels: q
                .choices
                .iter()
                .map(|c| measure(body, &c.label, false).0)
                .collect(),
        };
        ReleaseDC(Some(window), dc);
        let layout = confirm_model::layout(&metrics);

        let put = |id: i32, r: Rect, font: HFONT| {
            if let Ok(h) = GetDlgItem(Some(window), id) {
                SendMessageW(
                    h,
                    WM_SETFONT,
                    Some(WPARAM(font.0 as usize)),
                    Some(LPARAM(1)),
                );
                let _ = SetWindowPos(h, None, r.x, r.y, r.w, r.h, SWP_NOZORDER | SWP_NOACTIVATE);
            }
        };
        put(HEADING_ID, layout.heading, heading);
        for (i, r) in layout.paragraphs.iter().enumerate() {
            put(FIRST_PARAGRAPH_ID + i as i32, *r, body);
        }
        put(STATUS_ID, layout.status, body);
        for (c, r) in q.choices.iter().zip(&layout.buttons) {
            put(c.id, *r, body);
        }

        let mut frame = RECT {
            left: 0,
            top: 0,
            right: layout.size.0,
            bottom: layout.size.1,
        };
        let _ = AdjustWindowRectExForDpi(&mut frame, STYLE, false, EX_STYLE, dpi);
        let size = (frame.right - frame.left, frame.bottom - frame.top);
        let pos = match at {
            Some(r) => Point::new(r.left, r.top),
            None => {
                let (work, _) = crate::ui::work_area_near(q.near);
                confirm_model::place(work, size, q.near)
            }
        };
        let _ = SetWindowPos(
            window,
            None,
            pos.x,
            pos.y,
            size.0,
            size.1,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );

        let old = DIALOG.with(|d| {
            d.borrow_mut()
                .as_mut()
                .and_then(|d| d.fonts.replace((body, heading)))
        });
        if let Some((b, h)) = old {
            let _ = DeleteObject(HGDIOBJ(b.0));
            let _ = DeleteObject(HGDIOBJ(h.0));
        }
    }
}

/// The dialog's message loop: until an answer, the timeout or `end`.
///
/// SAFETY: `window` is this thread's dialog window.
unsafe fn run(window: HWND, end: &dyn Fn() -> bool) -> Outcome {
    loop {
        if let Some(o) = tick(window, end) {
            return o;
        }
        let mut msg = MSG::default();
        // SAFETY: the loop's own calls, with a valid MSG; sent messages are
        // handled inside them.
        unsafe {
            // Input first, from the input queue alone (the hardware, or
            // SendInput); then the other queues, where a keyboard or mouse
            // message can only be one a program posted; then anything left.
            let from_input = PeekMessageW(&mut msg, None, 0, 0, FROM_INPUT_QUEUE).as_bool();
            let got = from_input
                || PeekMessageW(&mut msg, None, 0, 0, FROM_OTHER_QUEUES).as_bool()
                || PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool();
            if !got {
                let _ = MsgWaitForMultipleObjectsEx(
                    None,
                    TICK_MS,
                    QUEUE_STATUS_FLAGS(QS_ALLINPUT.0 | QS_TOUCH_AND_PEN),
                    MWMO_INPUTAVAILABLE,
                );
                continue;
            }
            if msg.message == WM_QUIT {
                // Someone ended this thread's loop: pass it on, deny.
                PostQuitMessage(msg.wParam.0 as i32);
                return Outcome::Ended;
            }
            let captured = capture(&msg, from_input);
            if let Some(c) = captured
                && c.source != MessageSource::Hardware
            {
                // Not the user's: it reaches no control.
                dropped(window, &msg, c);
                continue;
            }
            let focus_before = GetFocus();
            CURRENT.set(captured);
            if !intercepted(window, &msg) && !IsDialogMessageW(window, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            CURRENT.set(None);
            if captured.is_some() {
                // Where the user's own input put the focus.
                let focus = GetFocus();
                if focus != focus_before && IsChild(window, focus).as_bool() {
                    set_user_focus(Some(focus));
                }
            }
        }
    }
}

/// Keyboard, mouse, touch and pen messages (not the hover and leave
/// notices that Windows posts for `TrackMouseEvent`).
fn is_input(m: u32) -> bool {
    (WM_KEYFIRST..=WM_KEYLAST).contains(&m)
        || (WM_MOUSEFIRST..=WM_MOUSELAST).contains(&m)
        || (WM_NCMOUSEMOVE..=WM_NCXBUTTONDBLCLK).contains(&m)
        || (WM_TOUCH..=WM_POINTERROUTEDRELEASED).contains(&m)
}

/// Where the message just taken came from, if it is input.
fn capture(msg: &MSG, from_input_queue: bool) -> Option<Captured> {
    if !is_input(msg.message) {
        return None;
    }
    let source = if from_input_queue {
        let mut src = INPUT_MESSAGE_SOURCE::default();
        // SAFETY: a valid out pointer, for the message this thread just
        // took from its input queue.
        let known = unsafe { GetCurrentInputMessageSource(&mut src) }.is_ok();
        match src.originId {
            _ if !known || src.deviceType == IMDT_UNAVAILABLE => MessageSource::Unknown,
            IMO_HARDWARE => MessageSource::Hardware,
            IMO_INJECTED => MessageSource::Injected,
            IMO_SYSTEM => MessageSource::System,
            _ => MessageSource::Unknown,
        }
    } else {
        MessageSource::Posted
    };
    Some(Captured {
        source,
        message: msg.message,
        window: msg.hwnd.0 as isize,
        key: msg.wParam.0,
    })
}

/// The messages with which a click, tap or key press fires a button: the
/// mouse button let go, a touch or pen lifted, Space let go, or Enter
/// (handled by [`intercepted`]).
fn pressed_by(c: Captured) -> bool {
    c.message == WM_LBUTTONUP
        || c.message == WM_POINTERUP
        || (c.message == WM_KEYUP && c.key == usize::from(VK_SPACE.0))
        || (c.message == WM_KEYDOWN && c.key == usize::from(VK_RETURN.0))
}

fn is_key(c: Captured) -> bool {
    (WM_KEYFIRST..=WM_KEYLAST).contains(&c.message)
}

/// The granting choice whose button `h` is, if any.
fn granting_choice(window: HWND, h: HWND) -> Option<i32> {
    // SAFETY: plain queries.
    let id = unsafe {
        if h.is_invalid() || !IsChild(window, h).as_bool() {
            return None;
        }
        GetDlgCtrlID(h)
    };
    DIALOG.with(|d| {
        d.borrow()
            .as_ref()
            .and_then(|d| d.question.choice(id))
            .filter(|c| c.grants)
            .map(|c| c.id)
    })
}

/// A keyboard or mouse message that reaches no control: noted when it
/// would have pressed a granting button.
fn dropped(window: HWND, msg: &MSG, c: Captured) {
    if !pressed_by(c) {
        return;
    }
    let on_granting = granting_choice(window, msg.hwnd).is_some()
        || (c.message == WM_KEYDOWN
            && c.key == usize::from(VK_RETURN.0)
            // SAFETY: a plain query.
            && granting_choice(window, unsafe { GetFocus() }).is_some());
    if !on_granting {
        return;
    }
    let press = Press {
        source: c.source,
        on_the_button: true,
        sent_by_another_thread: false,
        focus_by_user: true,
        armed: true,
    };
    if let Err(why) = users_press(press) {
        ignore(window, why);
    }
}

/// Enter presses the focused button (else the default); Esc chooses the
/// default. Handled here, not by the dialog manager, so it is certain
/// which button a key press was on.
///
/// SAFETY: `window` is this thread's dialog window.
unsafe fn intercepted(window: HWND, msg: &MSG) -> bool {
    if msg.message != WM_KEYDOWN {
        return false;
    }
    let key = msg.wParam.0 as u16;
    if key != VK_RETURN.0 && key != VK_ESCAPE.0 {
        return false;
    }
    let Some(default) = DIALOG.with(|d| d.borrow().as_ref().map(|d| d.question.default)) else {
        return false;
    };
    // SAFETY: plain queries on our own windows.
    let (focused, id) = unsafe {
        let f = GetFocus();
        let id = if IsChild(window, f).as_bool() {
            GetDlgCtrlID(f)
        } else {
            0
        };
        (f, id)
    };
    let is_choice = DIALOG.with(|d| {
        d.borrow()
            .as_ref()
            .is_some_and(|d| d.question.choice(id).is_some())
    });
    if key == VK_RETURN.0 && is_choice {
        clicked(window, id, focused);
    } else {
        choose(default);
    }
    true
}

/// Count down, arm or disarm the granting buttons, and tell whether it is
/// over.
fn tick(window: HWND, end: &dyn Fn() -> bool) -> Option<Outcome> {
    if let Some(o) = DIALOG.with(|d| d.borrow().as_ref().and_then(|d| d.outcome.clone())) {
        return Some(o);
    }
    if end() {
        return Some(Outcome::Ended);
    }
    let (elapsed, timeout) = DIALOG.with(|d| {
        d.borrow()
            .as_ref()
            .map(|d| (d.shown_at.elapsed(), d.question.timeout))
    })?;
    if elapsed >= timeout {
        return Some(Outcome::TimedOut);
    }
    // SAFETY: plain queries on our own window.
    let in_front = unsafe {
        GetForegroundWindow() == window
            && IsWindowVisible(window).as_bool()
            && !IsIconic(window).as_bool()
    };
    let settled = DIALOG.with(|d| {
        let mut d = d.borrow_mut();
        let d = d.as_mut()?;
        if in_front {
            Some(d.settled_since.get_or_insert_with(Instant::now).elapsed())
        } else {
            d.settled_since = None;
            None
        }
    });
    set_armed(window, settled.is_some_and(|s| s >= ARM_DELAY));
    if in_front {
        keep_focus(window);
    }
    let secs = (timeout - elapsed).as_millis().div_ceil(1000);
    let changed = DIALOG.with(|d| {
        let mut d = d.borrow_mut();
        let d = d.as_mut()?;
        (d.shown_secs != secs).then(|| d.shown_secs = secs)
    });
    if changed.is_some() {
        show_status(window);
    }
    None
}

/// The question moved, was hidden, or left the front: the granting buttons
/// wait again until it has settled.
fn unsettle(window: HWND) {
    DIALOG.with(|d| {
        if let Ok(mut d) = d.try_borrow_mut()
            && let Some(d) = d.as_mut()
        {
            d.settled_since = None;
        }
    });
    set_armed(window, false);
}

fn set_armed(window: HWND, on: bool) {
    let change = DIALOG.with(|d| {
        let mut d = d.try_borrow_mut().ok()?;
        let d = d.as_mut()?;
        if d.armed == on {
            return None;
        }
        d.armed = on;
        let ids: Vec<i32> = d
            .question
            .choices
            .iter()
            .filter(|c| c.grants)
            .map(|c| c.id)
            .collect();
        Some(ids)
    });
    let Some(ids) = change else {
        return;
    };
    // SAFETY: our own controls, on their thread.
    unsafe {
        if !on && granting_choice(window, GetFocus()).is_some() {
            // Never leave the focus on a button about to be disabled. (Only
            // while in front: SetFocus would bring the question back.)
            if GetForegroundWindow() == window {
                focus_default(window);
            } else {
                set_user_focus(None);
            }
        }
        for id in ids {
            if let Ok(b) = GetDlgItem(Some(window), id) {
                let _ = EnableWindow(b, on);
            }
        }
    }
}

/// Put back the focus where the user's own input (or Diving) put it, when
/// something else moved it: a button takes the focus when a program sends
/// it `BM_CLICK`, and a program attached to this thread's input can call
/// `SetFocus`. Only while the question is in front (`SetFocus` activates).
fn keep_focus(window: HWND) {
    let Some(user) = DIALOG.with(|d| d.borrow().as_ref().map(|d| d.user_focus)) else {
        return;
    };
    // SAFETY: plain queries and our own controls, on their thread.
    unsafe {
        let focus = GetFocus();
        match user {
            Some(u) if focus == u => {}
            Some(u) if IsWindowEnabled(u).as_bool() => {
                let _ = SetFocus(Some(u));
            }
            _ => focus_default(window),
        }
    }
}

/// Put the focus on the default choice: the one place Diving itself puts
/// it.
fn focus_default(window: HWND) {
    let Some(default) = DIALOG.with(|d| d.borrow().as_ref().map(|d| d.question.default)) else {
        return;
    };
    // SAFETY: our own control, on its thread.
    unsafe {
        if let Ok(b) = GetDlgItem(Some(window), default) {
            let _ = SetFocus(Some(b));
            set_user_focus(Some(b));
        }
    }
}

fn set_user_focus(h: Option<HWND>) {
    DIALOG.with(|d| {
        if let Ok(mut d) = d.try_borrow_mut()
            && let Some(d) = d.as_mut()
        {
            d.user_focus = h;
        }
    });
}

fn show_status(window: HWND) {
    let text = DIALOG.with(|d| {
        d.borrow().as_ref().map(|d| {
            let left = d.question.timeout.saturating_sub(d.shown_at.elapsed());
            d.question.status(left, d.last_ignored)
        })
    });
    if let Some(text) = text {
        let text = wide(&text);
        // SAFETY: our own control; the string outlives the call.
        unsafe {
            if let Ok(h) = GetDlgItem(Some(window), STATUS_ID) {
                let _ = SetWindowTextW(h, PCWSTR(text.as_ptr()));
            }
        }
    }
}

fn choose(id: i32) {
    DIALOG.with(|d| {
        if let Ok(mut d) = d.try_borrow_mut()
            && let Some(d) = d.as_mut()
            && d.outcome.is_none()
        {
            d.outcome = Some(Outcome::Chosen(id));
        }
    });
}

fn ignore(window: HWND, why: NotTheUser) {
    DIALOG.with(|d| {
        if let Ok(mut d) = d.try_borrow_mut()
            && let Some(d) = d.as_mut()
        {
            d.ignored.push(why);
            d.last_ignored = Some(why);
        }
    });
    show_status(window);
}

/// A button fired (`from` is the control the notification names).
fn clicked(window: HWND, id: i32, from: HWND) {
    let state = DIALOG.with(|d| {
        d.borrow().as_ref().and_then(|d| {
            d.question
                .choice(id)
                .map(|c| (c.grants, d.armed, d.user_focus))
        })
    });
    let Some((grants, armed, user_focus)) = state else {
        return;
    };
    if !grants {
        choose(id);
        return;
    }
    // SAFETY: plain queries.
    let (button, sent, focus, in_front) = unsafe {
        (
            GetDlgItem(Some(window), id).unwrap_or_default(),
            InSendMessageEx(None) & (ISMEX_SEND | ISMEX_NOTIFY | ISMEX_CALLBACK) != 0,
            GetFocus(),
            GetForegroundWindow() == window,
        )
    };
    let current = CURRENT.get();
    let on_the_button = !button.is_invalid()
        && from == button
        && current.is_some_and(|c| c.window == button.0 as isize && pressed_by(c));
    let by_key = current.is_some_and(is_key);
    let press = Press {
        source: current.map_or(MessageSource::Unknown, |c| c.source),
        on_the_button,
        sent_by_another_thread: sent,
        focus_by_user: !by_key || (focus == button && user_focus == Some(button)),
        // SAFETY: a plain query.
        armed: armed && in_front && unsafe { IsWindowEnabled(button) }.as_bool(),
    };
    match users_press(press) {
        Ok(()) => choose(id),
        Err(why) => ignore(window, why),
    }
}

/// Whether the message being handled is the user's own input, handled by
/// this loop and not sent by another thread.
fn users_input() -> bool {
    // SAFETY: a plain query.
    let sent = unsafe { InSendMessageEx(None) } & (ISMEX_SEND | ISMEX_NOTIFY | ISMEX_CALLBACK) != 0;
    !sent
        && CURRENT
            .get()
            .is_some_and(|c| c.source == MessageSource::Hardware)
}

unsafe extern "system" fn dialog_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            if (wp.0 >> 16) as u32 & 0xffff == BN_CLICKED {
                clicked(hwnd, (wp.0 & 0xffff) as i32, HWND(lp.0 as *mut c_void));
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            // The close box, Alt+F4, or a program: the safe default.
            if let Some(default) = DIALOG.with(|d| d.borrow().as_ref().map(|d| d.question.default))
            {
                choose(default);
            }
            LRESULT(0)
        }
        WM_SYSCOMMAND => {
            if (wp.0 as u32 & 0xfff0) == SC_CLOSE {
                // SAFETY: handled as WM_CLOSE (denies).
                return unsafe { dialog_proc(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
            }
            // Moving the question, its system menu: only the user may.
            if users_input() {
                // SAFETY: default handling, with the arguments we were given.
                unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
            } else {
                LRESULT(0)
            }
        }
        DM_GETDEFID => {
            let default = DIALOG.with(|d| d.borrow().as_ref().map(|d| d.question.default));
            LRESULT(default.map_or(0, |id| ((DC_HASDEFID as isize) << 16) | id as isize))
        }
        WM_ACTIVATE => {
            unsettle(hwnd);
            if (wp.0 & 0xffff) as u32 != WA_INACTIVE {
                // Back to the control the user (or Diving) had chosen.
                let target = DIALOG
                    .with(|d| d.borrow().as_ref().and_then(|d| d.user_focus))
                    // SAFETY: a plain query.
                    .filter(|&f| unsafe { IsWindowEnabled(f) }.as_bool());
                match target {
                    // SAFETY: our own control.
                    Some(f) => unsafe {
                        let _ = SetFocus(Some(f));
                    },
                    None => focus_default(hwnd),
                }
            }
            LRESULT(0)
        }
        WM_WINDOWPOSCHANGED => {
            // SAFETY: for this message lParam points to a WINDOWPOS.
            let flags = unsafe { (*(lp.0 as *const WINDOWPOS)).flags };
            let still = SWP_NOMOVE.0 | SWP_NOSIZE.0;
            if flags.0 & still != still || flags.0 & SWP_HIDEWINDOW.0 != 0 {
                unsettle(hwnd);
            }
            // SAFETY: default handling (WM_MOVE, WM_SIZE).
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        WM_CTLCOLORSTATIC => {
            let hdc = HDC(wp.0 as *mut c_void);
            // SAFETY: the device context Windows lent us for this message;
            // system colour brushes are never freed.
            unsafe {
                SetTextColor(hdc, COLORREF(GetSysColor(COLOR_BTNTEXT)));
                SetBkColor(hdc, COLORREF(GetSysColor(COLOR_BTNFACE)));
                LRESULT(GetSysColorBrush(COLOR_BTNFACE).0 as isize)
            }
        }
        WM_DPICHANGED => {
            // SAFETY: for this message lParam points to the suggested RECT.
            let at = unsafe { *(lp.0 as *const RECT) };
            // SAFETY: our own window, on its thread.
            unsafe { relayout(hwnd, (wp.0 & 0xffff) as u32, Some(at)) };
            LRESULT(0)
        }
        // SAFETY: default handling, with the arguments we were given.
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}
