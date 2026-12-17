//! Typed tool failures. Every failure has a stable code an agent can branch
//! on and, where one exists, a concrete next step (REA's "design recovery
//! around the failure": the step must fit what was observed).

use serde::Serialize;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The arguments do not match the tool's contract.
    InvalidArguments,
    /// A ref from an earlier observation no longer names a live element.
    StaleRef,
    /// The window, element or app asked for was not found.
    NotFound,
    /// More than one match where one was required.
    Ambiguous,
    /// The configured policy forbids this action.
    DeniedByPolicy,
    /// The user answered "deny" to a confirmation, or let it time out.
    DeclinedByUser,
    /// The user pressed the emergency stop; nothing runs until they resume.
    StoppedByUser,
    /// The user is using the mouse or keyboard; injected input waits.
    UserActive,
    /// Another agent holds the desktop.
    Busy,
    /// The target runs elevated (as administrator) and Diving does not.
    TargetElevated,
    /// The secure desktop (UAC prompt, lock screen, Ctrl+Alt+Del) is shown.
    SecureDesktop,
    /// The element does not support the requested action.
    Unsupported,
    /// A wait or a call into the target app ran out of time.
    Timeout,
    /// Too many actions in a short time.
    RateLimited,
    /// Windows reported a failure.
    Platform,
    /// The call was cancelled by the client.
    Cancelled,
}

impl ErrorCode {
    pub fn as_str(&self) -> &'static str {
        match self {
            ErrorCode::InvalidArguments => "invalid_arguments",
            ErrorCode::StaleRef => "stale_ref",
            ErrorCode::NotFound => "not_found",
            ErrorCode::Ambiguous => "ambiguous",
            ErrorCode::DeniedByPolicy => "denied_by_policy",
            ErrorCode::DeclinedByUser => "declined_by_user",
            ErrorCode::StoppedByUser => "stopped_by_user",
            ErrorCode::UserActive => "user_active",
            ErrorCode::Busy => "busy",
            ErrorCode::TargetElevated => "target_elevated",
            ErrorCode::SecureDesktop => "secure_desktop",
            ErrorCode::Unsupported => "unsupported",
            ErrorCode::Timeout => "timeout",
            ErrorCode::RateLimited => "rate_limited",
            ErrorCode::Platform => "platform",
            ErrorCode::Cancelled => "cancelled",
        }
    }

    /// The default next step for this code, used when the site that raised
    /// the error has nothing more specific.
    pub fn default_recovery(&self) -> Option<&'static str> {
        Some(match self {
            ErrorCode::InvalidArguments => {
                "Fix the arguments as described and call the tool again."
            }
            ErrorCode::StaleRef => {
                "The UI changed since that ref was issued. Call observe (or find) again and use the new ref."
            }
            ErrorCode::NotFound => {
                "Call observe or windows to see what is available, then retry with a matching target."
            }
            ErrorCode::Ambiguous => {
                "Narrow the target (add a role, window or exact name), or use a ref from observe."
            }
            ErrorCode::DeniedByPolicy => {
                "Do not retry this action. Tell the user it is blocked by Diving's policy; they can change \
                 the policy in Diving's settings if they want to allow it."
            }
            ErrorCode::DeclinedByUser => {
                "The user declined. Do not retry the same action; ask the user how to proceed."
            }
            ErrorCode::StoppedByUser => {
                "The user stopped all agent activity. Stop working and tell the user what you were doing. \
                 Only the user can resume; never try to resume yourself."
            }
            ErrorCode::UserActive => {
                "The user is using the mouse or keyboard. Wait a few seconds and retry."
            }
            ErrorCode::Busy => {
                "Another agent is controlling the desktop. Wait and retry later, or ask the user."
            }
            ErrorCode::TargetElevated => {
                "Windows blocks input from a normal app into an app running as administrator. Ask the user to \
                 do this step, or to run the target app without administrator rights."
            }
            ErrorCode::SecureDesktop => {
                "A UAC prompt, the lock screen or another secure screen is showing. Only the user can answer it; \
                 ask them and retry afterwards."
            }
            ErrorCode::Unsupported => {
                "Use another action for this element (see its listed actions in observe), or click it by coordinates."
            }
            ErrorCode::Timeout => {
                "The condition did not happen in time. Observe the screen to see the current state."
            }
            ErrorCode::RateLimited => "Slow down: wait a few seconds before the next action.",
            ErrorCode::Platform => return None,
            ErrorCode::Cancelled => return None,
        })
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ToolError {
    pub code: ErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery: Option<String>,
}

impl ToolError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            recovery: code.default_recovery().map(str::to_string),
        }
    }

    pub fn with_recovery(mut self, recovery: impl Into<String>) -> Self {
        self.recovery = Some(recovery.into());
        self
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidArguments, message)
    }

    pub fn platform(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Platform, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, message)
    }

    pub fn stopped() -> Self {
        Self::new(
            ErrorCode::StoppedByUser,
            "The user pressed the emergency stop.",
        )
    }

    /// One line for logs and text results: "code: message".
    pub fn summary(&self) -> String {
        format!("{}: {}", self.code, self.message)
    }
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)?;
        if let Some(r) = &self.recovery {
            write!(f, "\nNext step: {r}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ToolError {}

pub type ToolResult<T> = Result<T, ToolError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_serialize_as_their_string() {
        for code in [
            ErrorCode::StaleRef,
            ErrorCode::StoppedByUser,
            ErrorCode::TargetElevated,
        ] {
            assert_eq!(serde_json::to_value(code).unwrap(), code.as_str());
        }
    }

    #[test]
    fn errors_carry_a_recovery_step() {
        let e = ToolError::new(ErrorCode::StaleRef, "e12 is gone");
        assert!(e.recovery.as_deref().unwrap().contains("observe"));
        let shown = e.to_string();
        assert!(shown.starts_with("stale_ref: e12 is gone"));
        assert!(shown.contains("Next step:"));
        let e = ToolError::platform("BitBlt failed").with_recovery("Retry once.");
        assert_eq!(e.recovery.as_deref(), Some("Retry once."));
    }
}
