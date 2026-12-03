//! Close one positively confirmed historical terminal without acquiring a new
//! attempt or submitting inference. Everything outside the closed cohort
//! remains historical work. The only effects supported are exact local
//! Task and whole-Document reads with live authority.

use std::future::Future;
use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use serde_json::{Value, json};

use crate::{scheduler_outcome, standalone_execution::RequesterPolicy};

type Tx<'a> = Transaction<'a, Postgres>;

/// Root composition supplies current native account authority. Neither this
/// check nor the Task owner lookup invokes the old tool.
pub trait ReadPolicy: RequesterPolicy {
    fn lock_task_get_account(tx: &mut Tx<'_>, agent: i32)
        -> impl Future<Output = Result<Option<(i32, i32)>, Error>>;
    fn lock_file_read_account(tx: &mut Tx<'_>, agent: i32)
        -> impl Future<Output = Result<Option<(i32, i32)>, Error>>;
}

#[derive(Clone, Copy)]
enum SavedRead { Task, Document }

impl SavedRead {
    fn tool(self) -> &'static str {
        match self { Self::Task => "task_get", Self::Document => "file_read" }
    }

    fn uri_prefix(self) -> &'static str {
        match self { Self::Task => "galaris://task/", Self::Document => "document://" }
    }
}

// Eligibility for discovery only. It never authenticates the saved result.
pub(super) const CANDIDATE: &str = "
    t.status = 'EXEC' AND t.deleted_at IS NULL AND NOT t.paused AND NOT t.cancel_requested
    AND t.lease_token IS NOT NULL AND t.lease_expires_at <= clock_timestamp()
    AND t.attempt_count = 1 AND t.parent_id IS NULL AND t.source_task_id IS NULL
    AND t.data#>>'{_agent_run_checkpoint,driver_code}' = 'internal'
    AND (
        t.data#>>'{_agent_run_checkpoint,status}' = 'completed'
          AND t.data#>'{_agent_run_checkpoint,data,version}' = '5'::jsonb
          AND (t.data#>'{_agent_run_checkpoint,data,effects}' = '[]'::jsonb
                 AND t.data#>'{_agent_run_checkpoint,data,message_history}' = '[]'::jsonb
               OR t.data#>>'{_agent_run_checkpoint,data,effects,0,tool_name}' IN ('task_get','file_read'))
        OR t.data#>>'{_agent_run_checkpoint,status}' IN ('running','interrupted')
          AND t.data#>'{_agent_run_checkpoint,data,version}' = '4'::jsonb
          AND t.data#>>'{_agent_run_checkpoint,data,effects,0,tool_name}' = 'task_get'
    )";

const LOCKED: &str = "
    SELECT t.lease_token::text AS lease, t.agent_id, t.objective,
           a.id::text AS attempt, a.data->'agent_run' AS trace, a.data->'scope_preflights' AS preflights,
           t.data->'execution_scope' AS scope, t.data->'working_set' AS working_set,
           saved.checkpoint, encode(sha256(convert_to(t.objective,'UTF8')), 'hex') AS fingerprint
      FROM public.tasks t
      JOIN public.agents agent ON agent.id=t.agent_id AND agent.user_id=t.requester_user_id
      JOIN public.users u ON u.id=t.requester_user_id
      JOIN public.task_attempts a ON a.task_id=t.id AND a.lease_token=t.lease_token
      CROSS JOIN LATERAL (SELECT t.data->'_agent_run_checkpoint' AS checkpoint) saved
     WHERE t.id=$1::text::uuid AND t.requester_user_id=$2 AND ";

const AUTHORITY: &str = "
       AND t.ai AND t.created_by=$2 AND t.cost=0.0 AND t.objective_media_type='text/html'
       AND t.objective IS NOT NULL
       AND t.goal_id IS NULL AND t.topic_id IS NULL AND t.requester_agent_id IS NULL
       AND t.messenger_connection_id IS NULL AND t.messenger_message_id IS NULL
       AND t.message_platform IS NULL AND t.message_group_id IS NULL AND t.contact_memory_item_id IS NULL
       AND t.plan IS NULL AND nullif(btrim(t.feedback),'') IS NULL
       AND (t.messages IS NULL OR t.messages IN ('null'::jsonb,'[]'::jsonb))
       AND NOT EXISTS (SELECT FROM public.tasks child WHERE child.deleted_at IS NULL
                        AND (child.parent_id=t.id OR child.source_task_id=t.id))
       AND (saved.checkpoint#>'{data,version}' = '5'::jsonb
                 AND t.data#>'{execution_scope,grants}' = '[]'::jsonb
                 AND t.data#>>'{execution_scope,source_task_id}' = t.id::text
                 AND t.data#>>'{execution_scope,delivery_owner_task_id}' = t.id::text
            OR saved.checkpoint#>'{data,version}' = '4'::jsonb
                 AND NOT (t.data ?| ARRAY['execution_scope','working_set']) AND NOT (a.data ? 'scope_preflights')
                 AND a.data#>>'{agent_run,execution_strategy}' = 'direct')
       AND (t.data - ARRAY['_agent_run_checkpoint','_agent_run_identity','_original_demand',
                           '_startup_timing','execution_scope','language','working_set']) = '{}'::jsonb
       AND (NOT (t.data ? 'working_set')
            OR saved.checkpoint#>>'{data,effects,0,tool_name}' = 'file_read')
       AND u.is_active AND NOT u.invitation_pending AND agent.deleted_at IS NULL
       AND agent.agent_driver='internal' AND agent.task_harness_id IS NULL
       AND a.worker_id=t.lease_owner AND length(a.worker_id)>0 AND a.worker_id<>'standalone-task/v1'
       AND a.phase='EXEC' AND a.status='CLAIMED' AND a.finished_at IS NULL AND a.attempt_number=1
       AND a.cost=0.0 AND a.data->'base_cost'='0'::jsonb
       AND NOT EXISTS (SELECT FROM public.task_attempts sibling WHERE sibling.task_id=t.id AND sibling.id<>a.id)
       AND (a.data - ARRAY['base_cost','claimed_at','priority','agent_run','agent_events',
                           'agent_checkpoint','runtime_activity','scope_preflights']) = '{}'::jsonb
       AND (saved.checkpoint#>'{data,effects}' <> '[]'::jsonb OR NOT (a.data ? 'scope_preflights'))
       AND a.data->'agent_run'=t.data->'_agent_run_identity'
       AND a.data#>>'{agent_run,schema_version}'='galaris.agent-run-identity/v1'
       AND a.data#>>'{agent_run,task_id}'=t.id::text AND a.data#>>'{agent_run,attempt_id}'=a.id::text
       AND a.data#>>'{agent_run,driver_code}'='internal' AND NOT ((a.data->'agent_run') ? 'task_admission')
       AND a.data#>>'{agent_run,request_run_id}' ~ '^[a-f0-9]{8}-([a-f0-9]{4}-){3}[a-f0-9]{12}$'
       AND saved.checkpoint=a.data->'agent_checkpoint'
       AND saved.checkpoint->'result'=t.execution_result
       AND saved.checkpoint#>'{data,resume_safe}'='true'::jsonb
       AND (saved.checkpoint#>'{data,waiting_for_children}'='false'::jsonb
            OR saved.checkpoint#>'{data,version}' = '4'::jsonb
                AND NOT ((saved.checkpoint->'data') ? 'waiting_for_children'))
       AND NOT ((saved.checkpoint->'data') ?| ARRAY['legacy_completed_exchange','amendment_resume'])
       AND octet_length(saved.checkpoint::text) <= 2097152
     FOR NO KEY UPDATE OF t, a
     FOR SHARE OF agent, u";

fn terminal_result(result: &Value, read: Option<SavedRead>, v4_without_preview: bool) -> bool {
    let Some(text) = result["result"].as_str().filter(|text| !text.trim().is_empty()) else {
        return false;
    };
    let message = match (read, result["messages"].as_array().map(Vec::as_slice)) {
        (None, Some([message])) | (Some(_), Some([_, message])) => message,
        (Some(SavedRead::Task), Some([message])) if v4_without_preview => message,
        _ => return false,
    };
    result["schema_version"] == "galaris.execution-result/v1"
        && result["success"] == true && result["disposition"] == "completed"
        && result["failure"].is_null() && result["structured_output"].is_null()
        && result["authorization_requests"].as_array().is_some_and(Vec::is_empty)
        && result["tools_used"] == read.map_or_else(|| json!([]), |read| json!([read.tool()]))
        // The historical final reconciliation keeps precisely one answer
        // block unless there is narration or another semantic trace.
        && message["type"] == "text" && message["content"] == text && message["success"] == true
        && message["tool_name"].is_null() && message["tool_arguments"].is_null()
        && message["tool_result"].is_null() && message["tool_call_external_id"].is_null()
        && result["cost"].as_f64().is_some_and(|cost| cost.is_finite() && cost >= 0.0)
        && result["usage"]["requests"].as_u64() == Some(1 + u64::from(read.is_some()))
        && result["usage"]["tool_calls"].as_u64() == Some(u64::from(read.is_some()))
}

fn canonical_uuid(value: &str) -> bool {
    value.len() == 36 && value.bytes().enumerate().all(|(index, byte)| {
        if matches!(index, 8 | 13 | 18 | 23) { byte == b'-' }
        else { byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte) }
    })
}

fn stored_preflight(preflights: Option<Value>, scope: &Value, operation: &str, uri: &str, tool: &str) -> bool {
    let Some(value) = preflights else { return false };
    let Some(entries) = value.as_array() else { return false };
    // The local MCP wrapper rechecked the same action before dispatch. It
    // retained the scope revision and operation ID, not another tool ACK.
    scope["schema_version"] == "galaris.execution-scope/v1"
        && scope["revision"].as_u64().is_some_and(|revision| revision > 0)
        && entries.len() == 2 && entries.iter().all(|entry| {
            entry["schema_version"] == "galaris.scope-preflight/v1" && entry["operation_id"] == operation
                && entry["scope_revision"] == scope["revision"] && entry["tool_name"] == tool
                && matches!(entry["decision"].as_str(), Some("allow" | "allow_and_record"))
                && (entry["targets"] == json!([]) || entry["targets"] == json!([uri]))
        })
}

fn matches_document_preview(content: &Value, raw: &Value) -> bool {
    use galaris_i18n::{Language, render_prompt, t};
    let Some(raw) = raw.as_str() else { return false };
    [Language::English, Language::French].into_iter().any(|language| {
        let canonical = render_prompt(
            t("agent_runtime.tool_called_with_result", language, Language::English), &[],
            &[("tool_name", Some("file_read")), ("result", Some(raw))],
        );
        content.as_str() == Some(canonical.as_str())
    })
}

fn matches_document_working_set(
    working_set: Option<Value>, task: &str, target: &str, uri: &str, revision: i32,
) -> bool {
    let Some(working_set) = working_set else { return false; };
    let Some(updated_at) = working_set["resources"][0]["updated_at"].as_str() else { return false; };
    // The historical Services hook records one reference to the offline-viewable
    // revision, without producing or delivering it. The timestamp is local
    // metadata, not proof of when the read occurred.
    chrono::NaiveDateTime::parse_from_str(updated_at, "%Y-%m-%dT%H:%M:%S%.f").is_ok()
        && working_set == json!({
            "schema_version": "galaris.working-set/v1", "version": 1,
            "resources": [{
                "resource_type": "memory_document", "role": format!("referenced_document:{}", &target[..8]),
                "reference": uri, "label": target, "revision": revision, "state": "active",
                "producer_task_id": task, "metadata": {"runtime": "internal", "last_operation": "file_read"},
                "updated_at": updated_at,
            }],
        })
}

async fn permit_saved_read<P: ReadPolicy>(
    tx: &mut Tx<'_>, task: &str, requester: i32, agent: i32, row: &galaris_database::PgRow,
    checkpoint: &Value, proof: &Value, kind: SavedRead,
) -> Result<Option<Value>, Error> {
    let read = &proof["task_read"];
    let Some(target) = read["saved_id"].as_str().filter(|target| canonical_uuid(target)) else {
        return Ok(None);
    };
    let Some(operation) = read["operation_id"].as_str().filter(|id| canonical_uuid(id)) else { return Ok(None) };
    let uri = format!("{}{target}", kind.uri_prefix());
    let result = &checkpoint["result"];
    let tool = &result["messages"][0];
    if read["saved_uri"] != uri
        || tool["type"] != "tool" || tool["tool_name"] != kind.tool() || tool["success"] != true
        || tool["stream_mode"] != "snapshot"
        || tool["tool_arguments"] != read["arguments"] || tool["tool_result"] != read["trace_result"]
        || tool["tool_call_external_id"] != checkpoint["data"]["effects"][0]["tool_call_id"]
        || tool["content"].as_str().is_none_or(|preview| preview.is_empty() || preview.chars().count() > 550)
        || !stored_preflight(row.try_get("preflights")?, &row.try_get("scope")?, operation, &uri, kind.tool())
    { return Ok(None); }
    let (service, connection) = match kind {
        SavedRead::Task => {
            let Some(account) = lock_saved_task::<P>(tx, task, requester, agent, target, &uri, read).await?
            else { return Ok(None) };
            account
        }
        SavedRead::Document => {
            if read["arguments"]["uri"] != uri || !matches_document_preview(&tool["content"], &read["trace_preview"]) {
                return Ok(None);
            }
            let Some(revision) = read["document_revision"].as_i64().and_then(|revision| i32::try_from(revision).ok()) else {
                return Ok(None);
            };
            if !matches_document_working_set(row.try_get("working_set")?, task, target, &uri, revision) {
                return Ok(None);
            }
            let Some(digest) = read["content_sha256"].as_str() else { return Ok(None); };
            let Some(account) = P::lock_file_read_account(tx, agent).await? else { return Ok(None) };
            if !galaris_document::task_read_receipts::reauthorize_locked_whole(tx, agent, target, revision, digest).await? {
                return Ok(None);
            }
            account
        }
    };
    let mut receipt = json!({
        "operation_id": operation, "tool_call_id": read["tool_call_id"],
        "saved_id": target, "saved_uri": uri,
        "first_call_id": read["first_call_id"], "first_provider_response_id": read["first_provider_response_id"],
        "live_service_id": service, "live_connection_id": connection,
    });
    if matches!(kind, SavedRead::Document) {
        receipt["document_revision"] = read["document_revision"].clone();
        receipt["content_sha256"] = read["content_sha256"].clone();
    }
    Ok(Some(receipt))
}

async fn lock_saved_task<P: ReadPolicy>(
    tx: &mut Tx<'_>, task: &str, requester: i32, agent: i32, target: &str, uri: &str, read: &Value,
) -> Result<Option<(i32, i32)>, Error> {
    if target == task || read["arguments"] != json!({"task_id":uri}) { return Ok(None); }
    let Some(account) = P::lock_task_get_account(tx, agent).await? else { return Ok(None) };
    // Reauthorize the exact resource without reading any mutable payload. A
    // second source Task could hold this target, so never wait for its lock.
    if query_scalar::<_, bool>(
        "SELECT true FROM public.tasks WHERE id=$1::text::uuid AND agent_id=$2
          AND requester_user_id=$3 AND deleted_at IS NULL FOR SHARE SKIP LOCKED",
    ).bind(target).bind(agent).bind(requester).fetch_optional(&mut **tx).await? != Some(true)
    { return Ok(None); }
    Ok(Some(account))
}

fn project_v4_result(partial: &Value, proof: &Value) -> Option<Value> {
    let read = &proof["task_read"];
    let mut result = proof["result"].clone();
    let answer = result["result"].as_str()?;
    // This profile delivers proven plain text, not an echoed legacy context
    // header that the old host would have removed before publication.
    let leading = answer.trim_start();
    if leading.starts_with('[') || leading.starts_with("<galaris_")
        || partial["schema_version"] != "galaris.execution-result/v1"
        || partial["success"] != true || !partial["failure"].is_null() || !partial["structured_output"].is_null()
        || !partial["authorization_requests"].is_null()
        || !partial["disposition"].is_null()
        || !answer.starts_with(partial["result"].as_str()?)
        || (partial["tools_used"] != json!([]) && partial["tools_used"] != json!(["task_get"]))
    { return None; }
    let tool = match partial["messages"].as_array()?.as_slice() {
        [] => None,
        [tool] if tool["type"] == "tool" && tool["tool_name"] == "task_get" && tool["success"] == true
            && tool["stream_mode"] == "snapshot" && tool["tool_arguments"] == read["arguments"]
            && tool["tool_call_external_id"] == read["tool_call_id"] && tool["tool_result"] == read["trace_result"]
            && tool["content"].as_str().is_some_and(|text| !text.is_empty() && text.chars().count() <= 550) => Some(tool),
        _ => return None,
    };
    let [message] = result["messages"].as_array()?.as_slice() else { return None };
    let message = message.clone();
    result["messages"] = match tool { Some(tool) => json!([tool, message]), None => json!([message]) };
    result["tools_used"] = json!(["task_get"]);
    result["schema_version"] = json!("galaris.execution-result/v1");
    result["disposition"] = json!("completed");
    result["authorization_requests"] = json!([]);
    result["failure"] = Value::Null;
    result["metadata"] = json!({"llm_call_id":proof["call_id"], "inference_backend":"rust_legacy_recovery"});
    // Validate the final shape with the same terminal-result checks as v5.
    // v4 can lack a public tool preview even when its private receipt is complete.
    terminal_result(&result, Some(SavedRead::Task), true).then_some(result)
}

async fn settle_v4<P: ReadPolicy>(
    tx: &mut Tx<'_>, task: &str, attempt: &str, lease: &str, requester: i32, agent: i32,
    checkpoint: &Value, proof: Value, fingerprint: &str,
) -> Result<bool, Error> {
    let read = &proof["task_read"];
    let Some(target) = read["saved_id"].as_str().filter(|id| canonical_uuid(id)) else { return Ok(false); };
    let uri = format!("galaris://task/{target}");
    if read["saved_uri"] != uri || proof["source_attempt_id"] != attempt { return Ok(false); }
    let partial = &checkpoint["result"];
    let Some(result) = project_v4_result(partial, &proof) else { return Ok(false); };
    let Some((service, connection)) = lock_saved_task::<P>(tx, task, requester, agent, target, &uri, read).await?
    else { return Ok(false); };
    let receipt = json!({
        "schema_version":"galaris.standalone-legacy-terminal/v1", "checkpoint_version":4,
        "run_id":checkpoint["request_run_id"], "call_id":proof["call_id"], "inference_id":proof["inference_id"],
        "inference_attempt_id":proof["inference_attempt_id"], "source_attempt_id":proof["source_attempt_id"],
        "provider_response_id":proof["provider_response_id"], "objective_fingerprint":fingerprint,
        "task_read": {
            "operation_id": read["operation_id"], "tool_call_id": read["tool_call_id"], "saved_id": target, "saved_uri": uri,
            "first_call_id":read["first_call_id"], "first_provider_response_id":read["first_provider_response_id"],
            "live_service_id":service, "live_connection_id":connection,
        },
    });
    scheduler_outcome::finish_legacy_terminal(tx, task, attempt, lease, requester,
        scheduler_outcome::LegacyTerminal { saved_result: partial, recovered_result: Some(result), receipt }).await
}

/// Read, authorize, and settle an already terminal legacy Task with the old
/// expired lease locked throughout. No lease is renewed and no attempt is
/// created. A denial does not consume any state or debit any amount.
pub async fn apply<P: ReadPolicy>(tx: &mut Tx<'_>, task: &str) -> Result<bool, Error> {
    let preliminary = format!("SELECT t.requester_user_id FROM public.tasks t WHERE t.id=$1::text::uuid AND {CANDIDATE}");
    let requester: Option<i32> = query_scalar(&preliminary).bind(task).fetch_optional(&mut **tx).await?.flatten();
    let Some(requester) = requester else { return Ok(false) };
    if !P::allow(tx, requester).await? { return Ok(false) }
    let sql = format!("{LOCKED}{CANDIDATE}{AUTHORITY}");
    let row = query(&sql).bind(task).bind(requester).fetch_optional(&mut **tx).await?;
    let Some(row) = row else { return Ok(false) };
    let lease: &str = row.try_get("lease")?;
    let attempt: &str = row.try_get("attempt")?;
    let objective: &str = row.try_get("objective")?;
    let fingerprint: &str = row.try_get("fingerprint")?;
    let trace: Value = row.try_get("trace")?;
    let checkpoint: Value = row.try_get("checkpoint")?;
    let agent: i32 = row.try_get("agent_id")?;
    let read = match checkpoint["data"]["effects"][0]["tool_name"].as_str() {
        Some("task_get") => Some(SavedRead::Task),
        Some("file_read") => Some(SavedRead::Document),
        _ => None,
    };
    let run = trace["request_run_id"].as_str().unwrap_or_default();
    let Some(model_id) = trace["model_id"].as_i64().and_then(|id| i32::try_from(id).ok()).filter(|id| *id > 0) else {
        return Ok(false);
    };
    let Some(model_code) = trace["model_code"].as_str().filter(|code| !code.is_empty()) else { return Ok(false) };
    // Historical fingerprinting hashes the UTF-8 objective after strip.
    // Restrict to actual HTML without outer text/whitespace, so bytes agree.
    if objective.len()>64_000 || !objective.starts_with('<') || !objective.ends_with('>')
        || trace["objective_fingerprint"] != fingerprint
        || checkpoint["data"]["objective_fingerprint"] != fingerprint
        || checkpoint["request_run_id"] != run
    { return Ok(false) }
    if checkpoint["data"]["version"] == 4 {
        let Some(proof) = galaris_llm::read_legacy_expired_v4_task_get(tx, task, attempt, run, agent, model_id, model_code).await?
        else { return Ok(false); };
        return settle_v4::<P>(tx, task, attempt, lease, requester, agent, &checkpoint, proof, fingerprint).await;
    }
    if read.is_none() && !galaris_checkpoint::read_task_history(checkpoint.clone(), run).is_ok_and(|history| history.is_empty())
        || !terminal_result(&checkpoint["result"], read, false)
    { return Ok(false); }
    let proof = match read {
        Some(SavedRead::Task) => galaris_llm::read_legacy_terminal_task_get(tx, task, attempt, run, agent, model_id, model_code).await?,
        Some(SavedRead::Document) => galaris_llm::read_legacy_terminal_document(tx, task, attempt, run, agent, model_id, model_code).await?,
        None => galaris_llm::read_legacy_terminal_plain(tx, task, attempt, run, agent, model_id, model_code).await?,
    };
    let Some(proof) = proof else { return Ok(false) };
    let result = &checkpoint["result"];
    if result["result"] != proof["result"]["result"]
        || proof["source_attempt_id"] != attempt
        || (!result["metadata"]["llm_call_id"].is_null() && result["metadata"]["llm_call_id"] != proof["call_id"])
    { return Ok(false) }
    let mut receipt = json!({
        "schema_version": "galaris.standalone-legacy-terminal/v1",
        "run_id": run,
        "call_id": proof["call_id"],
        "inference_id": proof["inference_id"],
        "provider_response_id": proof["provider_response_id"],
        "objective_fingerprint": fingerprint,
    });
    if let Some(kind) = read {
        let Some(first) = proof["task_read"]["first_cost"].as_f64().filter(|n| n.is_finite() && *n >= 0.0) else {
            return Ok(false);
        };
        let Some(last) = proof["result"]["cost"].as_f64().filter(|n| n.is_finite() && *n >= 0.0) else {
            return Ok(false);
        };
        if result["cost"].as_f64() != Some(first + last) { return Ok(false); }
        let Some(read_receipt) = permit_saved_read::<P>(tx, task, requester, agent, &row, &checkpoint, &proof, kind).await? else {
            return Ok(false);
        };
        receipt["task_read"] = read_receipt;
    } else if result["cost"] != proof["result"]["cost"] {
        return Ok(false);
    }
    scheduler_outcome::finish_legacy_terminal(tx, task, attempt, lease, requester,
        scheduler_outcome::LegacyTerminal { saved_result: result, recovered_result: None, receipt }).await
}
