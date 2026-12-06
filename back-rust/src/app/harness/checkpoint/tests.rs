use serde_json::json;
use uuid::Uuid;

use super::{
    Checkpoint, CheckpointError, CheckpointFormat, Encryption,
    effects::{EffectCall, EffectError, EffectJournal, EffectPolicy, Receipt, Recovery},
};
use sha2::{Digest, Sha256};

fn internal(run: &str, version: u64) -> serde_json::Value {
    json!({
        "driver_code":"internal",
        "runtime_run_id":run,
        "status":"interrupted",
        "opaque_envelope_field":{"revision":41},
        "data":{"version":version,"resume_safe":true,"effects":[],"message_history":[]}
    })
}

fn claude(run: &str) -> serde_json::Value {
    json!({
        "driver_code":"claude_embedded",
        "runtime_run_id":run,
        "status":"waiting_for_authorization",
        "data":{
            "format":"galaris.claude-effects/v1","effects":[],
            "sdk_session":"synthetic-opaque-session",
            "future_fields":{"retain":true}
        }
    })
}

fn cipher() -> Encryption {
    Encryption::from_master_key(
        Some("synthetic checkpoint encryption key for tests only"),
        false,
    )
    .unwrap()
}

#[test]
fn pydantic_read_preserves_provider_history_and_unknown_fields() {
    let run = Uuid::new_v4().to_string();
    for version in 1..=5 {
        let mut original = internal(&run, version);
        original["data"]["message_history"] = json!([{
            "kind":"response","provider_response_id":"synthetic-response","parts":[{
                "part_kind":"thinking","id":"synthetic-item","signature":"synthetic-opaque-signature",
                "provider_details":{"encrypted_content":"synthetic-opaque-content"}
            }]
        }]);
        let checkpoint = Checkpoint::read(original.clone(), "internal", &run).unwrap();
        assert_eq!(checkpoint.format(), CheckpointFormat::Pydantic(version));
        assert_eq!(checkpoint.message_history().unwrap().len(), 1);
        assert_eq!(checkpoint.into_value(), original);
    }
}

#[test]
fn rejects_unknown_checkpoint_and_result_schema_versions_and_wrong_bindings() {
    let run = Uuid::new_v4().to_string();
    assert_eq!(
        Checkpoint::read(internal(&run, 6), "internal", &run).err(),
        Some(CheckpointError::UnsupportedVersion),
    );
    let mut snapshot = internal(&run, 5);
    snapshot["schema_version"] = json!(2);
    assert_eq!(
        Checkpoint::read(snapshot.clone(), "internal", &run).err(),
        Some(CheckpointError::UnsupportedVersion),
    );
    snapshot["schema_version"] = json!(1);
    snapshot["result"] = json!({"schema_version":"galaris.execution-result/v3"});
    assert_eq!(
        Checkpoint::read(snapshot, "internal", &run).err(),
        Some(CheckpointError::UnsupportedVersion),
    );
    assert_eq!(
        Checkpoint::read(internal(&run, 5), "internal", &Uuid::new_v4().to_string()).err(),
        Some(CheckpointError::WrongRun),
    );
    assert_eq!(
        Checkpoint::read(claude(&run), "internal", &run).err(),
        Some(CheckpointError::WrongRun),
    );
}

#[test]
fn python_delta_keeps_the_prefix_and_only_updates_known_arrays() {
    let run = Uuid::new_v4().to_string();
    let mut initial = internal(&run, 5);
    initial["data"]["message_history"] = json!([
        {"kind":"request","parts":[{"part_kind":"user-prompt","content":"synthetic"}]},
        {"kind":"response","parts":[{"part_kind":"text","content":"old suffix"}]}
    ]);
    let mut next = internal(&run, 5);
    next["status"] = json!("waiting_for_authorization");
    next["data"]["message_history"] = json!([
        {"kind":"response","parts":[{"part_kind":"text","content":"new suffix"}]}
    ]);
    let cipher = cipher();
    let first = cipher.encrypt(&initial.to_string());
    let delta = json!({
        "checkpoint":next,"prefixes":{"message_history":1},
        "parent":format!("{:x}", Sha256::digest(first.as_bytes()))
    });
    let last = cipher.encrypt(&delta.to_string());
    let stored = format!("{first}\n{last}");
    let checkpoint = Checkpoint::read_encrypted(&stored, &cipher, "internal", &run).unwrap();
    let history = checkpoint.message_history().unwrap();
    assert_eq!(history[0]["parts"][0]["content"], "synthetic");
    assert_eq!(history[1]["parts"][0]["content"], "new suffix");
    assert_eq!(
        Checkpoint::status_from_encrypted(&stored, &cipher, "internal", &run).unwrap(),
        "waiting_for_authorization",
    );
    let wrong_parent = cipher.encrypt(&initial.to_string());
    assert_eq!(
        Checkpoint::read_encrypted(
            &format!("{wrong_parent}\n{last}"),
            &cipher,
            "internal",
            &run
        )
        .err(),
        Some(CheckpointError::InvalidChain),
    );
    let mut invalid_delta = delta;
    invalid_delta["prefixes"] = json!({"message_history":3});
    let invalid = cipher.encrypt(&invalid_delta.to_string());
    assert_eq!(
        Checkpoint::read_encrypted(&format!("{first}\n{invalid}"), &cipher, "internal", &run).err(),
        Some(CheckpointError::InvalidChain),
    );
}

#[test]
fn claude_sealed_session_and_unknown_fields_remain_opaque() {
    let run = Uuid::new_v4().to_string();
    let snapshot = claude(&run);
    let cipher = cipher();
    let sealed = cipher.encrypt(&snapshot.to_string());
    let checkpoint = Checkpoint::read_encrypted(&sealed, &cipher, "claude_embedded", &run).unwrap();
    assert_eq!(checkpoint.format(), CheckpointFormat::Claude);
    assert!(!checkpoint.permits_text_restart());
    assert_eq!(checkpoint.into_value(), snapshot);
    assert_eq!(
        Checkpoint::status_from_encrypted(&sealed, &cipher, "claude_embedded", &run).unwrap(),
        "waiting_for_authorization",
    );
    assert_eq!(
        Checkpoint::status_from_encrypted("invalid-ciphertext", &cipher, "claude_embedded", &run),
        Err(CheckpointError::Authentication),
    );
}

#[test]
fn text_restart_keeps_confirmed_or_uncertain_effects_for_their_owner() {
    let run = Uuid::new_v4().to_string();
    let mut snapshot = internal(&run, 5);
    assert!(
        Checkpoint::read(snapshot.clone(), "internal", &run)
            .unwrap()
            .permits_text_restart()
    );
    for status in [
        "started",
        "outcome_unknown",
        "completed",
        "waiting_for_authorization",
        "unknown_future_status",
    ] {
        snapshot["data"]["effects"] = json!([{"status":status,"effect_policy":"non_idempotent"}]);
        assert!(
            !Checkpoint::read(snapshot.clone(), "internal", &run)
                .unwrap()
                .permits_text_restart()
        );
    }
    // Older checkpoints can contain provider tool calls without a journal.
    snapshot["data"].as_object_mut().unwrap().remove("effects");
    snapshot["data"]["message_history"] = json!([{
        "kind":"response","parts":[{"part_kind":"tool-call","tool_call_id":"synthetic"}]
    }]);
    assert!(
        !Checkpoint::read(snapshot, "internal", &run)
            .unwrap()
            .permits_text_restart()
    );
}

fn tool_call(policy: EffectPolicy) -> EffectCall {
    EffectCall {
        operation_id: Uuid::new_v4(),
        turn_id: Uuid::new_v4(),
        tool_name: "synthetic_tool".into(),
        tool_call_id: "synthetic-provider-call".into(),
        arguments: serde_json::from_value(json!({"text":"first payload"})).unwrap(),
        policy,
    }
}

fn restored(journal: &EffectJournal, run: Uuid) -> EffectJournal {
    EffectJournal::read(serde_json::to_value(journal).unwrap(), run).unwrap()
}

#[test]
fn crash_after_dispatch_blocks_mutation_until_original_receipt_is_reconciled() {
    let run = Uuid::new_v4();
    let call = tool_call(EffectPolicy::NonIdempotent);
    let mut journal = EffectJournal::new(run).unwrap();
    assert_eq!(journal.recovery(&call), Ok(Recovery::Prepare));
    journal.prepare(call.clone()).unwrap();
    assert_eq!(
        restored(&journal, run).recovery(&call),
        Ok(Recovery::Ready {
            approval_request_id: None
        })
    );
    journal.start(&call).unwrap();

    // The effect completed externally but the worker died before recording it.
    let mut journal = restored(&journal, run);
    assert_eq!(journal.recovery(&call), Ok(Recovery::Reconcile));
    assert_eq!(journal.start(&call), Err(EffectError::InvalidTransition));
    assert_eq!(
        journal.retry_replayable(&call, EffectPolicy::Read),
        Err(EffectError::InvalidTransition)
    );
    assert_eq!(
        journal.reject_before_dispatch(&call, None, json!({"status":"rejected"})),
        Err(EffectError::InvalidTransition),
    );
    journal.record_uncertain(&call).unwrap();
    let receipt = json!({"synthetic_receipt":42});
    assert_eq!(
        journal.complete(&call, Receipt::Returned(receipt.clone())),
        Err(EffectError::InvalidTransition),
    );
    assert_eq!(
        journal.complete(
            &call,
            Receipt::Reconciled {
                operation_id: Uuid::new_v4(),
                value: receipt.clone()
            }
        ),
        Err(EffectError::IdentityChanged),
    );
    journal
        .complete(
            &call,
            Receipt::Reconciled {
                operation_id: call.operation_id,
                value: receipt.clone(),
            },
        )
        .unwrap();
    let mut journal = restored(&journal, run);
    assert_eq!(
        journal.recovery(&call),
        Ok(Recovery::ReuseReceipt {
            receipt: &receipt,
            success: true
        })
    );
    assert_eq!(journal.start(&call), Err(EffectError::InvalidTransition));
    assert_eq!(
        journal.complete(&call, Receipt::Returned(json!("changed result"))),
        Err(EffectError::InvalidTransition)
    );
}

#[test]
fn approval_survives_restart_and_is_bound_to_the_same_operation_and_arguments() {
    let run = Uuid::new_v4();
    let call = tool_call(EffectPolicy::Idempotent);
    let request_id = Uuid::new_v4();
    let mut journal = EffectJournal::new(run).unwrap();
    journal.prepare(call.clone()).unwrap();
    journal.defer_authorization(&call, request_id).unwrap();

    let mut journal = restored(&journal, run);
    assert_eq!(
        journal.recovery(&call),
        Ok(Recovery::WaitForAuthorization { request_id })
    );
    let mut forged = call.clone();
    forged.arguments.insert("text".into(), json!("changed"));
    assert_eq!(
        journal.approve(&forged, request_id),
        Err(EffectError::IdentityChanged)
    );
    assert_eq!(
        journal.approve(&call, Uuid::new_v4()),
        Err(EffectError::InvalidTransition)
    );
    assert_eq!(journal.start(&call), Err(EffectError::InvalidTransition));
    journal.approve(&call, request_id).unwrap();
    assert_eq!(
        journal.recovery(&call),
        Ok(Recovery::Ready {
            approval_request_id: Some(request_id)
        })
    );
    journal.start(&call).unwrap();
    assert_eq!(journal.recovery(&call), Ok(Recovery::Reconcile));
    assert_eq!(
        journal.reopen_undispatched(&call, request_id),
        Err(EffectError::IdentityChanged)
    );
    journal
        .reopen_undispatched(&call, call.operation_id)
        .unwrap();
    assert_eq!(
        journal.recovery(&call),
        Ok(Recovery::Ready {
            approval_request_id: Some(request_id)
        })
    );
}

#[test]
fn retry_requires_the_current_policy_and_provider_identity_includes_the_turn() {
    let run = Uuid::new_v4();
    let call = tool_call(EffectPolicy::Read);
    let mut journal = EffectJournal::new(run).unwrap();
    journal.prepare(call.clone()).unwrap();
    journal.start(&call).unwrap();
    let mut journal = restored(&journal, run);
    assert_eq!(journal.recovery(&call), Ok(Recovery::RetryReplayable));
    assert_eq!(
        journal.retry_replayable(&call, EffectPolicy::NonIdempotent),
        Err(EffectError::InvalidTransition)
    );
    assert!(journal.retry_replayable(&call, EffectPolicy::Read).is_ok());

    let mut other = call.clone();
    other.operation_id = Uuid::new_v4();
    assert_eq!(journal.recovery(&other), Err(EffectError::IdentityChanged));
    other.turn_id = Uuid::new_v4();
    assert_eq!(journal.recovery(&other), Ok(Recovery::Prepare));
}
