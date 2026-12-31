use serde_json::json;
use uuid::Uuid;

use super::{
    Checkpoint, CheckpointError, CheckpointFormat, Encryption, RigCheckpoint, RigProgress,
    RigRecovery,
    effects::{EffectCall, EffectError, EffectJournal, EffectPolicy, Receipt, Recovery},
};
use crate::app::inference::contracts::{AIResult, PromptMessage, PromptRole};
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
fn pydantic_reconciliation_requires_a_matching_version_and_receipt() {
    use super::pydantic::{Recovery, assess};
    let mut saved = internal(&Uuid::new_v4().to_string(), 5);
    assert_eq!(assess(&saved), Some(Recovery::Safe));
    saved["data"]["effects"] = json!([{
        "tool_name":"file_create","arguments":{"path":"document://"},
        "native_document_creation":true,"operation_id":Uuid::new_v4(),
        "status":"error_reported","outcome":"unknown",
        "result":{"schema":"galaris.tool-error/v1","status":"error","outcome":"unknown"}
    }]);
    assert_eq!(assess(&saved), Some(Recovery::Reconcile));
    saved["data"]["version"] = json!(4);
    assert_eq!(assess(&saved), Some(Recovery::Unsafe));
    saved["data"]["version"] = json!(5);
    saved["data"]["effects"][0]["status"] = json!("failed");
    saved["data"]["resume_reconcilable"] = json!(true);
    assert_eq!(assess(&saved), Some(Recovery::Unsafe));
    saved["data"]["effects"][0]["outcome"] = json!("rejected");
    assert_eq!(assess(&saved), Some(Recovery::Safe));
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

    let mut records = vec![first.clone(), last.clone()];
    for _ in 0..35 {
        let parent = format!("{:x}", Sha256::digest(records.last().unwrap().as_bytes()));
        records.push(
            cipher.encrypt(
                &json!({
                    "checkpoint":internal(&run, 5), "prefixes": {}, "parent":parent
                })
                .to_string(),
            ),
        );
    }
    assert!(Checkpoint::read_encrypted(&records.join("\n"), &cipher, "internal", &run).is_ok());

    let mut running = internal(&run, 5);
    running["status"] = json!("running");
    let tail = cipher.encrypt(
        &json!({
            "checkpoint": running,
            "prefixes": {},
            "parent": format!("{:x}", Sha256::digest(last.as_bytes())),
        })
        .to_string(),
    );
    assert_eq!(
        Checkpoint::status_from_encrypted(
            &format!("{first}\n{last}\n{tail}"),
            &cipher,
            "internal",
            &run,
        ),
        Ok("running".to_owned()),
    );
    assert_eq!(
        Checkpoint::status_from_encrypted(
            &format!("unreadable-first-record\n{last}\n{tail}"),
            &cipher,
            "internal",
            &run,
        ),
        Err(CheckpointError::Authentication),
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
    let rejection = json!({
        "schema":"galaris.tool-error/v1", "status":"error", "outcome":"rejected",
        "error":"Synthetic source rejected before writing."
    });
    for (version, outcome, result, expected) in [
        (5, "rejected", rejection.clone(), true),
        (4, "rejected", rejection.clone(), true),
        (3, "rejected", rejection.clone(), false),
        (5, "rejected", json!(null), false),
        (5, "unknown", rejection.clone(), false),
        (
            5,
            "unknown",
            json!({"schema":"galaris.tool-error/v1","status":"error",
                              "outcome":"unknown","error":"Synthetic reply lost."}),
            false,
        ),
    ] {
        let mut reported = internal(&run, version);
        reported["data"]["effects"] = json!([
            {"status":"error_reported","outcome":outcome,"effect_policy":"non_idempotent","result":result}
        ]);
        assert_eq!(
            Checkpoint::read(reported, "internal", &run)
                .unwrap()
                .permits_text_restart(),
            expected,
        );
    }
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
fn rig_checkpoint_preserves_input_and_does_not_fall_back_to_python() {
    let run = Uuid::new_v4();
    let history = vec![PromptMessage {
        role: PromptRole::User,
        content: "Synthetic admitted message".into(),
    }];
    let mut state = RigCheckpoint::new(run, history.clone()).unwrap();
    state.progress = RigProgress::Interrupted;
    let saved = state.snapshot().unwrap();
    assert_eq!(saved.format(), CheckpointFormat::Rig);
    assert!(saved.permits_text_restart());

    let raw = saved.into_value();
    let key = cipher();
    let stored = key.encrypt(&raw.to_string());
    let restored = Checkpoint::read_encrypted(&stored, &key, "internal", &run.to_string())
        .unwrap()
        .into_rig()
        .unwrap();
    assert!(
        matches!(restored.recovery(), RigRecovery::Text(messages) if messages == history.as_slice())
    );

    let mut foreign_effects = raw.clone();
    foreign_effects["data"]["effect_journal"]["run_id"] = json!(Uuid::new_v4());
    assert_eq!(
        Checkpoint::read(foreign_effects, "internal", &run.to_string()).err(),
        Some(CheckpointError::WrongRun),
    );
    let mut future = raw;
    future["data"]["format"] = json!("galaris.rig-checkpoint/v2");
    future["data"]["version"] = json!(5);
    assert_eq!(
        Checkpoint::read(future, "internal", &run.to_string()).err(),
        Some(CheckpointError::UnsupportedVersion),
    );
}

#[test]
fn rig_restart_reuses_admitted_operation_and_returns_only_a_durable_completion() {
    let run = Uuid::new_v4();
    let call = tool_call(EffectPolicy::NonIdempotent);
    let approval = Uuid::new_v4();
    let mut state = RigCheckpoint::new(run, Vec::new()).unwrap();
    state.progress = RigProgress::WaitingForAuthorization;
    assert_eq!(
        state.snapshot().err(),
        Some(CheckpointError::InvalidJournal)
    );
    state.journal.prepare(call.clone()).unwrap();
    state.journal.defer_authorization(&call, approval).unwrap();

    let saved = state.snapshot().unwrap();
    assert!(!saved.permits_text_restart());
    let from_wait = || state.snapshot().unwrap().into_rig().unwrap();
    assert!(from_wait().waiting_journal(&[], &call, approval).is_ok());
    assert!(
        from_wait()
            .waiting_journal(&[], &call, Uuid::new_v4())
            .is_err()
    );
    let mut forged = call.clone();
    forged.arguments.insert("unexpected".into(), json!(true));
    assert!(from_wait().waiting_journal(&[], &forged, approval).is_err());
    let mut state = saved.into_rig().unwrap();
    assert!(matches!(state.recovery(), RigRecovery::ResolveEffects));
    assert_eq!(
        state.journal.recovery(&call),
        Ok(Recovery::WaitForAuthorization {
            request_id: approval
        }),
    );
    state.journal.approve(&call, approval).unwrap();
    state.journal.start(&call).unwrap();
    state.progress = RigProgress::Interrupted;
    let saved = state.snapshot().unwrap();
    assert!(!saved.permits_text_restart());
    let mut state = saved.into_rig().unwrap();
    assert!(state.journal.calls().eq([&call]));
    assert_eq!(state.journal.recovery(&call), Ok(Recovery::Reconcile));
    assert_eq!(
        state.journal.start(&call),
        Err(EffectError::InvalidTransition)
    );

    let terminal: AIResult = serde_json::from_value(json!({
        "prompt": "Synthetic task", "result": "Finished", "success": true,
    }))
    .unwrap();
    state.progress = RigProgress::Completed(Box::new(terminal));
    assert_eq!(
        state.snapshot().err(),
        Some(CheckpointError::InvalidJournal)
    );
    state
        .journal
        .complete(
            &call,
            Receipt::Reconciled {
                operation_id: call.operation_id,
                value: json!({"receipt": "original effect"}),
            },
        )
        .unwrap();
    let saved = state.snapshot().unwrap();
    assert!(!saved.permits_text_restart());
    let restored = saved.clone().into_rig().unwrap();
    assert!(
        matches!(restored.recovery(), RigRecovery::UseResult(result) if result.result == "Finished")
    );
    assert!(matches!(
        restored.journal.recovery(&call),
        Ok(Recovery::ReuseReceipt { success: true, .. })
    ));
    let mut missing_proof = saved.into_value();
    missing_proof["result"]
        .as_object_mut()
        .unwrap()
        .remove("success");
    assert_eq!(
        Checkpoint::read(missing_proof, "internal", &run.to_string()).err(),
        Some(CheckpointError::InvalidEnvelope),
    );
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
    journal.defer_authorization(&call, request_id).unwrap();
    let sibling = tool_call(EffectPolicy::Idempotent);
    journal.prepare(sibling.clone()).unwrap();
    assert_eq!(
        journal.defer_authorization(&sibling, request_id),
        Err(EffectError::IdentityChanged)
    );

    // A duplicated authorization in durable input must fail before recovery.
    let mut invalid = serde_json::to_value(&journal).unwrap();
    invalid["effects"][1]["status"] = json!("waiting_for_authorization");
    invalid["effects"][1]["request_id"] = json!(request_id);
    assert_eq!(
        EffectJournal::read(invalid, run).err(),
        Some(EffectError::InvalidJournal)
    );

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

    // Terminal receipts keep the original request bound across restarts.
    for dispatched in [false, true] {
        let mut branch = restored(&journal, run);
        if dispatched {
            branch.start(&call).unwrap();
            branch
                .complete(&call, Receipt::Returned(json!("done")))
                .unwrap();
        } else {
            let denied = json!({"status":"revoked"});
            branch
                .reject_before_dispatch(&call, Some(request_id), denied.clone())
                .unwrap();
            branch = restored(&branch, run);
            branch
                .reject_before_dispatch(&call, Some(request_id), denied.clone())
                .unwrap();
            assert_eq!(
                branch.reject_before_dispatch(&call, Some(request_id), json!("different")),
                Err(EffectError::InvalidTransition)
            );
            assert_eq!(
                branch.reject_before_dispatch(&call, Some(Uuid::new_v4()), denied),
                Err(EffectError::InvalidTransition)
            );
        }
        let mut recovered = restored(&branch, run);
        assert_eq!(
            recovered.defer_authorization(&sibling, request_id),
            Err(EffectError::IdentityChanged)
        );
        assert_eq!(recovered.start(&call), Err(EffectError::InvalidTransition));
        recovered
            .defer_authorization(&sibling, Uuid::new_v4())
            .unwrap();

        // Existing v1 checkpoints did not persist request IDs on terminal records.
        let mut legacy = serde_json::to_value(&branch).unwrap();
        legacy["effects"][0]
            .as_object_mut()
            .unwrap()
            .remove("approval_request_id");
        let legacy = EffectJournal::read(legacy, run).unwrap();
        assert!(matches!(
            legacy.recovery(&call),
            Ok(Recovery::ReuseReceipt { success, .. }) if success == dispatched
        ));
    }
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

#[test]
fn legacy_text_is_matched_against_admitted_turns_without_importing_provider_state() {
    let history = vec![
        PromptMessage {
            role: PromptRole::User,
            content: "first".into(),
        },
        PromptMessage {
            role: PromptRole::Assistant,
            content: "reply".into(),
        },
    ];
    let run = Uuid::new_v4().to_string();
    for version in 1..=5 {
        let mut saved = internal(&run, version);
        saved["data"]["message_history"] = json!([
            {"kind":"request","parts":[{"part_kind":"system-prompt","content":"policy"},{"part_kind":"user-prompt","content":"first"}]},
            {"kind":"response","parts":[{"part_kind":"text","content":"reply"}]},
            {"kind":"request","parts":[{"part_kind":"user-prompt","content":"next"}]}
        ]);
        let read = |value| Checkpoint::read(value, "internal", &run).unwrap();
        let checkpoint = read(saved.clone());
        assert!(checkpoint.matches_text_restart(&history, "policy", "next"));
        assert!(!checkpoint.matches_text_restart(&history, "other", "next"));
        assert!(!checkpoint.matches_text_restart(&history[1..], "policy", "next"));
        for extra in [
            json!({"kind":"response","parts":[{"part_kind":"thinking","content":"reply"}]}),
            json!({"kind":"response","parts":[{"part_kind":"text","content":"reply","signature":"hidden"}]}),
            json!({"kind":"response","parts":[{"part_kind":"text","content":["reply"]}]}),
            json!({"kind":"response","parts":[{"part_kind":"text","content":"reply"}],"instructions":"other"}),
        ] {
            saved["data"]["message_history"][1] = extra;
            assert!(!read(saved.clone()).matches_text_restart(&history, "policy", "next"));
        }
    }
}
