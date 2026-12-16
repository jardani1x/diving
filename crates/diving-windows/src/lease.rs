//! The actor lease: one Diving process at a time sends mouse and keyboard
//! input. A named mutex, owned by a dedicated thread (mutexes belong to
//! threads), held while an agent acts and for a short grace period after,
//! so two agents' input streams never interleave. Windows releases it if
//! the holder dies.

use crate::shared::SharedText;
use crate::util::{Handle, wide};
use diving_core::error::{ErrorCode, ToolError, ToolResult};
use std::sync::{Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use windows::core::PCWSTR;

pub const ACTOR_MUTEX: &str = r"Local\Diving.Actor.v1";
pub const ACTOR_INFO: &str = r"Local\Diving.ActorInfo.v1";

/// How long the desktop stays with an agent after its last input.
const GRACE: Duration = Duration::from_secs(5);

enum Msg {
    Acquire(String, mpsc::Sender<Result<(), String>>),
    Shutdown,
}

pub struct Lease {
    tx: Mutex<mpsc::Sender<Msg>>,
    join: Option<JoinHandle<()>>,
}

impl Lease {
    pub fn start() -> ToolResult<Lease> {
        let name = wide(ACTOR_MUTEX);
        // SAFETY: opens or creates a named mutex without taking it.
        let mutex = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }
            .map_err(|e| ToolError::platform(format!("Could not open the actor lease: {e}")))?;
        let mutex = Handle(mutex);
        let info = SharedText::open(ACTOR_INFO)?;
        let (tx, rx) = mpsc::channel();
        let join = std::thread::Builder::new()
            .name("diving-lease".into())
            .spawn(move || run(mutex, info, rx))
            .map_err(|e| ToolError::platform(format!("Could not start the lease thread: {e}")))?;
        Ok(Lease {
            tx: Mutex::new(tx),
            join: Some(join),
        })
    }

    /// Who holds the desktop now ("<agent>, process <id>"), or `None`.
    /// Checks the mutex itself, so a holder that crashed is not reported.
    pub fn holder() -> Option<String> {
        let name = wide(ACTOR_MUTEX);
        // SAFETY: opens or creates a named mutex without taking it.
        let mutex = Handle(unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }.ok()?);
        // SAFETY: a zero-timeout wait on a valid handle; a mutex taken here
        // is released at once.
        let free = unsafe {
            let r = WaitForSingleObject(mutex.raw(), 0);
            let taken = r == WAIT_OBJECT_0 || r == WAIT_ABANDONED;
            if taken {
                let _ = ReleaseMutex(mutex.raw());
            }
            taken
        };
        if free {
            return None;
        }
        let text = SharedText::open(ACTOR_INFO).ok()?.read();
        Some(if text.trim().is_empty() {
            "another Diving process".to_string()
        } else {
            text
        })
    }

    pub fn acquire(&self, client: &str) -> ToolResult<()> {
        let (reply, answer) = mpsc::channel();
        let sent = self
            .tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .send(Msg::Acquire(client.to_string(), reply));
        if sent.is_err() {
            return Err(ToolError::platform("The actor lease thread has stopped."));
        }
        match answer.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(holder)) => {
                let who = if holder.trim().is_empty() {
                    "another agent".to_string()
                } else {
                    format!("another agent ({holder})")
                };
                Err(ToolError::new(
                    ErrorCode::Busy,
                    format!("The mouse and keyboard are in use by {who}."),
                )
                .with_recovery(
                    "Wait a few seconds and try again; one agent acts at a time. Element actions (the element tool) still work.",
                ))
            }
            Err(_) => Err(ToolError::platform(
                "The actor lease did not answer in time.",
            )),
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self
            .tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .send(Msg::Shutdown);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn run(mutex: Handle, info: SharedText, rx: mpsc::Receiver<Msg>) {
    let me = std::process::id();
    let mut held = false;
    let mut last = Instant::now();
    let release = |held: &mut bool| {
        if *held {
            info.write("");
            // SAFETY: this thread owns the mutex.
            unsafe {
                let _ = ReleaseMutex(mutex.raw());
            }
            *held = false;
        }
    };
    loop {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(Msg::Acquire(client, reply)) => {
                if !held {
                    // SAFETY: a zero-timeout wait on a valid handle.
                    let w = unsafe { WaitForSingleObject(mutex.raw(), 0) };
                    // Abandoned: the previous holder died; the lease is ours.
                    if w == WAIT_OBJECT_0 || w == WAIT_ABANDONED {
                        held = true;
                    } else {
                        let _ = reply.send(Err(info.read()));
                        continue;
                    }
                }
                let name: String = client
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(80)
                    .collect();
                info.write(&format!("{name}, process {me}"));
                last = Instant::now();
                let _ = reply.send(Ok(()));
            }
            Ok(Msg::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if held && last.elapsed() >= GRACE {
            release(&mut held);
        }
    }
    release(&mut held);
}
