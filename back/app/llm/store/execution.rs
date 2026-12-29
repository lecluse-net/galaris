//! SQL remains the arbiter of claims and outcomes. Only a committed reference
//! may be followed. Historical rows never require a file store.
use super::*;

const MEDIA_BLOB: &str = "run-blob-v1:";

fn admission_proof(authority: &InferenceAuthority) -> Result<Value, StoreError> {
    // Persist the complete ordered proof alongside the execution.
    serde_json::to_value(authority).map_err(|_| StoreError::storage())
}

/// Keep encrypted inline attachments separate from both the readable input
/// and the SQL grant. The cipher still authenticates the user and model.
pub(crate) async fn proxy_media(run: Uuid, sealed: &str) -> Result<String, StoreError> {
    let Some(digest) = sealed.strip_prefix(MEDIA_BLOB) else {
        return Ok(sealed.to_owned());
    };
    match files::read_blob(run, &json!({"run_file":digest})).await? {
        Value::String(cipher) => Ok(cipher),
        _ => Err(StoreError::storage()),
    }
}

async fn stage_media(run: Uuid, sealed: &str) -> Result<String, StoreError> {
    if sealed.starts_with(MEDIA_BLOB) {
        return Err(StoreError::InvalidRequest("Invalid inline media"));
    }
    let reference = files::write_blob(run, &json!(sealed)).await?;
    let digest = reference["run_file"].as_str().ok_or_else(StoreError::storage)?;
    Ok(format!("{MEDIA_BLOB}{digest}"))
}

pub(super) async fn replay_authority(operation: &Operation, id: Uuid) -> Result<Value, StoreError> {
    let mut authority = operation.authority.clone();
    if let Some(sealed) = authority["sealed_proxy_image"].as_str() {
        let cipher = proxy_media(operation.id, sealed).await?;
        authority["sealed_proxy_image"] = json!(stage_media(id, &cipher).await?);
    }
    Ok(authority)
}

pub(crate) fn compact_request(value: &Value) -> Value {
    let mut compact = json!({});
    for key in [
        "schema_version",
        "run_file",
        "execution",
        "run_id",
        "purpose",
        "llm_id",
        "agent_id",
        "origin",
        "native_tool_limit",
        "gateway_fallback",
        "deadline_seconds",
        "reasoning_effort",
        "direct_agent_role",
        "direct_token_ref",
        "direct_target",
        "direct_limits",
        "output_retry_of",
        "codex_retry_of",
        "manual_recovery_of",
        "tool_continuation_of",
        "decision_leg",
        "decision_predecessor",
        "profile_fallback_from_call",
        "private_contact_capture",
        crate::app::llm::document_summary::PRIVATE_REQUEST_FIELD,
    ] {
        if let Some(field) = value.get(key) {
            compact[key] = field.clone();
        }
    }
    if let Some(kind) = value.pointer("/output/kind") {
        compact["output"] = json!({"kind":kind});
        // The round control query binds a Work preparation to this exact
        // output contract. Keep its discriminator, never the full schema.
        if value["purpose"] == "conversation.work_objective"
            && kind == "tool_json"
            && value["output"]["name"] == "final_result"
        {
            compact["output"]["name"] = json!("final_result");
        }
    }
    if value["history"].as_array().is_some_and(Vec::is_empty) {
        compact["history"] = json!([]);
    }
    if let Some(api) = value.get("api_request") {
        compact["api_request"] = json!({});
        for key in [
            "request_limit", "output_retries", "allow_profile_fallback",
            "schema_version", "protocol", "stream", "inline_image", "inline_pdf",
        ] {
            if let Some(field) = api.get(key) {
                compact["api_request"][key] = field.clone();
            }
        }
    }
    compact
}

pub(crate) async fn hydrate_input(run: Uuid, value: Value) -> Result<Value, StoreError> {
    if value.get("run_file").is_none() {
        return Ok(value);
    }
    let mut full = files::read_input(run, &value).await?;
    full["run_file"] = value["run_file"].clone();
    if compact_request(&full) != value {
        return Err(StoreError::storage());
    }
    Ok(full)
}

pub(crate) async fn hydrate_result(
    run: Uuid,
    attempt: Uuid,
    value: Value,
) -> Result<Value, StoreError> {
    if value.get("run_file").is_none() {
        return Ok(value);
    }
    let mut result = files::read_result(run, attempt, &value).await?;
    journal::read_content(run, &mut result).await?;
    if result["metadata"]["inference_id"] != json!(run)
        || result["metadata"]["attempt_id"] != json!(attempt)
    {
        return Err(StoreError::storage());
    }
    if result["prompt"].is_null() {
        let input = files::read_input(run, &result["input_ref"]).await?;
        result["prompt"] = input["prompt"].clone();
        result["system_prompt"] = input["system_prompt"].clone();
        result.as_object_mut().unwrap().remove("input_ref");
    }
    Ok(result)
}

pub(super) async fn freeze_result(
    op: &Operation,
    attempt: &Attempt,
    mut result: Value,
) -> Result<Value, StoreError> {
    if op.request.get("run_file").is_none() {
        return Ok(result);
    }
    let mut reference =
        json!({"success":result["success"],"cost":result["cost"],"control_revision":op.revision+1});
    if result["prompt"] == op.request["prompt"]
        && result["system_prompt"] == op.request["system_prompt"]
    {
        result.as_object_mut().unwrap().remove("prompt");
        result.as_object_mut().unwrap().remove("system_prompt");
        result["input_ref"] = json!({"run_file":op.request["run_file"]});
    }
    journal::freeze_content(op.id, &mut result).await?;
    reference["run_file"] =
        files::write_result(op.id, attempt.id, &result).await?["run_file"].clone();
    Ok(reference)
}

pub(super) async fn stage_input(run: Uuid, mut request: Value) -> Result<Value, StoreError> {
    request
        .as_object_mut()
        .ok_or(StoreError::InvalidRequest("Invalid execution"))?
        .remove("run_file");
    let reference = files::write_input(run, &request).await?;
    request["run_file"] = reference["run_file"].clone();
    Ok(compact_request(&request))
}

impl InferenceStore {
    pub(crate) async fn create_execution_in(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        id: Uuid,
        request: &Value,
        authority: &InferenceAuthority,
        prepared: bool,
        deadline: Option<DateTime<Utc>>,
    ) -> Result<Uuid, StoreError> {
        validate_authority(authority)?;
        let mut request = request.clone();
        validate_request_model(&mut request, Some(authority))?;
        let timeout = deadline_seconds(&request)?;
        if id.is_nil() || !request["execution"].is_object() || request.get("run_file").is_some() {
            return Err(StoreError::InvalidRequest("Invalid execution control"));
        }
        files::lock_admission(tx, id).await?;
        let owner = authority.requester_user_id;
        let authority = if let Some(sealed) = authority.sealed_proxy_image.as_deref() {
            let mut proof = json!(authority);
            proof["sealed_proxy_image"] = json!(stage_media(id, sealed).await?);
            proof
        } else {
            admission_proof(authority)?
        };
        if let Some((existing, binding)) = sqlx::query_as::<_, (Value, Value)>(
            "SELECT request,authority FROM llm_inferences WHERE id=$1",
        )
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        {
            if !existing["run_file"].is_string()
                || authority != binding
                || files::read_input(id, &existing).await? != request
            {
                return Err(StoreError::Conflict("Execution identity already reserved"));
            }
            return Ok(id);
        }
        let compact = stage_input(id, request).await?;
        let state = if prepared {
            InferenceState::Prepared
        } else {
            InferenceState::Queued
        };
        if !insert_operation(
            tx, id, &compact, &authority, owner, timeout, deadline, None, state,
        )
        .await?
        {
            return Err(StoreError::Conflict("Execution identity already reserved"));
        }
        Ok(id)
    }
}

// A batch can finish syncing while a supervisor commits a stop. The first
// accepted hold fixes the last visible byte, even after a worker crash.
pub(super) async fn held_boundary(
    db: &mut PgConnection,
    run: Uuid,
    attempt: Uuid,
) -> Result<Option<i64>, StoreError> {
    Ok(sqlx::query_scalar::<_, i64>(
        "SELECT boundary FROM llm_execution_states
         WHERE inference_id=$1 AND attempt_id=$2 AND state IN ('pausing','stopping')
         ORDER BY revision LIMIT 1",
    )
    .bind(run)
    .bind(attempt)
    .fetch_optional(db)
    .await?)
}

pub(super) async fn boundary(
    db: &mut PgConnection,
    run: Uuid,
    attempt: Uuid,
) -> Result<u64, StoreError> {
    if let Some(end) = held_boundary(db, run, attempt).await? {
        return u64::try_from(end).map_err(|_| StoreError::storage());
    }
    stream::highwater(run, attempt).await
}

/// Persist navigation and decision history in the same transaction as the
/// transition. Replaying a receipt never allocates a second state position.
pub(crate) async fn record_control(db: &mut PgConnection, run: Uuid) -> Result<(), StoreError> {
    let Some((attempt,revision,state,origin,held))=sqlx::query_as::<_,(Uuid,i32,String,Option<String>,bool)>(
        "SELECT a.id,i.revision,i.status::text,i.authority->>'source_kind',
                coalesce(i.authority#>'{approval_batch,paused}'='true'::jsonb,false)
           FROM llm_inferences i JOIN llm_inference_attempts a
             ON a.inference_id=i.id AND a.number=i.generation
          WHERE i.id=$1 AND i.request ? 'run_file'
            AND NOT EXISTS(SELECT FROM llm_execution_states s WHERE s.inference_id=i.id AND s.revision=i.revision)"
    ).bind(run).fetch_optional(&mut *db).await? else { return Ok(()) };
    let boundary = if revision == 1 {
        0
    } else {
        boundary(db, run, attempt).await?
    };
    let mut projected = match state.as_str() {
        "stopped" => "cancelled",
        state => state,
    }
    .to_owned();
    let mut evidence = None;
    if matches!(origin.as_deref(), Some("work" | "conversation")) && revision > 1 {
        let mut proof = approvals::evidence(db, run, attempt).await?;
        projected =
            profile_controls::projected_state(db, run, &projected, !proof.waits.is_empty()).await?;
        if held && matches!(projected.as_str(), "running" | "waiting" | "queued") {
            projected = "paused".into();
        }
        if projected == "waiting" && proof.waits.is_empty() {
            proof
                .waits
                .push(json!({"kind":"dependency","wait_id":Uuid::new_v5(&attempt,b"children")}));
        }
        if matches!(projected.as_str(), "cancelled" | "failed" | "completed") {
            proof.waits.clear();
            proof
                .effects
                .retain(|effect| effect["status"] != "pending_approval");
        }
        if !proof.waits.is_empty() || !proof.effects.is_empty() || !proof.proposals.is_empty() {
            // A later tool continuation can charge more physical calls on
            // the same lease. Preserve the accounting seen by this wait.
            let mut receipt = json!({"metadata":{}});
            if projected == "waiting" {
                journal::aggregate_usage(db, attempt, &mut receipt).await?;
            }
            evidence = Some(
                files::write_blob(
                    run,
                    &json!({
                        "waits":proof.waits, "effects":proof.effects, "proposals":proof.proposals,
                        "usage":receipt["usage"],"calls":receipt["metadata"]["llm_call_ids"]
                    }),
                )
                .await?,
            );
        }
    }
    // PostgreSQL folds an identical notification from the enclosing command
    // and only publishes the new control boundary when both changes commit.
    sqlx::query("INSERT INTO llm_execution_states(id,inference_id,attempt_id,revision,state,boundary,evidence)
                 VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(inference_id,revision) DO NOTHING
                 RETURNING pg_notify($8,inference_id::text)")
        .bind(Uuid::new_v4()).bind(run).bind(attempt).bind(revision).bind(projected)
        .bind(boundary as i64).bind(evidence).bind(CHANGES_CHANNEL).execute(db).await?;
    Ok(())
}

/// Fail closed even when the private volume cannot accept another byte. No
/// staged success is authoritative. Physical usage and effect receipts remain
/// in their own journals. This record never grants permission to regenerate.
pub(super) async fn fail_storage(
    db: &mut PgConnection,
    op: &Operation,
    attempt: &Attempt,
) -> Result<(), StoreError> {
    let mut result = partial_result(&Value::Null, "Execution storage unavailable");
    result["control_revision"] = json!(op.revision + 1);
    result["metadata"] =
        json!({"problem_code":"storage","inference_id":op.id,"attempt_id":attempt.id});
    journal::close_abandoned(db, op.id, attempt.id, &result).await?;
    journal::aggregate_usage(db, attempt.id, &mut result).await?;
    let boundary = boundary(db, op.id, attempt.id).await.unwrap_or_default() as i64;
    sqlx::query(
        "UPDATE llm_inference_attempts SET status='failed', completed_at=clock_timestamp(),
        lease_expires_at=NULL, final_sequence=$2, result=$3 WHERE id=$1",
    )
    .bind(attempt.id)
    .bind(boundary as i32 + 1)
    .bind(result)
    .execute(&mut *db)
    .await?;
    sqlx::query("UPDATE llm_inferences SET status='failed',revision=revision+1 WHERE id=$1")
        .bind(op.id)
        .execute(&mut *db)
        .await?;
    sqlx::query(
        "INSERT INTO llm_execution_states(id,inference_id,attempt_id,revision,state,boundary)
        SELECT $1,id,$3,revision,'failed',$4 FROM llm_inferences WHERE id=$2",
    )
    .bind(Uuid::new_v4())
    .bind(op.id)
    .bind(attempt.id)
    .bind(boundary)
    .execute(&mut *db)
    .await?;
    observe_failure(db, op, attempt, "storage").await;
    super::notify_terminal(db, op).await
}

/// Agent owners project their own terminal failures. Other inferences can
/// fail before a provider call exists or after the last successful response.
pub(super) async fn observe_failure(
    db: &mut PgConnection,
    op: &Operation,
    attempt: &Attempt,
    code: &str,
) {
    use crate::app::incident::{FailureEvent, observe, record};
    if op.agent_attempt(attempt.id).is_some() && code != "storage" {
        return;
    }
    observe(db, op.id, async |db| {
        let last: Option<(Uuid, String, Option<String>, String)> = sqlx::query_as(
            "SELECT id,status,provider_code,effective_model FROM public.llm_calls
             WHERE inference_attempt_id=$1 ORDER BY started_at DESC,id DESC LIMIT 1",
        ).bind(attempt.id).fetch_optional(&mut *db).await?;
        // A failed physical call already owns the provider diagnostic.
        if let Some((id, status, _, _)) = &last
            && status == "failed" && code == "provider"
            && sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM failure_incidents WHERE idempotency_key=$1)"
            ).bind(format!("llm-call:{id}")).fetch_one(&mut *db).await?
        {
            return Ok(());
        }
        let key = format!("inference:{}:{}", op.id, attempt.id);
        record(db, FailureEvent {
            idempotency_key: &key,
            phase: "inference",
            error_type: "InferenceError",
            error_code: Some(code),
            error_message: "Inference execution failed.",
            attempt_number: Some(op.generation),
            llm_call_id: last.as_ref().map(|row| row.0),
            provider_code: last.as_ref().and_then(|row| row.2.as_deref()),
            model_code: last.as_ref().map(|row| row.3.as_str()),
            trace: [
                ("source".into(), json!("inference")),
                ("inference_id".into(), json!(op.id)),
                ("model_id".into(), json!(op.request["llm_id"].as_i64())),
                ("attempt_id".into(), json!(attempt.id)),
            ].into_iter().collect(),
            ..Default::default()
        }).await?;
        Ok(())
    }).await;
}

#[test]
fn only_an_owner_managed_agent_run_accepts_a_null_model() {
    let request = json!({
        "prompt":"synthetic", "agent_id":1, "llm_id":null,
        "execution":{"level":"agent_run"}
    });
    assert!(validate_request(&mut request.clone()).is_err());
    for (domain, claim) in [
        ("work", json!({"claim":{"driver":"openai_messages","model_id":null}})),
        ("conversation", json!({"kind":"deep","driver":"openai_messages","model_id":null})),
    ] {
        let mut authority = InferenceAuthority {
            source_kind: Some(domain.to_owned()),
            origin_claim: Some(claim),
            manual_driver: true,
            ..Default::default()
        };
        assert!(validate_request_model(&mut request.clone(), Some(&authority)).is_ok());
        let mut invalid = request.clone();
        invalid["execution"]["level"] = json!("llm_call");
        assert!(validate_request_model(&mut invalid, Some(&authority)).is_err());
        invalid = request.clone();
        invalid["llm_id"] = json!(2);
        assert!(validate_request_model(&mut invalid, Some(&authority)).is_err());
        invalid.as_object_mut().unwrap().remove("llm_id");
        assert!(validate_request_model(&mut invalid, Some(&authority)).is_err());
        authority.manual_driver = false;
        assert!(validate_request_model(&mut request.clone(), Some(&authority)).is_err());
    }
}

#[test]
fn admission_never_truncates_messenger_grants() {
    let mut authority = InferenceAuthority {
        conversation_input_ids: vec![Uuid::new_v4(), Uuid::new_v4()],
        ..Default::default()
    };
    assert_eq!(admission_proof(&authority).unwrap(), json!(authority));
    authority.conversation_input_ids = (0..2_000).map(|_| Uuid::new_v4()).collect();
    assert_eq!(admission_proof(&authority).unwrap(), json!(authority));
}

pub(super) async fn read_events(
    operation: &Operation,
    attempt: Uuid,
    after: i32,
    limit: usize,
    state: InferenceState,
    final_sequence: Option<i32>,
    result: Option<Value>,
) -> Result<EventBatch, StoreError> {
    let run = operation.id;
    let producer = operation.agent_attempt(attempt).map(Producer::AgentCall);
    let mut events = Vec::new();
    if final_sequence.is_none_or(|end| after < end - 1) {
        for frame in stream::read(run, attempt, after as u64)
            .await?
            .into_iter()
            .take(limit)
        {
            let sequence = i32::try_from(frame.sequence).map_err(|_| StoreError::storage())?;
            if final_sequence.is_some_and(|end| sequence >= end) {
                break;
            }
            events.push(InferenceEvent {
                inference_id: run,
                attempt_id: attempt,
                sequence,
                producer,
                data: EventData::Message {
                    call_id: frame.call,
                    message: json!(frame.message),
                },
            });
        }
    }
    if events.is_empty() && final_sequence.is_some_and(|end| after < end - 1) {
        return Err(StoreError::storage());
    }
    let position = events.last().map_or(after, |event| event.sequence);
    if events.len() < limit
        && let Some(sequence) = final_sequence.filter(|end| Some(*end) == position.checked_add(1))
        && let Some(result) = result
    {
        events.push(InferenceEvent {
            inference_id: run,
            attempt_id: attempt,
            sequence,
            producer,
            data: EventData::Result {
                result: hydrate_result(run, attempt, result).await?,
            },
        });
    }
    Ok(EventBatch { state, events })
}
