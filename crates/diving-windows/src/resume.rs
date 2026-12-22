//! Letting agents act again after a stop. Only the user can (invariant 12):
//! the tray's "Resume agents…" item, the pill's "Resume…" button and the
//! `diving resume` command all show the same question, and only the
//! user's own click or key press on its Resume button resumes (the checks
//! in [`crate::confirm`]). Nothing an agent is shown names any of them.
//!
//! One resume question at a time in the session: the thread that holds the
//! named mutex [`RESUME_MUTEX`] asks; any other request brings that
//! question to the front instead of opening a second one.

use crate::confirm::{self, CONFIRM_CLASS, Outcome};
use crate::confirm_model::{ID_RESUME, RESUME_TITLE, resume_question};
use crate::stop::StopBridge;
use crate::util::{Handle, wide};
use diving_core::safety::{NotTheUser, SafetyState};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;
use windows::Win32::Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, SetForegroundWindow};
use windows::core::PCWSTR;

/// Held by the thread that shows the session's resume question.
pub const RESUME_MUTEX: &str = r"Local\Diving.Resume.v1";
/// How long the question from the tray or the pill waits for an answer.
pub const RESUME_TIMEOUT: Duration = Duration::from_secs(60);

/// Where a stop is kept: a process's [`SafetyState`] (whose listener tells
/// the other processes), or the session's stop event itself (for the
/// `diving resume` command, which has no state of its own).
pub trait StopState {
    fn is_stopped(&self) -> bool;
    /// What stopped the agents ("Esc was pressed twice").
    fn reason(&self) -> String;
    /// Let agents act again, in every Diving process.
    fn resume(&self);
}

impl StopState for SafetyState {
    fn is_stopped(&self) -> bool {
        SafetyState::is_stopped(self)
    }
    fn reason(&self) -> String {
        self.stop_reason()
    }
    fn resume(&self) {
        SafetyState::resume(self)
    }
}

impl StopState for StopBridge {
    fn is_stopped(&self) -> bool {
        self.is_signaled()
    }
    fn reason(&self) -> String {
        StopBridge::reason(self)
    }
    fn resume(&self) {
        self.reset()
    }
}

/// How a resume question ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resumed {
    /// The user chose Resume with their own press, and agents were resumed.
    Yes,
    /// The user chose to stay stopped, or closed the question.
    No,
    /// Nobody answered in time; agents stay stopped.
    TimedOut,
    /// Agents were not stopped, or were resumed elsewhere while asking.
    NotStopped,
    /// Another resume question is open, in this process or another; it was
    /// brought to the front.
    AlreadyAsking,
    /// The caller gave up (its process is closing); agents stay stopped.
    Ended,
    /// The question could not be shown; agents stay stopped.
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResumeAsked {
    pub answer: Resumed,
    /// Presses of Resume that were not the user's, in order.
    pub ignored: Vec<NotTheUser>,
}

/// Ask, on this thread, whether agents may act again, and resume them if
/// the user's own press says so. The question closes by itself when agents
/// are resumed elsewhere, after `timeout`, or once `give_up` returns true.
pub fn ask(stop: &dyn StopState, timeout: Duration, give_up: &dyn Fn() -> bool) -> ResumeAsked {
    let answer = |answer| ResumeAsked {
        answer,
        ignored: Vec::new(),
    };
    let turn = match Turn::take() {
        Ok(Some(t)) => t,
        Ok(None) => {
            bring_to_front();
            return answer(Resumed::AlreadyAsking);
        }
        Err(e) => return answer(Resumed::Failed(e)),
    };
    if !stop.is_stopped() {
        return answer(Resumed::NotStopped);
    }
    let question = resume_question(&stop.reason(), timeout);
    let asked = confirm::ask(&question, &|| !stop.is_stopped() || give_up());
    let answer = match asked.outcome {
        // A granting choice: `confirm` returns it only for the user's own
        // press. Resume before giving up the turn, so a request that comes
        // in meanwhile finds agents already resumed.
        Outcome::Chosen(ID_RESUME) => {
            stop.resume();
            Resumed::Yes
        }
        Outcome::Chosen(_) => Resumed::No,
        Outcome::TimedOut => Resumed::TimedOut,
        Outcome::Ended if !stop.is_stopped() => Resumed::NotStopped,
        Outcome::Ended => Resumed::Ended,
        Outcome::Failed(e) => Resumed::Failed(e),
    };
    drop(turn);
    ResumeAsked {
        answer,
        ignored: asked.ignored,
    }
}

/// For the tray and the pill, whose UI thread must not wait: ask on a
/// thread of its own, which ends with the question (at the latest soon
/// after `give_up` is set).
pub(crate) fn ask_in_background(
    safety: Arc<SafetyState>,
    give_up: Arc<AtomicBool>,
) -> Option<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("diving-resume".into())
        .spawn(move || {
            // The user sees the outcome; the stop's listener tells every
            // Diving process.
            ask(&*safety, RESUME_TIMEOUT, &|| give_up.load(Ordering::SeqCst));
        })
        .ok()
}

/// Bring the session's open resume question (this process's or another's)
/// to the front, if Windows lets this process.
pub(crate) fn bring_to_front() {
    let class = wide(CONFIRM_CLASS);
    let title = wide(RESUME_TITLE);
    // SAFETY: plain calls with NUL-terminated strings.
    unsafe {
        if let Ok(h) = FindWindowW(PCWSTR(class.as_ptr()), PCWSTR(title.as_ptr())) {
            let _ = SetForegroundWindow(h);
        }
    }
}

/// This thread's turn to ask: the session's resume mutex, released when
/// dropped (on this thread: a mutex belongs to the thread that took it).
struct Turn(Handle);

impl Turn {
    /// The turn, unless another thread (here or in another process) has it.
    fn take() -> Result<Option<Turn>, String> {
        let name = wide(RESUME_MUTEX);
        // SAFETY: opens or creates a named mutex; the name is NUL-terminated.
        let mutex = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }
            .map_err(|e| format!("the resume mutex: {e}"))?;
        let mutex = Handle(mutex);
        // SAFETY: a zero-timeout wait on a valid handle.
        let r = unsafe { WaitForSingleObject(mutex.raw(), 0) };
        // Abandoned: the last asker ended without letting go; the turn is
        // free all the same.
        Ok((r == WAIT_OBJECT_0 || r == WAIT_ABANDONED).then_some(Turn(mutex)))
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        // SAFETY: this thread took the mutex in `take`.
        unsafe {
            let _ = ReleaseMutex(self.0.raw());
        }
    }
}
