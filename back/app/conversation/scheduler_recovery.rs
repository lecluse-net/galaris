//! Recovery reads authenticated checkpoints while their queue owner is locked.

use galaris_checkpoint::policy::{State, assess, assess_scoped_deep, valid_recovery_envelope};

use crate::checkpoint_codec::CheckpointReader;

const MISSING_RECEIPT: &str =
    "Conversation worker stopped after an effect without a recovery checkpoint.";
const UNREADABLE: &str =
    "Conversation recovery checkpoint is unreadable; effects were not replayed.";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RoundVerdict {
    Safe,
    WaitingForAuthorization,
    Blocked(String),
}

impl RoundVerdict {
    pub(crate) fn error(self) -> Option<String> {
        match self {
            Self::Safe | Self::WaitingForAuthorization => None,
            Self::Blocked(reason) => Some(reason),
        }
    }
}

pub(crate) fn round(
    reader: &CheckpointReader,
    stored: Option<&str>,
    driver: &str,
    id: &str,
    effects_started: bool,
) -> RoundVerdict {
    let Some(stored) = stored.filter(|stored| !stored.is_empty()) else {
        return if effects_started {
            RoundVerdict::Blocked(MISSING_RECEIPT.to_owned())
        } else {
            RoundVerdict::Safe
        };
    };
    let Ok(value) = reader.replay_owned(stored, driver, id) else {
        return RoundVerdict::Blocked(UNREADABLE.to_owned());
    };
    if !valid_recovery_envelope(&value) {
        return RoundVerdict::Blocked(UNREADABLE.to_owned());
    }
    match assess(&value) {
        Some(assessment) if assessment.state == State::Safe => RoundVerdict::Safe,
        Some(assessment)
            if assessment.state == State::Reconcile
                && value["status"] == "waiting_for_authorization" =>
        {
            RoundVerdict::WaitingForAuthorization
        }
        Some(assessment) => RoundVerdict::Blocked(format!(
            "Conversation checkpoint cannot safely resume: {}",
            assessment.reason
        )),
        None => RoundVerdict::Blocked(
            "Conversation checkpoint cannot safely resume: Checkpoint driver is unavailable."
                .to_owned(),
        ),
    }
}

pub(crate) fn supports_deep(driver: &str) -> bool {
    matches!(driver, "rust_task_pilot" | "claude_embedded")
}

pub(crate) fn deep(
    reader: &CheckpointReader,
    stored: &str,
    driver: &str,
    submission: &str,
    session: &str,
) -> &'static str {
    let Ok(value) = reader.replay_owned(stored, driver, submission) else {
        return "interrupted";
    };
    let verdict = assess_scoped_deep(&value, driver, submission, session);
    let Some(verdict) = verdict else {
        return "interrupted";
    };
    match value["status"].as_str() {
        Some("waiting_for_authorization") if verdict.resumable() => "waiting_approval",
        Some("running") if verdict.state == State::Safe => "queued",
        _ => "interrupted",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

    #[test]
    fn a_reconcilable_checkpoint_can_only_return_as_an_authorization_wait() {
        let reader = CheckpointReader::new(KEY).unwrap();
        let mut checkpoint = json!({
            "driver_code":"internal", "runtime_run_id":"round", "status":"waiting_for_authorization",
            "data":{"version":5,"resume_reconcilable":true,"effects":[{
                "status":"started","tool_name":"console_exec","effect_policy":"non_idempotent",
                "operation_id":"11111111-2222-4333-8444-555555555555","recovery_scope":"synthetic"
            }]}
        });
        let stored = reader.seal(&checkpoint).unwrap();
        assert_eq!(
            round(&reader, Some(&stored), "internal", "round", true),
            RoundVerdict::WaitingForAuthorization
        );
        checkpoint["status"] = json!("interrupted");
        let stored = reader.seal(&checkpoint).unwrap();
        assert!(matches!(
            round(&reader, Some(&stored), "internal", "round", true),
            RoundVerdict::Blocked(reason) if reason.contains("reconciliation")
        ));
    }

    #[test]
    fn a_claude_checkpoint_cannot_restart_a_confirmed_effect() {
        let reader = CheckpointReader::new(KEY).unwrap();
        let mut checkpoint = json!({
            "driver_code":"claude_embedded","runtime_run_id":"submission","status":"running",
            "data":{"format":"galaris.claude-effects/v1","effects":[]}
        });
        let stored = reader.seal(&checkpoint).unwrap();
        assert_eq!(
            deep(&reader, &stored, "claude_embedded", "submission", "session"),
            "queued"
        );
        checkpoint["data"]["effects"] = json!([{
            "status":"completed","tool_call_id":"synthetic","tool_name":"write_document","arguments":{}
        }]);
        let stored = reader.seal(&checkpoint).unwrap();
        assert_eq!(
            deep(&reader, &stored, "claude_embedded", "submission", "session"),
            "interrupted"
        );
    }

    #[test]
    fn a_native_voice_recovery_keeps_its_admitted_audio_round() {
        const ROUND: &str = "00000000-0000-4000-8000-000000000001";
        const ATTEMPT: &str = "00000000-0000-4000-8000-000000000002";
        const CALL: &str = "00000000-0000-4000-8000-000000000003";
        const OPERATION: &str = "00000000-0000-4000-8000-000000000004";
        const APPROVAL: &str = "00000000-0000-4000-8000-000000000005";
        let reader = CheckpointReader::new(KEY).unwrap();
        let mut checkpoint = json!({
            "driver_code":"rust_task_pilot", "runtime_run_id":ROUND, "status":"waiting_for_authorization",
            "data":{"version":5,"resume_safe":true,"effects":[],"rust_tool_turn":{
                "origin":{
                    "agent_id":1,"model_id":7,"model_code":"synthetic","attempt_id":ATTEMPT,
                    "run_id":ROUND,"request_limit":2,"round_id":ROUND,"driver_code":"rust_task_pilot","audio":true
                },"protocol":"chat","model_name":"synthetic","provider_id":5,"provider_url":"https://voice.example.test/v1",
                "objective":"Record my preference.","prompt":"Record my preference.","instructions":"Voice instructions.",
                "history":[],"tools":[],"policies":{"memory_remember":"non_idempotent"},"tool_limit":2,
                "context_metadata":{},"preparation_cost":0.0,"preparation_time":0.0,
                "entries":[{"id":CALL,"attempt_id":ATTEMPT,"receipts":[{
                    "call":{"call_id":"synthetic","name":"memory_remember","arguments":{}},
                    "operation_id":OPERATION,"authorization_id":APPROVAL,
                    "status":"waiting_for_authorization","policy":"non_idempotent"
                }]}]
            }}
        });
        let stored = reader.seal(&checkpoint).unwrap();
        assert_eq!(
            round(&reader, Some(&stored), "rust_task_pilot", ROUND, true),
            RoundVerdict::Safe
        );
        checkpoint["data"]["rust_tool_turn"]["origin"]["audio"] = json!(false);
        let stored = reader.seal(&checkpoint).unwrap();
        assert!(matches!(
            round(&reader, Some(&stored), "rust_task_pilot", ROUND, true),
            RoundVerdict::Blocked(_)
        ));
        checkpoint["data"]["rust_tool_turn"]["origin"]["audio"] = json!(true);
        checkpoint["data"]["rust_tool_turn"]["entries"][0]["receipts"][0]["status"] = json!("started");
        let stored = reader.seal(&checkpoint).unwrap();
        assert!(matches!(
            round(&reader, Some(&stored), "rust_task_pilot", ROUND, true),
            RoundVerdict::Blocked(_)
        ));
    }
}
