//! Adopt a frozen standalone request only under the command's row locks.
//! No profile lookup, provider call, or new deadline belongs to this conversion.
use crate::app::llm::profile_selection::FallbackModel;
use super::super::{
    chat_proxy,
    inference_router::{InferenceInput, stored_request},

};
use super::{
    Attempt, InferenceAction, InferenceAuthority, InferenceState, Operation, StoreError,
    deadline_seconds, validate_authority, validate_request,
};
use axum::http::HeaderMap;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;

#[cfg(test)]
#[path = "../tests/store/historical/mod.rs"]
mod tests;

/// Normalize only known diagnostics from older servers, never prompts or provider content.
pub(in crate::app::inference) fn legacy_connection_denial(detail: &str) -> bool {
    matches!(
        detail,
        "personal subscription policy denied the primary"
            | "This inference cannot use the configured personal subscription."
            | "Subscription access denied"
            | "subscription_denied"
            | "MailSubscriptionAccessError"
    ) || detail.starts_with("MailSubscriptionAccessError:")
}

fn invalid() -> StoreError {
    StoreError::Conflict("This historical inference cannot be executed as a standalone request")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FrozenFallback {
    profile_id: i32,
    from_llm_id: Option<i32>,
    reason: Option<String>,
}

fn fallback(
    original: &Value,
    primary: &mut i32,
    authority: &mut InferenceAuthority,
) -> Result<(), StoreError> {
    let secondary =
        serde_json::from_value::<Option<i32>>(original["profile_fallback_llm_id"].clone())
            .map_err(|_| invalid())?;
    let effort = serde_json::from_value::<Option<String>>(
        original["profile_fallback_reasoning_effort"].clone(),
    )
    .map_err(|_| invalid())?;
    if original["profile_fallback"].is_null() {
        return if secondary.is_some() || effort.is_some() {
            Err(invalid())
        } else {
            Ok(())
        };
    }
    let route: FrozenFallback =
        serde_json::from_value(original["profile_fallback"].clone()).map_err(|_| invalid())?;
    if original["allow_profile_fallback"] != true
        || original["profile_fallback_resolved"] != true
        || original["agent_id"].is_null()
        || original["purpose"]
            .as_str()
            .is_some_and(|s| s.starts_with("lab."))
    {
        return Err(invalid());
    }
    let (llm_id, reasoning_effort) = match (secondary, route.from_llm_id) {
        (Some(id), None) if route.reason.is_none() && id != *primary => (id, effort),
        (None, Some(id)) if route.reason.is_some() && effort.is_none() && id != *primary => {
            // Python persisted the selected fallback model on a
            // connection denial. Keep that choice and the original model
            // for accounting, without trying the primary again.
            authority.connection_fallback_prepared = true;
            (
                std::mem::replace(primary, id),
                serde_json::from_value(original["reasoning_effort"].clone())
                    .map_err(|_| invalid())?,
            )
        }
        _ => return Err(invalid()),
    };
    authority.profile_fallback = Some(FallbackModel {
        profile_id: route.profile_id,
        llm_id,
        reasoning_effort,
    });
    Ok(())
}

pub(super) fn public_protocol(source: &Value) -> bool {
    matches!(
        chat_proxy::protocol_request(source),
        Some(chat_proxy::ExternalProtocol::Chat | chat_proxy::ExternalProtocol::Responses)
    ) && source["purpose"] == ""
        && source["agent_id"].is_null()
        && source["embedded_origin"].is_null()
        && source["sdk_request"] == false
        && source["managed_runtime_request"] == false
        && source["unwrap_deferred_tools"] == false
        && source["preserve_message_history"] == false
        && source["request_timeout"].is_null()
        && source["body"]["stream"] != true
        && source["body"]["store"] != true
        && source["body"].is_object()
        && source["parameters"]
            .as_object()
            .is_some_and(|p| p.is_empty())
        && source["model_field"].is_null()
        && source["profile_fallback"].is_null()
        && source.get("output").is_none()
        && source.get("output_retries").is_none()
}

fn convert(operation: &Operation) -> Result<(Value, Value), StoreError> {
    let source = &operation.request;
    let protocol = public_protocol(source);
    // Keep the entire legacy payload as the public API representation. Do
    // not let private transport keys or unrecognised capabilities through.
    if !source.as_object().is_some_and(|fields| {
        fields.keys().all(|field| {
            (protocol
                && matches!(
                    field.as_str(),
                    "protocol"
                        | "body"
                        | "deep_session_id"
                        | "work_attempt_id"
                        | "embedded_origin"
                        | "sdk_request"
                        | "managed_runtime_request"
                        | "unwrap_deferred_tools"
                        | "preserve_message_history"
                        | "request_timeout"
                        | "retain_image_preview"
                        | "force_reasoning_effort"
                ))
                || matches!(
                    field.as_str(),
                    "schema_version"
                        | "llm_id"
                        | "work_id"
                        | "agent_id"
                        | "prompt"
                        | "system_prompt"
                        | "parameters"
                        | "request_limit"
                        | "count_tokens_before_request"
                        | "purpose"
                        | "model_field"
                        | "reasoning_effort"
                        | "correlation_ref"
                        | "agent_run_id"
                        | "conversation_round_id"
                        | "process_run_id"
                        | "deadline_seconds"
                        | "profile_fallback"
                        | "profile_fallback_llm_id"
                        | "profile_fallback_reasoning_effort"
                        | "profile_fallback_resolved"
                        | "allow_profile_fallback"
                        | "output"
                        | "output_retries"
                )
        })
    }) || !operation.authority.as_object().is_some_and(|fields| {
        fields.keys().all(|field| {
            matches!(
                field.as_str(),
                "requester_user_id"
                    | "source_kind"
                    | "source_id"
                    | "messenger_origin"
                    | "api_token_label"
            )
        })
    }) {
        return Err(invalid());
    }
    let (mut request, agent) = if protocol {
        let model = serde_json::from_value(source["llm_id"].clone()).map_err(|_| invalid())?;
        let request =
            chat_proxy::frozen_text(operation.id, model, source, deadline_seconds(source)?)
                .map_err(|_| invalid())?;
        (request, None)
    } else {
        let input: InferenceInput =
            serde_json::from_value(source.clone()).map_err(|_| invalid())?;
        let (request, _, agent) = input
            .into_request(operation.id, &HeaderMap::new())
            .map_err(|_| invalid())?;
        (request, agent)
    };
    let mut authority = operation.authority()?;
    authority.authenticated_direct = true;
    fallback(source, &mut request.llm_id, &mut authority)?;
    validate_authority(&authority)?;
    let mut stored = stored_request(&request, source.clone(), agent).map_err(|_| invalid())?;
    if protocol {
        stored["frozen_public_protocol"] = json!(true);
    }
    validate_request(&mut stored)?;
    if deadline_seconds(&stored)?.is_some() && operation.deadline_at.is_none() {
        return Err(invalid());
    }
    Ok((stored, json!(authority)))
}

pub(super) async fn adopt(
    db: &mut PgConnection,
    operation: &mut Operation,
    attempt: &Attempt,
    action: InferenceAction,
    role: Option<i32>,
) -> Result<(), StoreError> {
    let ready = match action {
        InferenceAction::Start => {
            operation.status == InferenceState::Prepared
                && attempt.status == InferenceState::Prepared
        }
        InferenceAction::Resume => {
            matches!(
                operation.status,
                InferenceState::Paused | InferenceState::Interrupted
            ) && operation.status == attempt.status
        }
        InferenceAction::Replay => operation.status.is_terminal() && attempt.status.is_terminal(),
        // Control-only commands never transfer work to the Rust scheduler.
        InferenceAction::Pause | InferenceAction::Stop => return Ok(()),
    };
    if !ready || attempt.lease_expires_at.is_some() || sqlx::query_scalar::<_,bool>(
        "SELECT EXISTS(SELECT FROM llm_inference_attempts a WHERE a.inference_id=$1
           AND (a.result#>>'{metadata,provider_outcome}'='unknown'
                OR EXISTS(SELECT FROM llm_calls c WHERE c.inference_attempt_id=a.id AND c.status='running')))"
    ).bind(operation.id).fetch_one(&mut *db).await? {
        return Err(invalid());
    }
    let (mut request, authority) = convert(operation)?;
    if !request["agent_id"].is_null() {
        request["direct_agent_role"] = json!(role);
    }
    // Replays get a new native row. Never rewrite a terminal source.
    if action != InferenceAction::Replay {
        sqlx::query("UPDATE llm_inferences SET request=$2,authority=$3 WHERE id=$1")
            .bind(operation.id)
            .bind(&request)
            .bind(&authority)
            .execute(db)
            .await?;
    }
    operation.request = request;
    operation.authority = authority;
    Ok(())
}

/// Expiring an abandoned lease settles the previous attempt. It never
/// transfers the request to the queue. An unresolved provider charge is
/// durable evidence that even a later command must not submit another call.
pub(super) async fn recover_expired(pool: &sqlx::PgPool) -> Result<usize, StoreError> {
    let ids: Vec<uuid::Uuid> = sqlx::query_scalar(
        "SELECT i.id FROM llm_inferences i
         JOIN llm_inference_attempts a ON a.inference_id=i.id AND a.number=i.generation
         WHERE a.status='running' AND a.lease_expires_at<=clock_timestamp()
           AND i.status IN ('running','pausing','stopping')
           AND (i.request->>'schema_version' IN ('galaris.text-inference-request/v1','galaris.structured-inference-request/v1')
             OR (i.request->>'schema_version'='galaris.protocol-inference-request/v1' AND i.request->>'purpose'=''
                 AND i.request->>'protocol' IN ('chat','responses') AND i.request->>'agent_id' IS NULL
                 AND i.request->>'embedded_origin' IS NULL AND i.request->>'request_timeout' IS NULL
                 AND i.request->>'model_field' IS NULL AND i.request->>'profile_fallback' IS NULL
                 AND NOT (i.request ?| ARRAY['output','output_retries'])
                 AND i.request->'parameters'='{}'::jsonb AND jsonb_typeof(i.request->'body')='object'
                 AND i.request->'managed_runtime_request'='false'::jsonb
                 AND i.request->'sdk_request'='false'::jsonb
                 AND i.request->'unwrap_deferred_tools'='false'::jsonb
                 AND i.request->'preserve_message_history'='false'::jsonb
                 AND i.request#>'{body,stream}' IS DISTINCT FROM 'true'::jsonb
                 AND i.request#>'{body,store}' IS DISTINCT FROM 'true'::jsonb))
           AND i.requester_user_id>0 AND i.authority->'requester_user_id'=to_jsonb(i.requester_user_id)
           AND i.authority->>'source_kind' IS NULL AND i.authority->>'source_id' IS NULL
           AND i.authority->'messenger_origin' IS DISTINCT FROM 'true'::jsonb
           AND i.authority->>'origin_claim' IS NULL AND i.authority->>'work_gateway' IS NULL
           AND i.request->>'origin' IS NULL AND i.request->>'authority' IS NULL
           AND i.request->>'deep_session_id' IS NULL AND i.request->>'deep_submission_id' IS NULL
           AND i.request->>'work_attempt_id' IS NULL
           AND i.request->>'work_id' IS NULL AND i.request->>'agent_run_id' IS NULL
           AND i.request->>'conversation_round_id' IS NULL AND i.request->>'process_run_id' IS NULL
           AND NOT EXISTS(SELECT FROM llm_provider_permits p JOIN llm_calls c ON p.call_id=c.id
                          WHERE c.inference_attempt_id=a.id AND p.expires_at>clock_timestamp())
         ORDER BY a.lease_expires_at,a.id LIMIT 100",
    ).fetch_all(pool).await?;
    let mut recovered = 0;
    for id in ids {
        let mut tx = pool.begin().await?;
        let (op, attempt) = super::lock_operation(&mut tx, id).await?;
        let now = super::database_now(&mut tx).await?;
        if !super::is_legacy_direct(&op, true)
            || attempt.status != InferenceState::Running
            || attempt.lease_expires_at.is_none_or(|expires| expires > now)
        {
            continue;
        }
        let terminal = match op.status {
            InferenceState::Running => InferenceState::Interrupted,
            InferenceState::Pausing => InferenceState::Paused,
            InferenceState::Stopping => InferenceState::Stopped,
            _ => continue,
        };
        let calls: Vec<uuid::Uuid> = sqlx::query_scalar(
            "SELECT id FROM llm_calls WHERE inference_attempt_id=$1 ORDER BY id FOR UPDATE",
        )
        .bind(attempt.id)
        .fetch_all(&mut *tx)
        .await?;
        if !calls.is_empty() {
            let permits:Vec<bool>=sqlx::query_scalar(
                "SELECT expires_at>clock_timestamp() FROM llm_provider_permits WHERE call_id=ANY($1) FOR UPDATE"
            ).bind(&calls).fetch_all(&mut *tx).await?;
            if permits.contains(&true) {
                continue;
            }
        }
        let mut result = super::partial_result(
            &op.request,
            "The execution lease expired. Explicit resume is required.",
        );
        if !calls.is_empty() {
            result["metadata"]["provider_outcome"] = json!("unknown");
            result["metadata"]["error"] = json!(
                "Execution lease expired after provider admission. Check the original call before any new request."
            );
        }
        super::finish_attempt(&mut tx, &op, &attempt, result, terminal).await?;
        tx.commit().await?;
        recovered += 1;
    }
    Ok(recovered)
}
