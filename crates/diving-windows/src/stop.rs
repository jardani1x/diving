//! The emergency stop shared by every Diving process in this session: a
//! named manual-reset event, signaled while stopped. Local stops and
//! resumes reach it through the safety listener; a watcher thread mirrors
//! changes made by other processes (another agent's server, the tray, the
//! `diving stop` command) into this one.

use crate::shared::SharedText;
use crate::util::{Handle, wide};
use diving_core::error::{ToolError, ToolResult};
use diving_core::safety::SafetyState;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::thread::JoinHandle;
use std::time::Duration;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, OpenEventW, ResetEvent, SYNCHRONIZATION_SYNCHRONIZE,
    SetEvent, WaitForSingleObject,
};
use windows::core::PCWSTR;

pub const STOP_EVENT: &str = r"Local\Diving.Stop.v1";
pub const STOP_REASON: &str = r"Local\Diving.StopReason.v1";

/// What a process reports when another one signaled the stop without a reason.
const REMOTE_REASON: &str = "the emergency stop was pressed";

pub struct StopBridge {
    event: Handle,
    reason: SharedText,
    shutdown: AtomicBool,
}

impl StopBridge {
    pub fn open() -> ToolResult<Arc<StopBridge>> {
        let name = wide(STOP_EVENT);
        // SAFETY: opens or creates a named event; the name is NUL-terminated.
        let event = unsafe { CreateEventW(None, true, false, PCWSTR(name.as_ptr())) }
            .map_err(|e| ToolError::platform(format!("Could not open the stop event: {e}")))?;
        Ok(Arc::new(StopBridge {
            event: Handle(event),
            reason: SharedText::open(STOP_REASON)?,
            shutdown: AtomicBool::new(false),
        }))
    }

    /// The stop as it is now, or None when no Diving process is running.
    /// The event lives only while some process has it open (it is
    /// destroyed when its last handle closes), so a command that opened it
    /// with [`StopBridge::open`], signaled it and exited would leave no
    /// stop behind.
    pub fn open_existing() -> ToolResult<Option<Arc<StopBridge>>> {
        let name = wide(STOP_EVENT);
        // SAFETY: opens a named event; the name is NUL-terminated.
        let event = unsafe {
            OpenEventW(
                EVENT_MODIFY_STATE | SYNCHRONIZATION_SYNCHRONIZE,
                false,
                PCWSTR(name.as_ptr()),
            )
        };
        match event {
            Ok(event) => Ok(Some(Arc::new(StopBridge {
                event: Handle(event),
                reason: SharedText::open(STOP_REASON)?,
                shutdown: AtomicBool::new(false),
            }))),
            Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => Ok(None),
            Err(e) => Err(ToolError::platform(format!(
                "Could not open the stop event: {e}"
            ))),
        }
    }

    pub fn signal(&self, reason: &str) {
        self.reason.write(reason);
        // SAFETY: a valid event handle.
        unsafe {
            let _ = SetEvent(self.event.raw());
        }
    }

    pub fn reset(&self) {
        // SAFETY: a valid event handle.
        unsafe {
            let _ = ResetEvent(self.event.raw());
        }
    }

    pub fn is_signaled(&self) -> bool {
        // SAFETY: a zero-timeout wait on a valid handle.
        unsafe { WaitForSingleObject(self.event.raw(), 0) == WAIT_OBJECT_0 }
    }

    pub fn reason(&self) -> String {
        let r = self.reason.read();
        if r.trim().is_empty() {
            REMOTE_REASON.to_string()
        } else {
            r
        }
    }

    /// Connect a process's safety state to the shared stop, both ways.
    pub fn attach(self: &Arc<Self>, safety: &Arc<SafetyState>) -> std::io::Result<JoinHandle<()>> {
        let me = self.clone();
        safety.set_listener(Some(Arc::new(move |reason: Option<&str>| match reason {
            Some(r) => me.signal(r),
            None => me.reset(),
        })));
        let me = self.clone();
        let weak = Arc::downgrade(safety);
        std::thread::Builder::new()
            .name("diving-stop-watch".into())
            .spawn(move || me.watch(weak))
    }

    /// Mirror the shared event into the local state on every change. A
    /// process that starts while the event is signaled starts stopped.
    fn watch(&self, safety: Weak<SafetyState>) {
        let mut last = false;
        while !self.shutdown.load(Ordering::SeqCst) {
            let Some(state) = safety.upgrade() else { break };
            let signaled = self.is_signaled();
            if signaled != last {
                if signaled {
                    state.stop(&self.reason());
                } else {
                    state.resume();
                }
                last = signaled;
            }
            drop(state);
            if signaled {
                std::thread::sleep(Duration::from_millis(100));
            } else {
                // Wakes at once when another process signals the stop.
                // SAFETY: a bounded wait on a valid handle.
                unsafe {
                    WaitForSingleObject(self.event.raw(), 100);
                }
            }
        }
    }

    pub fn shut_down(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
    }
}
