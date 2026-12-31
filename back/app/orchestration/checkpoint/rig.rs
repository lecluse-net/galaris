//! Durable Rig run state, independent of a provider transport and an attempt lease.

use serde_json::{Value, json};
use uuid::Uuid;

use crate::app::inference::contracts::{AIResult, PromptMessage};

use super::{
    Checkpoint, CheckpointError,
    effects::{EffectCall, EffectError, EffectJournal, Recovery},
};

pub(super) const PREFIX: &str = "galaris.rig-checkpoint/";
pub(super) const FORMAT: &str = "galaris.rig-checkpoint/v1";

pub(crate) enum RigProgress {
    Running,
    Interrupted,
    WaitingForAuthorization,
    WaitingForChildren,
    Completed(Box<AIResult>),
}

impl RigProgress {
    fn status(&self) -> &str {
        match self {
            Self::Running => "running",
            Self::Interrupted => "interrupted",
            Self::WaitingForAuthorization => "waiting_for_authorization",
            Self::WaitingForChildren => "waiting_for_children",
            Self::Completed(_) => "completed",
        }
    }
}

pub(crate) struct RigCheckpoint {
    pub(crate) history: Vec<PromptMessage>,
    pub(crate) journal: EffectJournal,
    pub(crate) progress: RigProgress,
}

/// A restart of the text loop cannot stand in for resuming an admitted tool
/// operation. The domain still requires an active lease and live authorization.
#[cfg_attr(not(test), expect(dead_code, reason = "Live restart only checks the recovery kind, tests verify the borrowed payloads"))]
pub(crate) enum RigRecovery<'a> {
    Text(&'a [PromptMessage]),
    ResolveEffects,
    AwaitChildren,
    UseResult(&'a AIResult),
}

impl RigCheckpoint {
    #[cfg(test)]
    pub(crate) fn new(run: Uuid, history: Vec<PromptMessage>) -> Result<Self, CheckpointError> {
        Ok(Self {
            history,
            journal: EffectJournal::new(run).map_err(|_| CheckpointError::WrongRun)?,
            progress: RigProgress::Running,
        })
    }

    pub(crate) fn snapshot(&self) -> Result<Checkpoint, CheckpointError> {
        let run = self.journal.run_id();
        let result = match &self.progress {
            RigProgress::Completed(result) => Some(result.as_ref()),
            _ => None,
        };
        let payload = json!({
            "driver_code": "internal",
            "runtime_run_id": run,
            "status": self.progress.status(),
            "result": result,
            "data": {
                "format": FORMAT,
                "message_history": self.history,
                "effect_journal": self.journal,
            },
        });
        Checkpoint::read(payload, "internal", &run.to_string())
    }

    /// A valid envelope alone cannot authorize an arbitrary deferred call.
    pub(crate) fn waiting_journal(
        self,
        history: &[PromptMessage],
        call: &EffectCall,
        request: Uuid,
    ) -> Result<EffectJournal, CheckpointError> {
        if self.history != history
            || !matches!(self.progress, RigProgress::WaitingForAuthorization)
            || self.journal.recovery(call)
                != Ok(Recovery::WaitForAuthorization {
                    request_id: request,
                })
        {
            return Err(CheckpointError::InvalidJournal);
        }
        Ok(self.journal)
    }

    pub(crate) fn recovery(&self) -> RigRecovery<'_> {
        match &self.progress {
            RigProgress::Completed(result) => RigRecovery::UseResult(result),
            RigProgress::WaitingForChildren => RigRecovery::AwaitChildren,
            RigProgress::Running | RigProgress::Interrupted if self.journal.calls().len() == 0 => {
                RigRecovery::Text(&self.history)
            }
            _ => RigRecovery::ResolveEffects,
        }
    }

    pub(super) fn read_payload(payload: &Value) -> Result<Self, CheckpointError> {
        let run: Uuid = serde_json::from_value(payload["runtime_run_id"].clone())
            .map_err(|_| CheckpointError::WrongRun)?;
        let data = &payload["data"];
        let history = serde_json::from_value(data["message_history"].clone())
            .map_err(|_| CheckpointError::InvalidHistory)?;
        let journal = EffectJournal::read(data["effect_journal"].clone(), run).map_err(
            |error| match error {
                EffectError::WrongRun => CheckpointError::WrongRun,
                EffectError::UnsupportedVersion => CheckpointError::UnsupportedVersion,
                _ => CheckpointError::InvalidJournal,
            },
        )?;
        let result = &payload["result"];
        let progress = match payload["status"].as_str() {
            Some("completed") => {
                if !journal.settled() {
                    return Err(CheckpointError::InvalidJournal);
                }
                // AIResult is backward-compatible with a missing success flag. A
                // native completed checkpoint needs an explicit terminal success.
                if result["success"] != true {
                    return Err(CheckpointError::InvalidEnvelope);
                }
                let result = serde_json::from_value(result.clone())
                    .map_err(|_| CheckpointError::InvalidEnvelope)?;
                RigProgress::Completed(Box::new(result))
            }
            _ if !result.is_null() => return Err(CheckpointError::InvalidEnvelope),
            Some("running") => RigProgress::Running,
            Some("interrupted") => RigProgress::Interrupted,
            Some("waiting_for_children") => RigProgress::WaitingForChildren,
            Some("waiting_for_authorization") if journal.awaiting_authorization() => {
                RigProgress::WaitingForAuthorization
            }
            Some("waiting_for_authorization") => return Err(CheckpointError::InvalidJournal),
            _ => return Err(CheckpointError::InvalidEnvelope),
        };
        Ok(Self {
            history,
            journal,
            progress,
        })
    }
}
