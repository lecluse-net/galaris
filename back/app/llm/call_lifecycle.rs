//! Short, committed transactions on the physical LLM call and its permit.

use std::future::Future;
use std::io::{BufRead, Read, Write};

use galaris_database::{Acquire, Connection, Postgres, Settings, Transaction, query, query_scalar};
use galaris_runtime_protocol::failure_journal::{FailureReceipt, PreparedFailure, PreparedTrace};
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Map, Value, json};

type Tx<'a> = Transaction<'a, Postgres>;
type Result<T> = std::result::Result<T, String>;
const EVIDENCE: &str = "_galaris_cost";

/// Incident's SQL writer is supplied by the backend composition root.
pub trait FailureWriter {
    fn record<'a>(
        tx: &'a mut Transaction<'_, Postgres>,
        settings: &'a Settings,
        prepared: PreparedFailure,
        merge: &'a mut dyn FnMut(String) -> Result<Option<PreparedTrace>>,
    ) -> impl Future<Output = Result<FailureReceipt>> + 'a;
}

#[derive(Default)]
struct Settlement {
    state: Option<String>,
    incident: Option<FailureReceipt>,
    incident_warning: Option<String>,
}

#[derive(Deserialize)]
struct Start {
    database: Settings,
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
enum Request {
    Receipt {
        call_id: String,
        request_id: String,
    },
    Progress {
        call_id: String,
        size: usize,
    },
    Finalize {
        call_id: String,
        size: usize,
        status: String,
        preserve_completed: bool,
        has_usage: bool,
    },
}

#[derive(Deserialize)]
pub(crate) struct Trace {
    pub response_text: String,
    pub reasoning: String,
    pub tool_calls: Vec<Map<String, Value>>,
    pub finish_reason: Option<String>,
    pub upstream_request_id: Option<String>,
    pub first_token_at: Option<String>,
    pub raw_response: Option<String>,
    pub error: Option<String>,
    pub effective_model: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct Candidate {
    pub usage: Map<String, Value>,
    pub counters: Map<String, Value>,
    pub inference_cost: f64,
    pub estimated: bool,
}

const LOCKED: &str = "
SELECT to_jsonb(locked)::text FROM (
    SELECT status, deleted_at, provider_code, is_subscription, cost, inference_cost, cost_estimated, usage,
           response_text, reasoning, tool_calls, started_at, updated_at
      FROM public.llm_calls WHERE id = $1::text::uuid FOR UPDATE
) locked";

const PROGRESS_COLUMNS: &str = "
    id, status, purpose, task_id, agent_id, agent_run_id, conversation_round_id, correlation_ref,
    process_run_id, response_text, reasoning, tool_calls, updated_at, usage, is_subscription,
    first_token_at, duration, completed_at, cost, inference_cost, cost_estimated, finish_reason,
    upstream_request_id, input_tokens, output_tokens, total_tokens, cache_read_tokens, cache_write_tokens,
    reasoning_tokens";

const MUTATION: &str = "
UPDATE public.llm_calls call
   SET (status, effective_model, response_text, reasoning, raw_response, tool_calls, finish_reason,
        upstream_request_id, error, first_token_at, completed_at, updated_at, usage, cost, inference_cost,
        cost_estimated, input_tokens, output_tokens, total_tokens, cache_read_tokens, cache_write_tokens,
        reasoning_tokens) = (
        SELECT merged.status, merged.effective_model, merged.response_text, merged.reasoning,
               merged.raw_response, merged.tool_calls, merged.finish_reason, merged.upstream_request_id,
               merged.error, merged.first_token_at, merged.completed_at, merged.updated_at,
               merged.usage, merged.cost, merged.inference_cost, merged.cost_estimated,
               merged.input_tokens, merged.output_tokens, merged.total_tokens, merged.cache_read_tokens,
               merged.cache_write_tokens, merged.reasoning_tokens
          FROM jsonb_populate_record(call, $2::text::jsonb) merged
   ), duration = CASE WHEN $3::bool
         THEN greatest(0, extract(epoch FROM ($4::text::timestamptz - call.started_at)))
         ELSE call.duration END
 WHERE id = $1::text::uuid";

fn object(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.is_empty())
}

fn had_known_cost(previous: &Value) -> bool {
    let Some(inference_cost) = previous["inference_cost"]
        .as_f64()
        .filter(|value| value.is_finite() && *value >= 0.0)
    else {
        return false;
    };
    let evidence = &previous["usage"][EVIDENCE];
    if evidence["version"] == "llm-cost/v1" {
        return evidence["source"] == "provider" || evidence["source"] == "pricing";
    }
    if inference_cost == 0.0
        && previous["is_subscription"] != true
        && previous["cost"]
            .as_f64()
            .is_some_and(|cost| cost.is_finite() && cost > 0.0)
    {
        return false;
    }
    previous["cost_estimated"] == false || inference_cost != 0.0
}

fn apply_cost(
    previous: &Value,
    mut candidate: Candidate,
    terminal: bool,
    patch: &mut Map<String, Value>,
) -> bool {
    let mut previous_usage = object(&previous["usage"]);
    let previous_evidence = previous_usage.get(EVIDENCE);
    let was_reported = previous_evidence.is_some_and(|evidence| evidence["source"] == "provider");
    let source = candidate
        .usage
        .get(EVIDENCE)
        .and_then(|e| e["source"].as_str());
    if terminal
        && (was_reported
            || (candidate.estimated && (source != Some("pricing") || had_known_cost(previous))))
    {
        return false;
    }
    if was_reported && candidate.estimated {
        candidate
            .usage
            .insert(EVIDENCE.into(), previous_evidence.unwrap().clone());
    } else {
        patch.insert("inference_cost".into(), json!(candidate.inference_cost));
        patch.insert(
            "cost".into(),
            json!(if previous["is_subscription"] == true {
                0.0
            } else {
                candidate.inference_cost
            }),
        );
        patch.insert("cost_estimated".into(), json!(candidate.estimated));
    }
    if previous_usage
        .get("trace_retention")
        .is_some_and(|value| value == "expired")
    {
        candidate
            .usage
            .insert("trace_retention".into(), json!("expired"));
    }
    if !terminal || candidate.estimated {
        patch.append(&mut candidate.counters);
    }
    if terminal {
        if let Some(evidence) = candidate.usage.remove(EVIDENCE) {
            previous_usage.insert(EVIDENCE.into(), evidence);
        }
        patch.insert("usage".into(), Value::Object(previous_usage));
    } else {
        patch.insert("usage".into(), Value::Object(candidate.usage));
    }
    true
}

fn tool_key(tool: &Value) -> String {
    match &tool["id"] {
        Value::Null | Value::Bool(false) => String::new(),
        Value::String(value) => value.clone(),
        value => value.to_string(),
    }
}

fn merge_tools(previous: &Value, current: Vec<Map<String, Value>>, started: &Value) -> Value {
    use std::collections::HashMap;
    let previous: HashMap<_, _> = previous
        .as_array()
        .into_iter()
        .flatten()
        .map(|tool| (tool_key(tool), tool))
        .collect();
    Value::Array(
        current
            .into_iter()
            .map(|tool| {
                let mut tool = Value::Object(tool);
                let old = previous.get(&tool_key(&tool));
                tool["started_at"] = old.map(|old| &old["started_at"]).unwrap_or(started).clone();
                if let Some(old) = old {
                    if let Some(result) = old.get("result") {
                        tool["result"] = result.clone();
                        tool["status"] = old
                            .get("status")
                            .cloned()
                            .unwrap_or_else(|| json!("completed"));
                        tool["completed_at"] = old["completed_at"].clone();
                    }
                }
                tool
            })
            .collect(),
    )
}

fn body<T: for<'a> Deserialize<'a>>(input: &mut impl BufRead, size: usize) -> Result<T> {
    let mut raw = Vec::new();
    Read::take(input, size as u64)
        .read_to_end(&mut raw)
        .map_err(|_| "could not read call attachment".to_owned())?;
    if raw.len() != size {
        return Err("truncated call attachment".into());
    }
    serde_json::from_slice(&raw).map_err(|_| "invalid call attachment".into())
}

fn accounting(
    input: &mut impl BufRead,
    output: &mut impl Write,
    previous: &Value,
) -> Result<Candidate> {
    #[derive(Deserialize)]
    struct Attachment {
        size: usize,
    }
    send(
        output,
        json!({"kind": "accounting", "provider_code": previous["provider_code"]}),
    )?;
    let frame: Attachment =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid accounting frame")?;
    body(input, frame.size)
}

fn failure_exchange<T: for<'a> Deserialize<'a>>(
    input: &mut impl BufRead,
    output: &mut impl Write,
    kind: &str,
    payload: &str,
) -> Result<Option<T>> {
    #[derive(Deserialize)]
    struct Attachment {
        size: usize,
    }
    send(output, json!({"kind": kind, "size": payload.len()}))?;
    output
        .write_all(payload.as_bytes())
        .and_then(|()| output.flush())
        .map_err(|_| "could not send incident preparation evidence")?;
    let frame: Attachment =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid incident frame")?;
    body(input, frame.size)
}

enum Evidence<'a, I, O> {
    Framed(&'a mut I, &'a mut O),
    Native(Option<Candidate>),
}

impl<I: BufRead, O: Write> Evidence<'_, I, O> {
    fn accounting(&mut self, previous: &Value) -> Result<Candidate> {
        match self {
            Self::Framed(input, output) => accounting(input, output, previous),
            Self::Native(candidate) => candidate.take().ok_or("missing native accounting".into()),
        }
    }
}

async fn settle_state(
    tx: &mut Tx<'_>,
    settings: &Settings,
    evidence: &mut Evidence<'_, impl BufRead, impl Write>,
    id: String,
    trace: Trace,
    finalizing: Option<(String, bool, bool)>,
) -> Result<(Settlement, bool)> {
    let database = |error| settings.diagnostic(&error);
    let previous: Option<String> = query_scalar(LOCKED)
        .bind(&id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(database)?;
    if finalizing.is_some() {
        // A reconciler and a finalizer both lock the call before touching its permit.
        crate::provider_permits::release(tx, &id)
            .await
            .map_err(database)?;
    }
    let Some(previous) = previous else {
        return Ok((Settlement::default(), false));
    };
    let previous: Value =
        serde_json::from_str(&previous).map_err(|_| "invalid stored call state")?;
    let terminal = previous["status"] != "running";
    let mut patch = Map::new();
    let progress = finalizing.is_none();
    let mut capture_failure = false;
    if let Some((status, preserve_completed, has_usage)) = &finalizing {
        if *preserve_completed && previous["status"] == "completed" && status != "completed" {
            return Ok((Settlement::default(), false));
        }
        if terminal && !has_usage {
            return Ok((Settlement::default(), false));
        }
        if *has_usage
            && !apply_cost(
                &previous,
                evidence.accounting(&previous)?,
                terminal,
                &mut patch,
            )
        {
            return Ok((Settlement::default(), false));
        }
        capture_failure =
            !terminal && !matches!(status.as_str(), "running" | "completed" | "cancelled");
    } else {
        if terminal || !previous["deleted_at"].is_null() {
            return Ok((Settlement::default(), false));
        }
        apply_cost(
            &previous,
            evidence.accounting(&previous)?,
            false,
            &mut patch,
        );
    }

    let now: String = query_scalar("SELECT to_jsonb(clock_timestamp())::text")
        .fetch_one(&mut **tx)
        .await
        .map_err(database)?;
    let now: Value = serde_json::from_str(&now).map_err(|_| "invalid storage timestamp")?;
    patch.insert("updated_at".into(), now.clone());
    if !terminal {
        if progress || !trace.response_text.is_empty() || previous["response_text"] == "" {
            patch.insert("response_text".into(), json!(trace.response_text));
        }
        if progress || !trace.reasoning.is_empty() || previous["reasoning"] == "" {
            patch.insert("reasoning".into(), json!(trace.reasoning));
        }
        if progress || !trace.tool_calls.is_empty() {
            let started = if progress {
                &now
            } else {
                &previous["started_at"]
            };
            patch.insert(
                "tool_calls".into(),
                merge_tools(&previous["tool_calls"], trace.tool_calls, started),
            );
        }
        if progress
            || trace
                .finish_reason
                .as_ref()
                .is_some_and(|reason| !reason.is_empty())
        {
            patch.insert("finish_reason".into(), json!(trace.finish_reason));
        }
        if let Some(upstream) = non_empty(trace.upstream_request_id) {
            patch.insert("upstream_request_id".into(), json!(upstream));
        }
        if let Some(first) = trace.first_token_at {
            patch.insert("first_token_at".into(), json!(first));
        }
        if let Some((status, _, _)) = finalizing {
            patch.insert("status".into(), json!(status));
            patch.insert("completed_at".into(), now.clone());
            patch.insert("error".into(), json!(trace.error));
            if let Some(raw) = trace.raw_response {
                patch.insert("raw_response".into(), json!(raw));
            }
            if let Some(model) = trace.effective_model {
                patch.insert("effective_model".into(), json!(model));
            }
        }
    }
    let statement = if progress {
        format!(
            "WITH changed AS ({MUTATION} RETURNING {PROGRESS_COLUMNS}) SELECT to_jsonb(changed)::text FROM changed"
        )
    } else {
        format!("{MUTATION} RETURNING to_jsonb(call)::text")
    };
    let after: String = query_scalar(&statement)
        .bind(id)
        .bind(Value::Object(patch).to_string())
        .bind(!terminal)
        .bind(now.as_str())
        .fetch_one(&mut **tx)
        .await
        .map_err(database)?;
    if !progress {
        return Ok((Settlement {
            state: Some(after),
            ..Settlement::default()
        }, capture_failure));
    }
    // Both sides of the delta were captured under the same row lock. Do not
    // reload a later revision just to publish this progress event.
    let before = json!({
        "updated_at": previous["updated_at"], "response_text": previous["response_text"],
        "reasoning": previous["reasoning"], "tool_calls": previous["tool_calls"],
    });
    Ok((Settlement {
        state: Some(format!(r#"{{"before":{before},"after":{after}}}"#)),
        ..Settlement::default()
    }, false))
}

async fn settle<W: FailureWriter>(
    tx: &mut Tx<'_>,
    settings: &Settings,
    mut evidence: Evidence<'_, impl BufRead, impl Write>,
    id: String,
    trace: Trace,
    finalizing: Option<(String, bool, bool)>,
) -> Result<Settlement> {
    let (mut settled, capture_failure) = settle_state(tx, settings, &mut evidence, id, trace, finalizing).await?;
    if capture_failure && let Evidence::Framed(input, output) = &mut evidence {
        let prepared: Option<PreparedFailure> =
            failure_exchange(input, output, "failure", settled.state.as_deref().unwrap())?;
        if let Some(prepared) = prepared {
            let database = |error| settings.diagnostic(&error);
            let mut savepoint = Acquire::begin(&mut *tx).await.map_err(database)?;
            let mut merge = |trace: String| failure_exchange(input, output, "failure_merge", &trace);
            match W::record(&mut savepoint, settings, prepared, &mut merge).await {
                Ok(receipt) => {
                    savepoint.commit().await.map_err(database)?;
                    settled.incident = Some(receipt);
                }
                Err(error) => {
                    savepoint.rollback().await.map_err(database)?;
                    settled.incident_warning = Some(error);
                }
            }
        }
    }
    Ok(settled)
}

pub(crate) async fn settle_standalone_task<W: FailureWriter>(
    tx: &mut Tx<'_>,
    settings: &Settings,
    call_id: String,
    trace: Trace,
    accounting: Option<Candidate>,
    interrupted: bool,
) -> Result<()> {
    let has_usage = accounting.is_some();
    let status = if interrupted { "cancelled" } else if trace.error.is_some() { "error" } else { "completed" };
    settle::<W>(
        tx,
        settings,
        Evidence::<std::io::Empty, std::io::Sink>::Native(accounting),
        call_id,
        trace,
        Some((status.into(), true, has_usage)),
    )
    .await?;
    Ok(())
}

pub(crate) async fn settle_standalone_transcription(
    tx: &mut Tx<'_>, settings: &Settings, call_id: String, trace: Trace, accounting: Option<Candidate>,
    interrupted: bool,
) -> Result<()> {
    settle_standalone_call(tx, settings, call_id, trace, accounting, interrupted).await
}

pub(crate) async fn settle_standalone_call(
    tx: &mut Tx<'_>, settings: &Settings, call_id: String, trace: Trace, accounting: Option<Candidate>,
    interrupted: bool,
) -> Result<()> {
    let has_usage = accounting.is_some();
    let status = if interrupted { "cancelled" } else if trace.error.is_some() { "error" } else { "completed" };
    settle_state(
        tx, settings, &mut Evidence::<std::io::Empty, std::io::Sink>::Native(accounting), call_id, trace,
        Some((status.into(), true, has_usage)),
    ).await?;
    Ok(())
}

pub fn run<W: FailureWriter>(input: &mut impl BufRead, output: &mut impl Write) -> Result<()> {
    let start: Start = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid call lifecycle configuration")?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not start call lifecycle")?;
    let db = |error| start.database.diagnostic(&error);
    let mut connection =
        match rt.block_on(start.database.connect_for_write("galaris-call-lifecycle")) {
            Ok(connection) => connection,
            Err(message) => {
                send(output, json!({"kind": "error", "message": message}))?;
                return Ok(());
            }
        };
    send(output, json!({"kind": "ready"}))?;
    while !input
        .fill_buf()
        .map_err(|_| "could not read call operation")?
        .is_empty()
    {
        let request: Request =
            serde_json::from_value(receive(input)?).map_err(|_| "invalid call operation")?;
        let payload = match &request {
            Request::Receipt { .. } => None,
            Request::Progress { size, .. } | Request::Finalize { size, .. } => {
                Some(body::<Trace>(input, *size)?)
            }
        };
        let result = rt.block_on(async {
            let mut tx = Connection::begin(&mut connection).await.map_err(db)?;
            let outcome = match request {
                Request::Receipt { call_id, request_id } => {
                    query("UPDATE public.llm_calls SET upstream_request_id = left($2, 300), updated_at = clock_timestamp()
                           WHERE id = $1::text::uuid AND status = 'running' AND upstream_request_id IS NULL")
                        .bind(call_id).bind(request_id).execute(&mut *tx).await.map_err(db).map(|_| Settlement::default())
                }
                Request::Progress { call_id, .. } =>
                    settle::<W>(&mut tx, &start.database, Evidence::Framed(input, output), call_id, payload.unwrap(), None).await,
                Request::Finalize { call_id, status, preserve_completed, has_usage, .. } =>
                    settle::<W>(&mut tx, &start.database, Evidence::Framed(input, output), call_id, payload.unwrap(),
                           Some((status, preserve_completed, has_usage))).await,
            };
            match outcome {
                Ok(payload) => { tx.commit().await.map_err(db)?; Ok(payload) }
                Err(error) => {
                    // Dropping the transaction rolls back even if the request
                    // pipe failed and the coordinator can no longer read.
                    drop(tx);
                    Err(error)
                }
            }
        });
        match result {
            Ok(settlement) => {
                let raw = settlement.state.as_deref().unwrap_or("null");
                send(
                    output,
                    json!({"kind": "committed", "size": raw.len(),
                    "incident": settlement.incident, "incident_warning": settlement.incident_warning}),
                )?;
                output
                    .write_all(raw.as_bytes())
                    .and_then(|()| output.flush())
                    .map_err(|_| "could not return committed call state")?;
            }
            Err(message) => {
                send(output, json!({"kind": "error", "message": message}))?;
                return Ok(());
            }
        }
    }
    Ok(())
}
