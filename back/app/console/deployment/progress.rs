use super::ReadError;
use std::panic::Location;

// Only closed, non-secret causes are eligible for persistence. SSH payloads,
// database values, paths on the target and arbitrary error strings stay private.
pub(crate) struct Progress {
    pub(crate) stage: &'static str,
    pub(crate) reason: &'static str,
    pub(crate) location: &'static Location<'static>,
    pub(crate) command: Option<(&'static str, i32)>,
}
impl Progress {
    #[track_caller]
    pub(crate) fn new() -> Self {
        Self {
            stage: "authorize Console release",
            reason: "operation failed",
            location: Location::caller(),
            command: None,
        }
    }
    #[track_caller]
    pub(crate) fn stage(&mut self, stage: &'static str) {
        self.stage = stage;
        self.command = None;
        self.location = Location::caller();
        self.reason = "operation failed";
    }
    #[track_caller]
    pub(crate) fn remote(&mut self, error: &ReadError) {
        self.location = Location::caller();
        self.reason = match error {
            ReadError::ReleaseCommand {
                operation,
                exit,
                reason,
            } => {
                self.command = Some((*operation, *exit));
                *reason
            }
            ReadError::InvalidConfiguration => "invalid configuration or missing packaged release",
            ReadError::InvalidLocator => "invalid remote locator",
            ReadError::HostKeyMismatch => "SSH host key changed",
            ReadError::Authentication => "authentication failed",
            ReadError::UnsafePath => "unsafe installation path",
            ReadError::InvalidText => "invalid helper response",
            ReadError::TooLarge => "release size limit exceeded",
            ReadError::Changed => "release changed or helper operation failed",
            ReadError::Busy => "native_busy",
            ReadError::Timeout => "SSH operation timed out",
            ReadError::Transport => "SSH transport failure",
        };
    }
}
