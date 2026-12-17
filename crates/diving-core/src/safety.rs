//! Emergency stop and user takeover, the OS-neutral half. The Windows
//! platform feeds raw hook events in and checks [`SafetyState`] between
//! every injected input event.

use crate::keys::{self, Combo, Vk};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Marker Diving puts in `dwExtraInfo` of every input record it injects
/// ("DIVG"), so its own input is told apart from the user's.
pub const INPUT_TAG: usize = 0x4449_5647;

/// Where an input event came from, as the low-level hooks see it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// A real mouse or keyboard.
    Physical,
    /// Diving's own injected input.
    Ours,
    /// Injected by another program. Treated as the user's for takeover (the
    /// safe side), but never accepted as a confirmation answer.
    OtherInjected,
}

pub fn classify(injected: bool, extra_info: usize) -> Origin {
    match (injected, extra_info == INPUT_TAG) {
        (false, _) => Origin::Physical,
        (true, true) => Origin::Ours,
        (true, false) => Origin::OtherInjected,
    }
}

/// Where the input message being handled came from, as the dialog's own
/// message loop saw it: from which queue it took the message, and, for the
/// input queue, what Windows says (`GetCurrentInputMessageSource`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageSource {
    /// A mouse, keyboard, pen or touch screen; or an assistive program that
    /// Windows trusts like one (UIAccess: signed, installed by an
    /// administrator), such as the on-screen keyboard.
    Hardware,
    /// `SendInput` from an ordinary program: an agent's script, or Diving.
    Injected,
    /// A keyboard or mouse message that a program posted (`PostMessage`):
    /// it never came through the input queue.
    Posted,
    /// Made by Windows itself (a mouse move after a window moved).
    System,
    /// No input message: a message a program sent, or a source Windows did
    /// not report.
    Unknown,
}

/// What one of Diving's dialogs knows about the press that just fired a
/// button that grants something (Allow, Resume).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Press {
    /// Where the input message being handled came from.
    pub source: MessageSource,
    /// That message was a click or key press on the very button that fired.
    pub on_the_button: bool,
    /// The button fired from a message another thread or process sent
    /// (`BM_CLICK`, UI Automation's Invoke, a sent `WM_COMMAND`).
    pub sent_by_another_thread: bool,
    /// For a key press: the user's own input put the keyboard focus on the
    /// button (a program can move the focus, then wait for the user to
    /// press Enter or Space). Always true for a click.
    pub focus_by_user: bool,
    /// The question had been in front, unmoved, for a moment
    /// (`ARM_DELAY`), so the press was meant for it.
    pub armed: bool,
}

/// Why a press was not taken as the user's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotTheUser {
    /// Another thread or program sent the button a message.
    Sent,
    /// A program simulated the click or key press.
    Injected,
    /// A program posted a keyboard or mouse message.
    Posted,
    /// No mouse or keyboard input was involved.
    NoInput,
    /// The input was not a click or key press on that button.
    Elsewhere,
    /// A key press on a button that a program had moved the focus to.
    FocusMoved,
    /// The question had just appeared, moved or come to the front.
    Early,
}

impl NotTheUser {
    pub const ALL: [NotTheUser; 7] = [
        NotTheUser::Sent,
        NotTheUser::Injected,
        NotTheUser::Posted,
        NotTheUser::NoInput,
        NotTheUser::Elsewhere,
        NotTheUser::FocusMoved,
        NotTheUser::Early,
    ];

    /// For the dialog: what was ignored, in the user's words.
    pub fn explain(self) -> &'static str {
        match self {
            NotTheUser::Sent => "Ignored a click that another program sent to the button.",
            NotTheUser::Injected => {
                "Ignored a click or key press that a program made, not your mouse or keyboard."
            }
            NotTheUser::Posted => "Ignored a click or key press that a program posted.",
            NotTheUser::NoInput => "Ignored a click that did not come from a mouse or keyboard.",
            NotTheUser::Elsewhere => "Ignored a press that was not on the button.",
            NotTheUser::FocusMoved => {
                "Ignored a key press on a button that a program, not you, had selected."
            }
            NotTheUser::Early => {
                "Ignored a press made as this question appeared, moved or came to the front."
            }
        }
    }

    /// For the log.
    pub fn code(self) -> &'static str {
        match self {
            NotTheUser::Sent => "sent_to_button",
            NotTheUser::Injected => "injected_input",
            NotTheUser::Posted => "posted_input",
            NotTheUser::NoInput => "no_input",
            NotTheUser::Elsewhere => "not_on_button",
            NotTheUser::FocusMoved => "focus_moved_by_program",
            NotTheUser::Early => "too_early",
        }
    }
}

/// Whether a press of a button that grants something is the user's own
/// (invariant 12 and the confirmation's anti-spoofing): a hardware click or
/// key press, taken by the dialog's own message loop from the input queue,
/// on that button, on a question that had been in front for a moment.
/// Diving's own input and other programs' input are both `Injected`, so an
/// agent can never answer for the user, whichever way it reaches the
/// button. Denying needs no such check.
pub fn users_press(p: Press) -> Result<(), NotTheUser> {
    if p.sent_by_another_thread {
        return Err(NotTheUser::Sent);
    }
    match p.source {
        MessageSource::Hardware => {}
        MessageSource::Injected => return Err(NotTheUser::Injected),
        MessageSource::Posted => return Err(NotTheUser::Posted),
        MessageSource::System | MessageSource::Unknown => return Err(NotTheUser::NoInput),
    }
    if !p.on_the_button {
        return Err(NotTheUser::Elsewhere);
    }
    if !p.focus_by_user {
        return Err(NotTheUser::FocusMoved);
    }
    if !p.armed {
        return Err(NotTheUser::Early);
    }
    Ok(())
}

/// Told about every stop (`Some(reason)`) and resume (`None`), e.g. to
/// share the state with other Diving processes. Called without locks held;
/// must be quick (it may run inside an input hook).
pub type SafetyListener = Arc<dyn Fn(Option<&str>) + Send + Sync>;

/// Shared by the engine, the input code and the hook thread.
pub struct SafetyState {
    stopped: AtomicBool,
    reason: Mutex<String>,
    epoch: Instant,
    /// Milliseconds since `epoch` of the last user press or scroll (0 = never).
    last_user_input: AtomicU64,
    /// Incremented on every user press or scroll; injected-input loops
    /// compare it before and after each event.
    user_input_count: AtomicU64,
    hooks_alive: AtomicBool,
    listener: Mutex<Option<SafetyListener>>,
    observer: Mutex<Option<SafetyListener>>,
}

impl Default for SafetyState {
    fn default() -> Self {
        Self::new()
    }
}

impl SafetyState {
    pub fn new() -> Self {
        SafetyState {
            stopped: AtomicBool::new(false),
            reason: Mutex::new(String::new()),
            epoch: Instant::now(),
            last_user_input: AtomicU64::new(0),
            user_input_count: AtomicU64::new(0),
            hooks_alive: AtomicBool::new(false),
            listener: Mutex::new(None),
            observer: Mutex::new(None),
        }
    }

    fn now_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64 + 1
    }

    /// Stop. The first reason given is the one reported until `resume`.
    pub fn stop(&self, reason: &str) {
        let effective = {
            let mut r = self.reason.lock().unwrap_or_else(|e| e.into_inner());
            // Under the lock, so two racing stops cannot both count as first.
            let was = self.stopped.swap(true, Ordering::SeqCst);
            if !was || r.is_empty() {
                *r = reason.to_string();
            }
            if !was {
                self.observe(Some(r.as_str()));
            }
            r.clone()
        };
        self.notify(Some(&effective));
    }

    pub fn resume(&self) {
        {
            let mut r = self.reason.lock().unwrap_or_else(|e| e.into_inner());
            r.clear();
            if self.stopped.swap(false, Ordering::SeqCst) {
                self.observe(None);
            }
        }
        self.notify(None);
    }

    /// Set (or clear) the listener told about every stop and resume.
    pub fn set_listener(&self, listener: Option<SafetyListener>) {
        *self.listener.lock().unwrap_or_else(|e| e.into_inner()) = listener;
    }

    /// Set (or clear) the observer told once per change, in order: the
    /// reason when agents become stopped, `None` when they are resumed. If
    /// they are stopped already, it is told the reason at once. It runs
    /// under the stop's own lock, so it must be quick and must not call
    /// back here (the audit log hands it to a writer thread:
    /// [`crate::audit::stop_recorder`]).
    pub fn set_observer(&self, observer: Option<SafetyListener>) {
        // The reason lock first, as in `stop` and `resume`: no change can
        // slip between setting the observer and telling it the state.
        let r = self.reason.lock().unwrap_or_else(|e| e.into_inner());
        *self.observer.lock().unwrap_or_else(|e| e.into_inner()) = observer;
        if self.stopped.load(Ordering::SeqCst) {
            self.observe(Some(r.as_str()));
        }
    }

    fn observe(&self, reason: Option<&str>) {
        let o = self
            .observer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(o) = o {
            o(reason);
        }
    }

    fn notify(&self, reason: Option<&str>) {
        let l = self
            .listener
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(l) = l {
            l(reason);
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    pub fn stop_reason(&self) -> String {
        self.reason
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The user (or a program other than Diving) pressed a key or button,
    /// or scrolled.
    pub fn note_user_input(&self) {
        self.last_user_input.store(self.now_ms(), Ordering::SeqCst);
        self.user_input_count.fetch_add(1, Ordering::SeqCst);
    }

    pub fn user_input_count(&self) -> u64 {
        self.user_input_count.load(Ordering::SeqCst)
    }

    /// How long since the user last pressed something (None: never seen).
    pub fn user_idle(&self) -> Option<Duration> {
        let last = self.last_user_input.load(Ordering::SeqCst);
        (last != 0).then(|| Duration::from_millis(self.now_ms().saturating_sub(last)))
    }

    pub fn set_hooks_alive(&self, alive: bool) {
        self.hooks_alive.store(alive, Ordering::SeqCst);
    }

    pub fn hooks_alive(&self) -> bool {
        self.hooks_alive.load(Ordering::SeqCst)
    }
}

/// Esc pressed twice within the window stops everything.
pub struct EscapeDetector {
    last: Option<Instant>,
    window: Duration,
}

impl EscapeDetector {
    pub const WINDOW: Duration = Duration::from_millis(700);

    pub fn new() -> Self {
        EscapeDetector {
            last: None,
            window: Self::WINDOW,
        }
    }

    /// A physical Esc went down at `at`; true when this is the second one.
    pub fn press(&mut self, at: Instant) -> bool {
        match self.last {
            Some(prev) if at.saturating_duration_since(prev) <= self.window => {
                self.last = None;
                true
            }
            _ => {
                self.last = Some(at);
                false
            }
        }
    }

    /// Any other physical key resets the count (Esc, x, Esc is not a stop).
    pub fn other_key(&mut self) {
        self.last = None;
    }
}

impl Default for EscapeDetector {
    fn default() -> Self {
        Self::new()
    }
}

/// Which modifier kind (and side) a virtual key is, as a bit: shift, ctrl,
/// alt, win, each left and right. Generic codes count as the left key.
fn modifier_bit(k: Vk) -> Option<u8> {
    Some(match k.0 {
        0x10 | 0xA0 => 1 << 0,
        0xA1 => 1 << 1,
        0x11 | 0xA2 => 1 << 2,
        0xA3 => 1 << 3,
        0x12 | 0xA4 => 1 << 4,
        0xA5 => 1 << 5,
        0x5B => 1 << 6,
        0x5C => 1 << 7,
        _ => return None,
    })
}

/// Both sides' bits for the modifier kind of `k`.
fn modifier_kind(k: Vk) -> u8 {
    match modifier_bit(k) {
        Some(b) if b & 0b0000_0011 != 0 => 0b0000_0011,
        Some(b) if b & 0b0000_1100 != 0 => 0b0000_1100,
        Some(b) if b & 0b0011_0000 != 0 => 0b0011_0000,
        Some(_) => 0b1100_0000,
        None => 0,
    }
}

/// The decisions the keyboard hook makes about keys that are not Diving's
/// own: Esc pressed twice (auto-repeat of a held Esc does not count) and
/// the stop hotkey (its modifiers held, extra modifiers allowed).
pub struct KeyWatch {
    escape: EscapeDetector,
    esc_down: bool,
    held: u8,
    double_escape: bool,
    hotkey: Option<Combo>,
}

impl KeyWatch {
    pub fn new(double_escape: bool, hotkey: Option<Combo>) -> Self {
        KeyWatch {
            escape: EscapeDetector::new(),
            esc_down: false,
            held: 0,
            double_escape,
            hotkey,
        }
    }

    /// A key went down or up (not Diving's own input). Returns the stop
    /// reason when this event means "stop everything".
    pub fn key(&mut self, k: Vk, down: bool, at: Instant) -> Option<&'static str> {
        if let Some(bit) = modifier_bit(k) {
            if down {
                self.held |= bit;
            } else {
                self.held &= !bit;
            }
            return None;
        }
        if k == keys::vk::ESCAPE {
            if !down {
                self.esc_down = false;
                return None;
            }
            if self.esc_down {
                // Auto-repeat of a held Esc.
                return None;
            }
            self.esc_down = true;
            if self.double_escape && self.escape.press(at) {
                return Some("Esc was pressed twice");
            }
        } else if down {
            self.escape.other_key();
        }
        if down
            && let Some(hk) = &self.hotkey
            && hk.key == k
            && hk
                .modifiers
                .iter()
                .all(|m| self.held & modifier_kind(*m) != 0)
        {
            return Some("the stop hotkey was pressed");
        }
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Button {
    Left,
    Right,
    Middle,
}

/// Keys and buttons the agent currently holds down, so a stop or takeover
/// can let go of all of them.
#[derive(Debug, Default)]
pub struct Held {
    keys: Vec<Vk>,
    buttons: Vec<Button>,
}

impl Held {
    pub fn press_key(&mut self, k: Vk) {
        if !self.keys.contains(&k) {
            self.keys.push(k);
        }
    }

    pub fn release_key(&mut self, k: Vk) {
        self.keys.retain(|x| *x != k);
    }

    pub fn press_button(&mut self, b: Button) {
        if !self.buttons.contains(&b) {
            self.buttons.push(b);
        }
    }

    pub fn release_button(&mut self, b: Button) {
        self.buttons.retain(|x| *x != b);
    }

    /// Everything held, most recent first, and forget it.
    pub fn take_all(&mut self) -> (Vec<Vk>, Vec<Button>) {
        let mut k = std::mem::take(&mut self.keys);
        let mut b = std::mem::take(&mut self.buttons);
        k.reverse();
        b.reverse();
        (k, b)
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.buttons.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{parse_combo, vk};

    #[test]
    fn key_watch_double_escape() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut w = KeyWatch::new(true, None);
        assert_eq!(w.key(vk::ESCAPE, true, ms(0)), None);
        assert_eq!(w.key(vk::ESCAPE, false, ms(50)), None);
        assert!(w.key(vk::ESCAPE, true, ms(300)).is_some());

        // A held Esc auto-repeats: not a second press.
        let mut w = KeyWatch::new(true, None);
        for t in [0, 500, 530, 560, 590] {
            assert_eq!(w.key(vk::ESCAPE, true, ms(t)), None, "repeat at {t}");
        }
        assert_eq!(w.key(vk::ESCAPE, false, ms(600)), None);
        assert!(w.key(vk::ESCAPE, true, ms(650)).is_some());

        // Esc, x, Esc is not a stop; Esc, Shift, Esc is.
        let mut w = KeyWatch::new(true, None);
        let x = keys::lookup("x").unwrap();
        w.key(vk::ESCAPE, true, ms(0));
        w.key(vk::ESCAPE, false, ms(10));
        w.key(x, true, ms(20));
        w.key(x, false, ms(30));
        assert_eq!(w.key(vk::ESCAPE, true, ms(40)), None);
        w.key(vk::ESCAPE, false, ms(50));
        w.key(vk::LSHIFT, true, ms(60));
        w.key(vk::LSHIFT, false, ms(70));
        assert!(w.key(vk::ESCAPE, true, ms(80)).is_some());

        // Too slow, or turned off.
        let mut w = KeyWatch::new(true, None);
        w.key(vk::ESCAPE, true, ms(0));
        w.key(vk::ESCAPE, false, ms(10));
        assert_eq!(w.key(vk::ESCAPE, true, ms(900)), None);
        let mut w = KeyWatch::new(false, None);
        w.key(vk::ESCAPE, true, ms(0));
        w.key(vk::ESCAPE, false, ms(10));
        assert_eq!(w.key(vk::ESCAPE, true, ms(100)), None);
    }

    #[test]
    fn key_watch_hotkey() {
        let t = Instant::now();
        let hk = parse_combo("ctrl+alt+end").unwrap();
        let mut w = KeyWatch::new(true, Some(hk));
        assert_eq!(w.key(vk::END, true, t), None);
        w.key(vk::END, false, t);
        w.key(vk::RCONTROL, true, t);
        assert_eq!(w.key(vk::END, true, t), None, "alt missing");
        w.key(vk::END, false, t);
        w.key(vk::LMENU, true, t);
        assert!(w.key(vk::END, true, t).is_some());
        w.key(vk::END, false, t);
        // Extra modifiers still stop (the safe side).
        w.key(vk::LSHIFT, true, t);
        assert!(w.key(vk::END, true, t).is_some());
        // Releasing a modifier disarms it.
        w.key(vk::END, false, t);
        w.key(vk::RCONTROL, false, t);
        assert_eq!(w.key(vk::END, true, t), None);
        // Both sides tracked separately: one ctrl up, the other still down.
        let mut w = KeyWatch::new(true, Some(parse_combo("ctrl+alt+end").unwrap()));
        w.key(vk::LCONTROL, true, t);
        w.key(vk::RCONTROL, true, t);
        w.key(vk::LCONTROL, false, t);
        w.key(vk::LMENU, true, t);
        assert!(w.key(vk::END, true, t).is_some());
    }

    #[test]
    fn listener_hears_every_stop_and_resume() {
        let s = SafetyState::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        s.set_listener(Some(Arc::new(move |reason: Option<&str>| {
            log.lock().unwrap().push(reason.map(str::to_string))
        })));
        s.stop("first");
        s.stop("second");
        s.resume();
        // The first reason stays the reported one until resume.
        assert_eq!(
            *seen.lock().unwrap(),
            vec![Some("first".to_string()), Some("first".to_string()), None]
        );
        assert!(!s.is_stopped());
        s.set_listener(None);
        s.stop("unheard");
        assert_eq!(seen.lock().unwrap().len(), 3);
        assert_eq!(s.stop_reason(), "unheard");
    }

    #[test]
    fn the_observer_hears_each_change_once() {
        let s = SafetyState::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        s.set_observer(Some(Arc::new(move |reason: Option<&str>| {
            log.lock().unwrap().push(reason.map(str::to_string))
        })));
        s.resume(); // not stopped: no change
        s.stop("Esc was pressed twice");
        s.stop("the stop hotkey was pressed"); // already stopped
        s.resume();
        s.resume();
        s.stop("the `diving stop` command");
        assert_eq!(
            *seen.lock().unwrap(),
            vec![
                Some("Esc was pressed twice".to_string()),
                None,
                Some("the `diving stop` command".to_string()),
            ]
        );

        // A new observer hears the stop in force; a cleared one, nothing.
        let later = Arc::new(Mutex::new(Vec::new()));
        let log = later.clone();
        s.set_observer(Some(Arc::new(move |reason: Option<&str>| {
            log.lock().unwrap().push(reason.map(str::to_string))
        })));
        assert_eq!(
            *later.lock().unwrap(),
            vec![Some("the `diving stop` command".to_string())]
        );
        s.set_observer(None);
        s.resume();
        assert_eq!(later.lock().unwrap().len(), 1);
        assert_eq!(seen.lock().unwrap().len(), 3);
    }

    #[test]
    fn origins() {
        assert_eq!(classify(false, 0), Origin::Physical);
        assert_eq!(
            classify(false, INPUT_TAG),
            Origin::Physical,
            "only the injected flag proves injection"
        );
        assert_eq!(classify(true, INPUT_TAG), Origin::Ours);
        assert_eq!(classify(true, 7), Origin::OtherInjected);
    }

    #[test]
    fn double_escape() {
        let t0 = Instant::now();
        let mut d = EscapeDetector::new();
        assert!(!d.press(t0));
        assert!(d.press(t0 + Duration::from_millis(300)));
        // A third press starts a new pair.
        assert!(!d.press(t0 + Duration::from_millis(400)));
        // Too slow.
        let mut d = EscapeDetector::new();
        assert!(!d.press(t0));
        assert!(!d.press(t0 + Duration::from_millis(900)));
        // Interrupted by another key.
        let mut d = EscapeDetector::new();
        assert!(!d.press(t0));
        d.other_key();
        assert!(!d.press(t0 + Duration::from_millis(100)));
    }

    #[test]
    fn stop_and_resume() {
        let s = SafetyState::new();
        assert!(!s.is_stopped());
        s.stop("Esc pressed twice");
        s.stop("tray");
        assert!(s.is_stopped());
        assert_eq!(
            s.stop_reason(),
            "Esc pressed twice",
            "the first reason is kept"
        );
        s.resume();
        assert!(!s.is_stopped());
        assert_eq!(s.stop_reason(), "");
    }

    #[test]
    fn user_activity() {
        let s = SafetyState::new();
        assert_eq!(s.user_idle(), None);
        let before = s.user_input_count();
        s.note_user_input();
        assert_eq!(s.user_input_count(), before + 1);
        assert!(s.user_idle().unwrap() < Duration::from_secs(1));
    }

    fn press(source: MessageSource, on_the_button: bool, sent: bool) -> Press {
        Press {
            source,
            on_the_button,
            sent_by_another_thread: sent,
            focus_by_user: true,
            armed: true,
        }
    }

    #[test]
    fn only_a_hardware_press_on_the_button_answers_for_the_user() {
        use MessageSource::*;
        assert_eq!(users_press(press(Hardware, true, false)), Ok(()));
        // Diving's own input and any other program's SendInput.
        assert_eq!(
            users_press(press(Injected, true, false)),
            Err(NotTheUser::Injected)
        );
        // Fake clicks and key presses posted to the button.
        assert_eq!(
            users_press(press(Posted, true, false)),
            Err(NotTheUser::Posted)
        );
        // Posted WM_COMMANDs; system-made messages.
        assert_eq!(
            users_press(press(Unknown, true, false)),
            Err(NotTheUser::NoInput)
        );
        assert_eq!(
            users_press(press(System, true, false)),
            Err(NotTheUser::NoInput)
        );
        // BM_CLICK or UI Automation's Invoke from another program, even
        // while a real click elsewhere in the dialog is being handled.
        assert_eq!(
            users_press(press(Hardware, true, true)),
            Err(NotTheUser::Sent)
        );
        assert_eq!(
            users_press(press(Injected, false, true)),
            Err(NotTheUser::Sent)
        );
        // A real click somewhere else (the title bar starting a move loop,
        // another button) does not answer for this button.
        assert_eq!(
            users_press(press(Hardware, false, false)),
            Err(NotTheUser::Elsewhere)
        );
    }

    #[test]
    fn a_real_key_press_counts_only_where_the_user_put_the_focus() {
        let moved = Press {
            focus_by_user: false,
            ..press(MessageSource::Hardware, true, false)
        };
        assert_eq!(users_press(moved), Err(NotTheUser::FocusMoved));
    }

    #[test]
    fn a_press_before_the_question_settled_does_not_count() {
        let early = Press {
            armed: false,
            ..press(MessageSource::Hardware, true, false)
        };
        assert_eq!(users_press(early), Err(NotTheUser::Early));
        // Who pressed is decided first: a program's press is reported as
        // that, whenever it came.
        let injected_early = Press {
            armed: false,
            ..press(MessageSource::Injected, true, false)
        };
        assert_eq!(users_press(injected_early), Err(NotTheUser::Injected));
    }

    #[test]
    fn every_refusal_is_explained_without_naming_a_way_around_it() {
        let mut codes = Vec::new();
        for why in NotTheUser::ALL {
            let text = why.explain();
            assert!(text.starts_with("Ignored"), "{text}");
            assert!(text.len() < 90, "fits the dialog's status line: {text}");
            codes.push(why.code());
        }
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), NotTheUser::ALL.len(), "codes are distinct");
    }

    #[test]
    fn held_inputs_release_in_reverse() {
        let mut h = Held::default();
        h.press_key(Vk(0x11));
        h.press_key(Vk(0x10));
        h.press_key(Vk(0x10));
        h.press_button(Button::Left);
        h.release_key(Vk(0x99));
        let (k, b) = h.take_all();
        assert_eq!(k, vec![Vk(0x10), Vk(0x11)]);
        assert_eq!(b, vec![Button::Left]);
        assert!(h.is_empty());
    }
}
