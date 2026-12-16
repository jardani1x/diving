//! Emergency stop and user takeover, the OS-neutral half. The Windows
//! platform feeds raw hook events in and checks [`SafetyState`] between
//! every injected input event.

use crate::keys::Vk;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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

/// Shared by the engine, the input code and the hook thread.
pub struct SafetyState {
    stopped: AtomicBool,
    reason: Mutex<String>,
    epoch: Instant,
    /// Milliseconds since `epoch` of the last user press or scroll (0 = never).
    last_user_input: AtomicU64,
    /// Milliseconds since `epoch` of the last physical click or key press.
    last_physical_press: AtomicU64,
    /// Incremented on every user press or scroll; injected-input loops
    /// compare it before and after each event.
    user_input_count: AtomicU64,
    hooks_alive: AtomicBool,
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
            last_physical_press: AtomicU64::new(0),
            user_input_count: AtomicU64::new(0),
            hooks_alive: AtomicBool::new(false),
        }
    }

    fn now_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64 + 1
    }

    /// Stop. The first reason given is the one reported until `resume`.
    pub fn stop(&self, reason: &str) {
        let mut r = self.reason.lock().unwrap_or_else(|e| e.into_inner());
        // Under the lock, so two racing stops cannot both count as first.
        if !self.stopped.swap(true, Ordering::SeqCst) || r.is_empty() {
            *r = reason.to_string();
        }
    }

    pub fn resume(&self) {
        let mut r = self.reason.lock().unwrap_or_else(|e| e.into_inner());
        r.clear();
        self.stopped.store(false, Ordering::SeqCst);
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

    /// The user pressed a key or button, or scrolled.
    pub fn note_user_input(&self, physical: bool) {
        let now = self.now_ms();
        self.last_user_input.store(now, Ordering::SeqCst);
        self.user_input_count.fetch_add(1, Ordering::SeqCst);
        if physical {
            self.last_physical_press.store(now, Ordering::SeqCst);
        }
    }

    pub fn user_input_count(&self) -> u64 {
        self.user_input_count.load(Ordering::SeqCst)
    }

    /// How long since the user last pressed something (None: never seen).
    pub fn user_idle(&self) -> Option<Duration> {
        let last = self.last_user_input.load(Ordering::SeqCst);
        (last != 0).then(|| Duration::from_millis(self.now_ms().saturating_sub(last)))
    }

    /// Whether a physical press happened within `window` (a confirmation
    /// answer must come from a real mouse or keyboard).
    pub fn physical_press_within(&self, window: Duration) -> bool {
        let last = self.last_physical_press.load(Ordering::SeqCst);
        last != 0 && self.now_ms().saturating_sub(last) <= window.as_millis() as u64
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
        assert!(!s.physical_press_within(Duration::from_secs(5)));
        let before = s.user_input_count();
        s.note_user_input(false);
        assert_eq!(s.user_input_count(), before + 1);
        assert!(s.user_idle().unwrap() < Duration::from_secs(1));
        assert!(
            !s.physical_press_within(Duration::from_secs(5)),
            "injected input is not physical"
        );
        s.note_user_input(true);
        assert!(s.physical_press_within(Duration::from_secs(5)));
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
