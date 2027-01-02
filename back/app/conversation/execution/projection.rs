//! A round retains its delivery decision and totals. Only detail readers
//! resolve the committed transcript.

use super::{AIResult, InferenceError, RoundClaim, Uuid, Value, json};
use crate::app::inference::store::{files, hydrate_result};
use crate::app::conversation::mcp_port::native::ToolReceipt;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use std::collections::BTreeSet;

const REFERENCE: &str = "native_result";

/// The public tool journal omits arguments and output. Bind only the item
/// references to confirmed operations in the authorized round detail.
pub(super) fn memory_operations(reads: &[ToolReceipt]) -> serde_json::Map<String, Value> {
    let mut operations = serde_json::Map::new();
    for read in reads.iter().filter(|r| !r.rejected) {
        let Some(uri) = read.call.arguments.get("uri").and_then(Value::as_str) else {
            continue;
        };
        let ids = match (read.call.tool_name.as_str(), uri) {
            ("file_search", "memory://") => {
                let parsed;
                let page = if let Some(text) = read.content.as_str() {
                    let Ok(value) = serde_json::from_str::<Value>(text) else { continue };
                    parsed = value;
                    &parsed
                } else {
                    &read.content
                };
                let Some(hits) = page["hits"].as_array() else { continue };
                hits.iter().filter_map(crate::app::memory::round_context::item_id).collect::<Vec<_>>()
            }
            ("file_read", uri) => {
                let Some(id) = uri.strip_prefix("memory://").and_then(|s| Uuid::parse_str(s).ok()) else {
                    continue;
                };
                vec![id]
            }
            _ => continue,
        };
        operations.insert(read.call.operation_id.to_string(), json!(ids));
    }
    operations
}

fn document_tool(name: &str) -> bool {
    name.starts_with("document_") || matches!(
        name, "file_create" | "file_read" | "file_info" | "file_write" | "file_append"
            | "file_edit" | "file_copy" | "file_move"
    )
}

fn collect_documents(ids: &mut BTreeSet<Uuid>, mut data: &serde_json::Map<String, Value>) {
    loop {
        for field in ["uri", "path", "source", "destination", "document", "document_id"] {
            let Some(value) = data.get(field).and_then(Value::as_str) else { continue };
            let id = if field == "document_id" {
                Some(value.trim())
            } else {
                value.trim().strip_prefix("document://")
            };
            if let Some(id) = id.and_then(|v| Uuid::parse_str(v).ok()) {
                ids.insert(id);
            }
        }
        let Some(next) = data.get("result").and_then(Value::as_object) else { return };
        data = next;
    }
}

pub(in crate::app::conversation) fn receipt_documents(reads: &[ToolReceipt]) -> BTreeSet<Uuid> {
    let mut ids = BTreeSet::new();
    for read in reads.iter().filter(|r| !r.rejected && document_tool(&r.call.tool_name)) {
        collect_documents(&mut ids, &read.call.arguments);
        if let Some(content) = read.content.as_object() {
            collect_documents(&mut ids, content);
        }
    }
    ids
}

// Other drivers can include their tool results in the final transcript
// instead of the local harness's verified receipts.
pub(in crate::app::conversation) fn transcript_documents(result: &AIResult) -> BTreeSet<Uuid> {
    let mut ids = BTreeSet::new();
    for msg in result.messages.iter().filter(|m| {
        m.success && m.tool_name.as_deref().is_some_and(document_tool)
    }) {
        for value in [msg.tool_arguments.as_ref(), msg.tool_result.as_ref()].into_iter().flatten() {
            collect_documents(&mut ids, value);
        }
        if msg.content.trim_start().starts_with('{')
            && let Ok(Value::Object(content)) = serde_json::from_str(&msg.content)
        {
            collect_documents(&mut ids, &content);
        }
    }
    ids
}

/// Keep the common panel lookup below 4 KiB per round. Larger sets use the
/// same reader as earlier compact rounds, without dropping any references.
pub(super) fn index_documents(outcome: &mut Value, result: &AIResult, reads: &[ToolReceipt]) {
    let ids = if reads.is_empty() {
        transcript_documents(result)
    } else {
        receipt_documents(reads)
    };
    if ids.len() <= 100 {
        outcome[REFERENCE]["document_ids"] = json!(ids);
    }
}

/// External channels expose only the accepted answer. Never expand a remote
/// delivery into the private model request, history or tool transcript.
pub(super) fn external_reply(round: &RoundClaim, result: &AIResult, digest: Option<&str>) -> Value {
    let Some(digest) = digest else {
        return reply_text(&result.result);
    };
    json!({"success":true, (REFERENCE):{
        "inference":round.attempt_id, "attempt":result.metadata.get("attempt_id"),
        "digest":digest, "external_reply":true,
        "answer_hash":hex::encode(Sha256::digest(result.result.as_bytes()))
    }})
}

fn reply_text(answer: &str) -> Value {
    json!({"success":true,"result":answer,"text":answer})
}

/// Keep fields used by activity, accounting and delivery checks in SQL.
/// A failed retry can merge earlier diagnostics, or suppress the answer after
/// revocation. Persist only those differences from the original result.
pub(super) async fn compact(
    round: &RoundClaim,
    result: &AIResult,
    digest: Option<&str>,
    mut outcome: Value,
) -> Result<Value, InferenceError> {
    let Some(digest) = digest else {
        return Ok(outcome);
    };
    let mut reference = json!({
        "inference": round.attempt_id,
        "attempt": result.metadata.get("attempt_id"),
        "digest": digest,
    });
    // Work's queued control checks must still match the accepted Messenger
    // acknowledgement exactly, without copying it to the round.
    if outcome["success"] == true {
        let text = outcome["result"].as_str().ok_or(InferenceError::Storage)?;
        reference["answer_hash"] = json!(hex::encode(Sha256::digest(text.as_bytes())));
    }
    let fields = outcome.as_object_mut().ok_or(InferenceError::Storage)?;
    let mut changes = serde_json::Map::new();
    // Both prompts are already in the committed attempt. They are never
    // projected for a stopped round (handled separately by round_control).
    fields.remove("prompt");
    fields.remove("system_prompt");
    // Activity and document lookup also use the committed names. A legacy
    // tool_preview remains readable via hydrate below.
    for (name, unchanged) in [
        ("result", fields["result"] == result.result),
        (
            "structured_output",
            fields.get("structured_output")
                == Some(result.structured_output.as_ref().unwrap_or(&Value::Null)),
        ),
        (
            "messages",
            fields["messages"].as_array().is_some_and(|messages| {
                messages.len() == result.messages.len()
                    && messages
                        .iter()
                        .zip(&result.messages)
                        .all(|(item, original)| {
                            serde_json::to_value(original).is_ok_and(|value| &value == item)
                        })
            }),
        ),
    ] {
        let value = fields.remove(name).ok_or(InferenceError::Storage)?;
        if !unchanged {
            changes.insert(name.to_owned(), value);
        }
    }
    let metadata = fields
        .get_mut("metadata")
        .and_then(Value::as_object_mut)
        .ok_or(InferenceError::Storage)?;
    let mut extra = serde_json::Map::new();
    metadata.retain(|name, value| {
        if matches!(
            name.as_str(),
            "conversation_attempt_count" | "profile_fallback_used" | "dispatch_result"
        ) || (name == "llm_call_ids"
            && value.as_array().is_some_and(|ids| {
                ids.len() <= 64
                    && ids
                        .iter()
                        .all(|id| id.as_str().is_some_and(|id| id.len() == 36))
            }))
        {
            return true;
        }
        if result.metadata.get(name) != Some(&*value) {
            extra.insert(name.clone(), value.clone());
        }
        false
    });
    if !extra.is_empty() {
        changes.insert("metadata".into(), Value::Object(extra));
    }
    if !changes.is_empty() {
        reference["changes"] = files::write_blob(round.attempt_id, &Value::Object(changes))
            .await
            .map_err(|_| InferenceError::Storage)?;
    }
    fields.insert(REFERENCE.into(), reference);
    Ok(outcome)
}

fn unavailable() -> sqlx::Error {
    sqlx::Error::Protocol("Conversation execution content is unavailable".into())
}

/// The caller has authorized the round. Bind the reference back to that
/// round and its original attempt before touching any private content.
pub(in crate::app::conversation) async fn hydrate(
    db: &mut PgConnection,
    round: Uuid,
    outcome: &mut Value,
) -> Result<(), sqlx::Error> {
    let Some(reference) = outcome.get(REFERENCE) else {
        return Ok(());
    };
    let inference: Uuid =
        serde_json::from_value(reference["inference"].clone()).map_err(|_| unavailable())?;
    let attempt: Uuid =
        serde_json::from_value(reference["attempt"].clone()).map_err(|_| unavailable())?;
    let source: Value = sqlx::query_scalar(
        "SELECT t.result FROM public.conversation_round_attempts a
         JOIN public.llm_inferences i ON i.id=a.id
              AND i.authority->>'source_kind'='conversation'
              AND i.authority#>>'{origin_claim,kind}'='round'
              AND i.authority#>'{origin_claim,round_id}'=to_jsonb(a.round_id)
              AND i.authority#>'{origin_claim,attempt_id}'=to_jsonb(a.id)
              AND i.authority#>'{origin_claim,lease_token}'=to_jsonb(a.lease_token)
         JOIN public.llm_inference_attempts t ON t.inference_id=i.id
         WHERE a.round_id=$1 AND a.id=$2 AND t.id=$3 AND t.completed_at IS NOT NULL
           AND t.result->>'run_file'=$4",
    )
    .bind(round)
    .bind(inference)
    .bind(attempt)
    .bind(reference["digest"].as_str().ok_or_else(unavailable)?)
    .fetch_optional(db)
    .await?
    .ok_or_else(unavailable)?;
    let mut base = hydrate_result(inference, attempt, source)
        .await
        .map_err(|_| unavailable())?;
    if reference["external_reply"] == true {
        let text = base["result"].as_str().ok_or_else(unavailable)?;
        if outcome["success"] != true
            || base["success"] != true
            || reference["answer_hash"] != hex::encode(Sha256::digest(text.as_bytes()))
        {
            return Err(unavailable());
        }
        *outcome = reply_text(text);
        return Ok(());
    }
    let mut apply = |mut fields: Value| -> Result<(), sqlx::Error> {
        if let Some(metadata) = fields
            .as_object_mut()
            .ok_or_else(unavailable)?
            .remove("metadata")
        {
            base["metadata"]
                .as_object_mut()
                .ok_or_else(unavailable)?
                .extend(metadata.as_object().ok_or_else(unavailable)?.clone());
        }
        let Value::Object(fields) = fields else {
            return Err(unavailable());
        };
        base.as_object_mut().ok_or_else(unavailable)?.extend(fields);
        Ok(())
    };
    if let Some(changes) = reference.get("changes") {
        let delta = files::read_blob(inference, changes)
            .await
            .map_err(|_| unavailable())?;
        if delta.as_object().is_none_or(|fields| {
            fields.keys().any(|name| {
                !matches!(
                    name.as_str(),
                    "metadata" | "messages" | "result" | "structured_output" | "tools_used"
                )
            })
        }) {
            return Err(unavailable());
        }
        apply(delta)?;
    }
    let preview = reference["tool_preview"] == true;
    let summary = outcome.as_object_mut().ok_or_else(unavailable)?;
    summary.remove(REFERENCE);
    if preview {
        summary.remove("tools_used");
    }
    apply(outcome.take())?;
    *outcome = base;
    Ok(())
}
