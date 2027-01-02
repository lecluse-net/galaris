//! Work owns the settlement, cost and display preview. The accepted inference
//! attempt already owns the transcript. A caller must first authorize the Work.

use serde_json::{Value, json};
use sqlx::PgConnection;
use std::collections::BTreeMap;
use uuid::Uuid;

use crate::app::inference::store::{files, hydrate_result};

const REFERENCE: &str = "native_result";
const FAILURE: &str = "native_failure";
const PREVIEW_CHARS: usize = 4_000;
const INLINE_METADATA_BYTES: usize = 4 * 1024;

pub(super) fn preview(text: &str) -> String {
    text.chars().take(PREVIEW_CHARS).collect()
}

fn unavailable() -> sqlx::Error {
    sqlx::Error::Protocol("Work result content is unavailable".into())
}

/// Called only after checking the exact terminal receipt. Historical
/// inferences still carry their complete payload in SQL.
pub(super) async fn compact(
    db: &mut PgConnection,
    work: Uuid,
    inference: Uuid,
    projection: &mut Value,
) -> Result<bool, sqlx::Error> {
    let failed = projection["schema_version"] == "galaris.execution-result/v2"
        && projection["success"] == false;
    let reference: Option<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('inference',i.id,'attempt',a.id,'digest',a.result->'run_file')
         FROM public.llm_inferences i JOIN public.llm_inference_attempts a
           ON a.inference_id=i.id AND a.number=i.generation
         WHERE i.id=$1 AND i.authority->>'source_kind'='work'
           AND i.authority->'source_id'=to_jsonb($2::uuid) AND i.request ? 'run_file'
           AND (i.status='completed' OR ($3 AND i.status IN ('failed','stopped','interrupted')))
           AND a.status=i.status AND a.result ? 'run_file'",
    )
    .bind(inference)
    .bind(work)
    .bind(failed)
    .fetch_optional(db)
    .await?;
    let Some(mut reference) = reference else {
        return Ok(false);
    };
    if failed {
        // A successful inference can be denied publication. Never reconnect
        // this projection to the provider's original answer or messages.
        let body = json!({"work": work, "source": reference, "projection": projection});
        let fields = projection.as_object_mut().ok_or_else(unavailable)?;
        fields.retain(|name, _| {
            matches!(
                name.as_str(),
                "schema_version"
                    | "success"
                    | "failure"
                    | "cost"
                    | "usage"
                    | "execution_time"
                    | "disposition"
                    | "authorization_requests"
                    | "metadata"
            )
        });
        let metadata = fields["metadata"].as_object_mut().ok_or_else(unavailable)?;
        metadata.retain(|name, value| {
            matches!(
                name.as_str(),
                "error_code"
                    | "stage"
                    | "dispatch_inference_id"
                    | "inference_status"
                    | "deadline_exceeded"
            ) && value.to_string().len() <= 256
        });
        match files::write_blob(inference, &body).await {
            Ok(blob) => reference["body"] = blob,
            Err(_) => {
                // A failed volume cannot prevent the owner from revoking
                // publication and settling the error. Detail fails closed.
                tracing::warn!(%work, %inference, "Work failure detail unavailable");
                reference["unavailable"] = json!(true);
            }
        }
        fields.insert(FAILURE.into(), reference);
        return Ok(true);
    }
    let fields = projection.as_object_mut().ok_or_else(unavailable)?;
    // Synthesis deliberately replaces the model context with the original
    // objective and totals across leaves. Only its final answer is shared.
    let dispatch = fields.contains_key("decision_inference");
    if dispatch || fields["schema_version"] == "galaris.execution-result/v2" {
        for key in ["prompt", "system_prompt", "messages"] {
            fields.remove(key);
        }
        // The committed attempt already contains the ordered tool list.
        if fields
            .get("tools_used")
            .is_some_and(|tools| tools.to_string().len() > INLINE_METADATA_BYTES)
        {
            fields.remove("tools_used");
        }
    }
    if !dispatch {
        fields["result"] = json!(preview(fields["result"].as_str().ok_or_else(unavailable)?));
        if fields["schema_version"] == "galaris.execution-result/v2" {
            // The Work owner may augment these after the physical receipt
            // (fallback selection, milestones, calls spanning a resumption).
            let metadata = fields["metadata"].as_object_mut().ok_or_else(unavailable)?;
            metadata.retain(|key, _| {
                matches!(
                    key.as_str(),
                    "model_id"
                        | "model_code"
                        | "model_fallback_used"
                        | "blocked_milestones"
                        | "llm_call_ids"
                        // The managed transport stamps the Work attempt.
                        // Its V1 receipt has a different inference attempt.
                        | "producer"
                        | "sequence"
                )
            });
            if serde_json::to_vec(metadata)
                .map_err(|_| unavailable())?
                .len()
                > INLINE_METADATA_BYTES
            {
                let extra =
                    json!({"work": work, "attempt": reference["attempt"], "metadata": metadata});
                reference["metadata"] = files::write_blob(inference, &extra)
                    .await
                    .map_err(|_| unavailable())?;
                metadata.clear();
            }
            if !fields["structured_output"].is_null() {
                fields.remove("structured_output");
            }
        }
    }
    fields.insert(REFERENCE.into(), reference);
    Ok(true)
}

async fn failure_detail(
    db: &mut PgConnection,
    work: Uuid,
    marker: &Value,
) -> Result<Value, sqlx::Error> {
    let inference: Uuid =
        serde_json::from_value(marker["inference"].clone()).map_err(|_| unavailable())?;
    let attempt: Uuid =
        serde_json::from_value(marker["attempt"].clone()).map_err(|_| unavailable())?;
    let source: Value = sqlx::query_scalar(
        "SELECT jsonb_build_object('inference',i.id,'attempt',a.id,'digest',a.result->'run_file')
         FROM public.llm_inferences i JOIN public.llm_inference_attempts a ON a.inference_id=i.id
         WHERE i.id=$1 AND a.id=$2 AND a.completed_at IS NOT NULL AND i.request ? 'run_file'
           AND a.result->>'run_file'=$3 AND i.authority->>'source_kind'='work'
           AND i.authority->'source_id'=to_jsonb($4::uuid)
           AND i.authority#>'{origin_claim,claim,work_id}'=to_jsonb($4::uuid)",
    )
    .bind(inference)
    .bind(attempt)
    .bind(marker["digest"].as_str().ok_or_else(unavailable)?)
    .bind(work)
    .fetch_optional(db)
    .await?
    .ok_or_else(unavailable)?;
    let mut body = files::read_blob(inference, &marker["body"])
        .await
        .map_err(|_| unavailable())?;
    if body["work"] != json!(work)
        || body["source"] != source
        || body["projection"]["success"] != false
    {
        return Err(unavailable());
    }
    Ok(body["projection"].take())
}

/// Verify all receipt coordinates in one snapshot before opening a blob.
/// A missing match, digest mismatch or cross-Work substitution fails the batch.
async fn committed_sources(
    db: &mut PgConnection,
    references: &[(Uuid, &Value)],
    dispatch: bool,
) -> Result<Vec<(Uuid, Uuid, Uuid, Value)>, sqlx::Error> {
    if references.is_empty() {
        return Ok(Vec::new());
    }
    let mut unique = BTreeMap::new();
    let mut works = Vec::with_capacity(references.len());
    let mut inferences = Vec::<Uuid>::with_capacity(references.len());
    let mut attempts = Vec::<Uuid>::with_capacity(references.len());
    let mut digests = Vec::with_capacity(references.len());
    for &(work, reference) in references {
        if reference.get("body").is_some() || reference.get("unavailable").is_some() {
            return Err(unavailable());
        }
        if let Some(previous) = unique.insert(work, reference) {
            if previous != reference {
                return Err(unavailable());
            }
            continue;
        }
        works.push(work);
        inferences.push(serde_json::from_value(reference["inference"].clone()).map_err(|_| unavailable())?);
        attempts.push(serde_json::from_value(reference["attempt"].clone()).map_err(|_| unavailable())?);
        digests.push(reference["digest"].as_str().ok_or_else(unavailable)?);
    }
    let sources = sqlx::query_as(
        "SELECT r.work_id,i.id,a.id,a.result
         FROM unnest($1::uuid[], $2::uuid[], $3::uuid[], $4::text[])
           AS r(work_id,inference,attempt,digest)
         JOIN public.llm_inferences i ON i.id=r.inference
         JOIN public.llm_inference_attempts a ON a.inference_id=i.id AND a.id=r.attempt
         WHERE i.authority->>'source_kind'='work'
           AND i.authority->'source_id'=to_jsonb(r.work_id)
           AND i.authority#>'{origin_claim,claim,work_id}'=to_jsonb(r.work_id)
           AND CASE WHEN $5 THEN i.request->>'purpose'='agent.dispatch'
               ELSE i.request->>'purpose' IN ('agent.exec','agent.synthesis') END
           AND a.status='completed' AND a.completed_at IS NOT NULL
           AND a.result->>'run_file'=r.digest",
    )
    .bind(&works)
    .bind(&inferences)
    .bind(&attempts)
    .bind(&digests)
    .bind(dispatch)
    .fetch_all(db)
    .await?;
    if sources.len() != works.len() {
        return Err(unavailable());
    }
    Ok(sources)
}

async fn committed(
    db: &mut PgConnection,
    work: Uuid,
    reference: &Value,
    dispatch: bool,
) -> Result<Value, sqlx::Error> {
    let (_, inference, attempt, source) = committed_sources(db, &[(work, reference)], dispatch)
        .await?
        .pop()
        .ok_or_else(unavailable)?;
    hydrate_result(inference, attempt, source)
        .await
        .map_err(|_| unavailable())
}

/// A preview must never silently become the definitive answer.
pub(crate) async fn answer(
    db: &mut PgConnection,
    work: Uuid,
    reference: &Value,
) -> Result<String, sqlx::Error> {
    committed(db, work, reference, false).await?["result"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(unavailable)
}

/// Memory needs the complete ordered tool list and the answer from one
/// receipt, even when the SQL projection omits tools to stay small.
pub(crate) async fn answer_and_tools(
    db: &mut PgConnection,
    work: Uuid,
    reference: &Value,
) -> Result<(String, Value), sqlx::Error> {
    extract_answer_and_tools(committed(db, work, reference, false).await?)
}

#[cfg(test)]
pub(crate) async fn answers_and_tools(
    db: &mut PgConnection,
    references: &[(Uuid, &Value)],
) -> Result<BTreeMap<Uuid, (String, Value)>, sqlx::Error> {
    let mut answers = BTreeMap::new();
    for (work, inference, attempt, source) in committed_sources(db, references, false).await? {
        let result = hydrate_result(inference, attempt, source).await.map_err(|_| unavailable())?;
        answers.insert(work, extract_answer_and_tools(result)?);
    }
    Ok(answers)
}

fn extract_answer_and_tools(mut result: Value) -> Result<(String, Value), sqlx::Error> {
    let Value::String(answer) = result["result"].take() else {
        return Err(unavailable());
    };
    let tools = result["tools_used"].take();
    if !tools
        .as_array()
        .is_some_and(|list| list.iter().all(Value::is_string))
    {
        return Err(unavailable());
    }
    Ok((answer, tools))
}

pub(crate) async fn hydrate(
    db: &mut PgConnection,
    work: Uuid,
    projection: &mut Value,
) -> Result<(), sqlx::Error> {
    if let Some(marker) = projection.get("native_parked") {
        *projection = parked_projection(db, work, marker).await?;
        return Ok(());
    }
    if let Some(marker) = projection.get(FAILURE) {
        *projection = failure_detail(db, work, marker).await?;
        return Ok(());
    }
    let Some(reference) = projection.get(REFERENCE) else {
        return Ok(());
    };
    let dispatch = projection.get("decision_inference").is_some();
    let result = committed(db, work, reference, dispatch).await?;
    expand(work, projection, result, dispatch).await
}

async fn expand(
    work: Uuid,
    projection: &mut Value,
    mut result: Value,
    dispatch: bool,
) -> Result<(), sqlx::Error> {
    let reference = &projection[REFERENCE];
    if let Some(marker) = reference.get("metadata") {
        let inference =
            serde_json::from_value(reference["inference"].clone()).map_err(|_| unavailable())?;
        let mut extra = files::read_blob(inference, marker)
            .await
            .map_err(|_| unavailable())?;
        if extra["work"] != json!(work) || extra["attempt"] != reference["attempt"] {
            return Err(unavailable());
        }
        projection["metadata"] = extra["metadata"].take();
    }
    if dispatch || projection["schema_version"] == "galaris.execution-result/v2" {
        for key in ["prompt", "system_prompt", "messages"] {
            projection[key] = result[key].take();
        }
        if projection.get("tools_used").is_none() {
            projection["tools_used"] = result["tools_used"].take();
        }
    }
    if !dispatch {
        // A plan warning belongs to the parent, outside the provider's raw
        // answer. Restore it when replacing the preview with the full text.
        let mut answer = result["result"].take();
        if projection["schema_version"] == "galaris.execution-result/v1"
            && projection["metadata"]["child_work_ids"].is_array()
            && let Some(warning) = projection["metadata"]["warnings"][0].as_str()
            && let Some(text) = answer.as_str()
        {
            answer = json!(format!("{warning}\n\n{text}"));
        }
        projection["result"] = answer;
        if projection["schema_version"] == "galaris.execution-result/v2" {
            projection["structured_output"] = result["structured_output"].take();
            let Value::Object(overrides) = projection["metadata"].take() else {
                return Err(unavailable());
            };
            result["metadata"]
                .as_object_mut()
                .ok_or_else(unavailable)?
                .extend(overrides);
            projection["metadata"] = result["metadata"].take();
        }
    }
    projection
        .as_object_mut()
        .ok_or_else(unavailable)?
        .remove(REFERENCE);
    Ok(())
}

/// A drained managed actor has produced its evidence, but Work cannot
/// release its inference until the delegated children have settled.
async fn parked_projection(
    db: &mut PgConnection,
    work: Uuid,
    marker: &Value,
) -> Result<Value, sqlx::Error> {
    let run: Uuid = sqlx::query_scalar(
        "SELECT i.id FROM public.work_attempts p
         JOIN public.llm_inferences i ON p.data#>'{agent_run,request_run_id}'=to_jsonb(i.id)
         WHERE p.work_id=$1 AND p.status='WAITING_CHILDREN' AND p.data ? 'native_external'
           AND p.data#>'{native_child_result,native_parked}'=$2
           AND to_jsonb(p.id)=$2->'attempt' AND i.id=($2->>'inference')::uuid
           AND i.authority->>'source_kind'='work' AND i.authority->'source_id'=to_jsonb(p.work_id)
           AND i.request ? 'run_file' AND i.status='paused'",
    )
    .bind(work)
    .bind(marker)
    .fetch_optional(db)
    .await?
    .ok_or_else(unavailable)?;
    let mut body = files::read_blob(run, &marker["body"])
        .await
        .map_err(|_| unavailable())?;
    if body["work"] != json!(work)
        || body["attempt"] != marker["attempt"]
        || body["projection"]["disposition"] != "waiting_for_children"
    {
        return Err(unavailable());
    }
    Ok(body["projection"].take())
}

pub(crate) async fn hydrate_work(
    db: &mut PgConnection,
    id: Uuid,
    work: &mut Value,
) -> Result<(), sqlx::Error> {
    hydrate(db, id, &mut work["dispatch_result"]).await?;
    hydrate(db, id, &mut work["execution_result"]).await
}

/// Read a bounded set of distinct authorized Work projections. Verify the
/// common receipts together, retaining only this operation's source markers.
/// Parked attempts and failure evidence have their own verification rules.
pub(crate) async fn hydrate_works(
    db: &mut PgConnection,
    works: &mut [(Uuid, &mut Value)],
) -> Result<(), sqlx::Error> {
    let mut ids = std::collections::BTreeSet::new();
    if works.iter().any(|(id, _)| !ids.insert(*id)) {
        return Err(unavailable());
    }
    for (field, dispatch) in [("dispatch_result", true), ("execution_result", false)] {
        let mut references = Vec::new();
        for (id, work) in works.iter() {
            let projection = &work[field];
            if projection.get("native_parked").is_none()
                && projection.get(FAILURE).is_none()
                && projection.get("decision_inference").is_some() == dispatch
                && let Some(reference) = projection.get(REFERENCE)
            {
                references.push((*id, reference));
            }
        }
        let mut proofs = BTreeMap::new();
        for (work, inference, attempt, source) in committed_sources(db, &references, dispatch).await? {
            proofs.insert(work, (inference, attempt, source));
        }
        for (id, work) in works.iter_mut() {
            let projection = &mut work[field];
            if let Some((inference, attempt, source)) = proofs.remove(id) {
                let result = hydrate_result(inference, attempt, source)
                    .await
                    .map_err(|_| unavailable())?;
                expand(*id, projection, result, dispatch).await?;
            } else {
                hydrate(db, *id, projection).await?;
            }
        }
    }
    Ok(())
}
