//! One consistent, authorized activity snapshot for a bounded browser batch.

use std::collections::BTreeMap;

use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use serde_json::{Value, json};

use crate::{
    activity_timing_read::{self as timing, Clock, clock, time_json},
    activity_trace_read as trace,
    recent_read::{can_manage_all, uuid},
};

pub const MAX_TASKS: usize = 50;

fn decode(value: Option<&str>) -> Result<Value, Error> {
    value.map_or(Ok(Value::Null), |raw| {
        serde_json::from_str(raw)
            .map_err(|_| Error::Protocol("invalid Task activity evidence".into()))
    })
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::Number(v) => v.as_f64() != Some(0.0),
        Value::String(v) => !v.is_empty(),
        Value::Array(v) => !v.is_empty(),
        Value::Object(v) => !v.is_empty(),
    }
}

fn python_string(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::String(value) => value.clone(),
        _ => value.to_string(),
    }
}

fn visible(raw: &str) -> String {
    let archived = raw
        .starts_with("<pre data-html-page=\"true\"><code class=\"language-html\">")
        .then(|| raw.replacen(" data-html-page=\"true\"", "", 1));
    galaris_editorial::visible_text(archived.as_deref().unwrap_or(raw), false).unwrap_or_default()
}

pub(super) struct Work {
    pub id: String,
    pub agent: Option<i32>,
    pub phase: String,
    pub data: Value,
    pub objective: Option<String>,
    pub plan: bool,
}

impl Work {
    fn terminal(&self) -> bool {
        matches!(self.phase.as_str(), "SUCCESS" | "ERROR")
    }
    fn delegated(&self) -> bool {
        truthy(&self.data["delegated"])
    }

    fn wait(&self) -> Option<Value> {
        let marker = &self.data["awaiting_reply"];
        if marker.is_object() {
            let kind = match marker["kind"].as_str().unwrap_or_default().trim() {
                "process" => "PROCESS",
                "goal_referrer" => "HUMAN_REPLY",
                _ => "AGENT_REPLY",
            };
            let mut view = json!({"kind":kind,"status":"PENDING","coordination_task_id":self.id,
                "response_task_id":null,"question":visible(self.objective.as_deref().unwrap_or_default())});
            for (name, source) in [
                ("peer_user_id", "peer_user_id"),
                ("peer_display", "peer_display"),
                ("room_id", "room_id"),
                ("asked_at", "asked_at"),
                ("deadline", "deadline"),
                ("process_run_id", "run_id"),
                ("process_label", "process_label"),
            ] {
                if !marker[source].is_null() && marker[source] != "" {
                    view[name] = json!(python_string(&marker[source]));
                }
            }
            if truthy(&self.data["resolved_by_task_id"]) {
                view["response_task_id"] = json!(python_string(&self.data["resolved_by_task_id"]));
            }
            Some(view)
        } else {
            None
        }
    }
}

pub async fn read(
    connection: &mut PgConnection,
    actor: i32,
    codes: &[String],
    ids: &[String],
) -> Result<Vec<Value>, Error> {
    let tasks = query(TASKS)
        .bind(ids)
        .bind(actor)
        .bind(can_manage_all(codes))
        .fetch_all(&mut *connection)
        .await?;
    if tasks.is_empty() {
        return Ok(Vec::new());
    }
    let authorized = tasks
        .iter()
        .map(|row| row.try_get::<String, _>("id"))
        .collect::<Result<Vec<_>, _>>()?;
    let snapshot: String = query_scalar(
        "SELECT to_char(clock_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')",
    )
    .fetch_one(&mut *connection)
    .await?;
    let now: Clock = snapshot
        .parse()
        .map_err(|_| Error::Protocol("invalid Task activity observation time".into()))?;
    let mut children = active_children(connection, &authorized).await?;
    let mut calls = timing::intervals(connection, &authorized).await?;
    let mut inputs = Vec::with_capacity(tasks.len());
    for row in tasks {
        let data = decode(row.try_get("body")?)?;
        inputs.push((row, data));
    }
    let amended = inputs
        .iter()
        .zip(&authorized)
        .filter(|((_, data), _)| truthy(&data["amendment_count"]))
        .map(|(_, id)| id.clone())
        .collect::<Vec<_>>();
    let mut history = trace::history(connection, &amended).await?;
    let mut result = Vec::with_capacity(inputs.len());
    for (row, data) in inputs {
        let work = Work {
            id: row.try_get("id")?,
            agent: None,
            phase: row.try_get("phase")?,
            data,
            objective: row.try_get("objective")?,
            plan: row.try_get("planned")?,
        };
        let parent: Option<String> = row.try_get("parent")?;
        let source: Option<String> = row.try_get("source")?;
        let leased: bool = row.try_get("leased")?;
        let paused: bool = row.try_get("paused")?;
        let attempt_id: Option<String> = row.try_get("attempt_id")?;
        let attempt_data = decode(row.try_get("attempt_data")?)?;
        let identity = &work.data["_agent_run_identity"];
        let run = identity["request_run_id"].as_str().and_then(uuid);
        let run = run.as_deref();
        let live = trace::live(&attempt_data["live_activity"], run, attempt_id.as_deref());
        let started = parse(row.try_get("started")?);
        let finished = parse(row.try_get("finished")?);
        let mut last_activity = live
            .as_ref()
            .and_then(|live| clock(&live["last_activity_at"]))
            .or(finished)
            .or(started);
        let runtime = &attempt_data["runtime_activity"];
        if run.is_some()
            && runtime["run_id"].as_str() == run
            && let Some(at) = clock(&runtime["at"])
            && last_activity.is_none_or(|last| at > last)
        {
            last_activity = Some(at);
        }
        let intervals = calls.remove(&work.id).unwrap_or_default();
        let timing = timing::project(
            &work.id,
            row.try_get("label")?,
            &work.data["_startup_timing"],
            &decode(row.try_get("claimed")?)?,
            &decode(row.try_get("lifecycle")?)?,
            &intervals,
            now,
        );
        let hints = [
            row.try_get::<Option<&str>, _>("last_error")?,
            row.try_get("feedback")?,
            row.try_get("attempt_error")?,
        ];
        let mail = if work.phase == "ERROR"
            && hints
                .into_iter()
                .flatten()
                .any(|text| text.contains("MailSubscriptionAccessError"))
        {
            Some("blocked")
        } else if intervals.iter().any(|interval| interval.fallback) {
            Some("fallback")
        } else {
            None
        };
        let child_work = children.remove(&work.id).unwrap_or_default();
        let operational = operations(
            &work,
            &child_work,
            parent.as_deref(),
            source.as_deref(),
            paused,
            leased,
        );
        let mut output = json!({"task_id":work.id,"revision":row.try_get::<i32,_>("revision")?,"phase":work.phase,
            "startup_timing":timing,"pause_pending":leased && operational["operational_state"] == "PAUSED",
            "operational":operational,"attempt_number":row.try_get::<i64,_>("phase_attempts")?,"run_id":run,
            "streams_ai_messages":identity["execution_target"]["metadata"]["streams_ai_messages"] != Value::Bool(false),
            "live":live,"last_activity_at":time_json(last_activity),"next_attempt_at":time_json(parse(row.try_get("next_attempt")?)),
            "parent_task_id":parent,"source_task_id":source,"messenger_message_id":row.try_get::<Option<&str>,_>("messenger")?});
        let status: Option<&str> = row.try_get("attempt_status")?;
        output["attempt_status"] = json!(status);
        output["latest_attempt"] = if let Some(id) = attempt_id {
            json!({"id":id,"attempt_number":row.try_get::<i32,_>("attempt_number")?,"phase":row.try_get::<&str,_>("attempt_phase")?,
                "status":status,"started_at":started.map(|at|timing::stamp(at,false)),"finished_at":finished.map(|at|timing::stamp(at,false))})
        } else {
            Value::Null
        };
        let expires = parse(row.try_get("lease_expiry")?);
        output["call_recovery_supported"] = json!(
            work.phase == "EXEC"
                && leased
                && !paused
                && !row.try_get::<bool, _>("cancel_requested")?
                && expires.is_some_and(|at| at > now)
                && identity["driver_code"]
                    .as_str()
                    .is_some_and(|value| !value.is_empty())
                && identity["call_recovery"] == true
                && identity["local_interrupt"] == true
                && run.is_some()
        );
        output["call_recovery"] = recovery(&attempt_data["call_recovery"], run);
        output["amended_tool_history"] = json!(history.remove(&work.id).unwrap_or_default());
        output["original_demand"] = json!(work.data.get("_original_demand").map(|value| {
            visible(&python_string(value))
                .chars()
                .take(8_000)
                .collect::<String>()
        }));
        output["mail_subscription_routing"] = json!(mail);
        output["delivery_policy"] = json!(work.data["delivery_policy"].as_str());
        output["execution_scope"] = scope_summary(&work.data["execution_scope"]);
        let attempt_preflights: Option<&str> = row.try_get("attempt_preflights")?;
        let selected_preflights = decode(attempt_preflights)?;
        output["scope_preflights"] = json!(last(
            if attempt_preflights.is_some() {
                &selected_preflights
            } else {
                &work.data["scope_preflights"]
            },
            20
        ));
        output["resources"] = resources(&work.data["working_set"]);
        result.push(output);
    }
    Ok(result)
}

fn parse(value: Option<&str>) -> Option<Clock> {
    value?.parse().ok()
}

fn recovery(raw: &Value, run: Option<&str>) -> Value {
    let Some(run) = run.filter(|run| raw["run_id"].as_str() == Some(*run)) else {
        return Value::Null;
    };
    let Some(request) = raw["request_id"].as_str().and_then(uuid) else {
        return Value::Null;
    };
    let Some(version) = raw["version"].as_i64() else {
        return Value::Null;
    };
    let Some(state @ ("requested" | "accepted" | "refused")) = raw["state"].as_str() else {
        return Value::Null;
    };
    json!({"run_id":run,"request_id":request,"version":version,"state":state})
}

fn last(value: &Value, limit: usize) -> &[Value] {
    value
        .as_array()
        .map(|values| &values[values.len().saturating_sub(limit)..])
        .unwrap_or_default()
}

fn resources(working_set: &Value) -> Value {
    json!(last(&working_set["resources"],100).iter().filter_map(|resource| Some(json!({
        "type":resource["resource_type"].as_str()?,"reference":resource["reference"].as_str()?,
        "label":resource["label"].as_str().unwrap_or_default(),"state":resource["state"].as_str().unwrap_or("active"),
        "producer_task_id":resource["producer_task_id"].as_str().and_then(uuid)
    }))).collect::<Vec<_>>())
}

fn scope_summary(value: &Value) -> Value {
    if !value.is_object() {
        return Value::Null;
    }
    let mut summary = json!({"requirement_count":value["requirements"].as_array().map_or(0,Vec::len),
        "grant_count":value["grants"].as_array().map_or(0,Vec::len)});
    for key in [
        "schema_version",
        "revision",
        "source_task_id",
        "delivery_owner_task_id",
    ] {
        let value = &value[key];
        if (value.is_string() || value.is_i64() || value.is_u64() || value.is_boolean())
            && python_string(value).chars().count() <= 100
        {
            summary[key] = value.clone();
        }
    }
    summary
}

pub(super) fn operations(
    work: &Work,
    children: &[Work],
    parent: Option<&str>,
    source: Option<&str>,
    paused: bool,
    leased: bool,
) -> Value {
    let reasons: Vec<_> = work.data["pause_reasons"]
        .as_array()
        .into_iter()
        .flatten()
        .map(python_string)
        .collect();
    let mut waits = Vec::new();
    if !work.terminal() {
        waits.extend(work.wait());
    }
    for child in children {
        if let Some(wait) = child.wait() {
            waits.push(wait);
        } else if child.delegated() {
            let mut wait = json!({"kind":"DELEGATED_TASK","status":"PENDING","coordination_task_id":child.id,
                "response_task_id":null,"question":visible(child.objective.as_deref().unwrap_or_default())});
            if let Some(agent) = child.agent {
                wait["target_agent_id"] = json!(agent);
            }
            waits.push(wait);
        }
    }
    let reason = |key| reasons.iter().any(|reason| reason == key);
    if reason("clarify") {
        let question = work.data["clarification_questions"]
            .as_array()
            .into_iter()
            .flatten()
            .map(python_string)
            .collect::<Vec<_>>()
            .join("\n");
        waits.push(json!({"kind":"CLARIFICATION","status":"PENDING","question":question}));
    }
    if reason("plan") {
        waits.push(json!({"kind":"PLAN_STEP","status":"PENDING"}));
    }
    let state = if work.terminal() {
        "TERMINAL"
    } else if paused && reason("user") {
        "PAUSED"
    } else if paused || !waits.is_empty() {
        "WAITING"
    } else if leased {
        "RUNNING"
    } else {
        "QUEUED"
    };
    let replacement = &work.data["_replacement"];
    let blocker = if replacement.as_object().is_some_and(|data| !data.is_empty())
        && replacement["state"] != "confirmed"
    {
        Some("A replacement is waiting for its predecessor to stop.")
    } else if parent.is_some() {
        Some("Only root Tasks can be amended.")
    } else if work.terminal() {
        Some("Terminal Tasks cannot be amended.")
    } else if work.plan {
        Some("A Task with a materialized plan cannot be amended safely.")
    } else if children
        .iter()
        .any(|child| child.plan && !child.delegated())
    {
        Some("A Task with active delegated or planned children cannot be amended safely.")
    } else {
        amendment_blocker(&work.data, leased)
    };
    let mut view = json!({"operational_state":state,"resume_phase":work.phase,"pause_reasons":reasons,"waits":waits,
        "amendable":blocker.is_none(),"amend_blocker":blocker,
        "amendment_application":if children.iter().any(Work::delegated) {"after_children"} else {"immediate"}});
    if replacement.as_object().is_some_and(|data| !data.is_empty()) {
        view["replacement"] = json!({"state":replacement["state"],"predecessor_uri":format!("galaris://task/{}",source.unwrap_or("None"))});
    }
    view
}

fn amendment_blocker(data: &Value, leased: bool) -> Option<&'static str> {
    let identity = &data["_agent_run_identity"];
    let checkpoint = &data["_agent_run_checkpoint"];
    if checkpoint.is_null() {
        return (leased || !identity.is_null()).then_some(
            "Execution has no checkpoint that can safely accept an objective amendment.",
        );
    }
    const UNSAFE: &str = "The driver cannot safely amend the current execution checkpoint.";
    let Some(driver) = checkpoint["driver_code"].as_str() else {
        return Some(UNSAFE);
    };
    if identity.is_object() && identity["driver_code"].as_str() != Some(driver) {
        return Some("The execution identity and checkpoint belong to different drivers.");
    }
    let can_rebase = match driver {
        "internal" => galaris_checkpoint::policy::assess(checkpoint)
            .is_some_and(|view| view.state == galaris_checkpoint::policy::State::Safe),
        "claude_embedded" => {
            galaris_checkpoint::policy::assess(checkpoint)
                .is_some_and(|view| view.state == galaris_checkpoint::policy::State::Safe)
                && checkpoint["data"]["effects"]
                    .as_array()
                    .is_some_and(|effects| {
                        effects.iter().all(|effect| effect["status"] == "rejected")
                    })
        }
        _ => false,
    };
    (!can_rebase).then_some(UNSAFE)
}

const TASKS: &str = r#"
    SELECT task.id::text, task.label, task.objective, task.status::text AS phase, task.agent_id,
        task.revision, task.data::text AS body, task.lifecycle_timing::text AS lifecycle, task.paused,
        (task.plan IS NOT NULL AND task.plan <> 'null'::jsonb) AS planned,
        task.parent_id::text AS parent, task.source_task_id::text AS source, task.messenger_message_id::text AS messenger,
        task.lease_token IS NOT NULL AS leased, task.cancel_requested, task.last_error, task.feedback,
        to_char(task.lease_expires_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS lease_expiry,
        to_char(task.next_attempt_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS next_attempt,
        (first.data->'claimed_at')::text AS claimed,
        latest.id::text AS attempt_id, latest.attempt_number, latest.phase AS attempt_phase, latest.status AS attempt_status,
        jsonb_build_object('live_activity',latest.data->'live_activity', 'runtime_activity',latest.data->'runtime_activity',
            'call_recovery',latest.data->'call_recovery')::text AS attempt_data,
        coalesce(latest.phase_attempts,0) AS phase_attempts, latest.error AS attempt_error,
        to_char(latest.started_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS started,
        to_char(latest.finished_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS finished,
        (latest.data->'scope_preflights')::text AS attempt_preflights
    FROM unnest($1::text[]::uuid[]) WITH ORDINALITY AS input(task_id,rank)
    JOIN public.tasks AS task ON task.id = input.task_id AND task.deleted_at IS NULL
    LEFT JOIN public.task_attempts AS first ON first.task_id = task.id AND first.attempt_number = 1
    LEFT JOIN LATERAL (
        SELECT attempt.*, count(*) OVER (PARTITION BY attempt.phase) AS phase_attempts
        FROM public.task_attempts AS attempt WHERE attempt.task_id = task.id
        ORDER BY attempt.attempt_number DESC LIMIT 1
    ) latest ON true
    WHERE $3 OR EXISTS (
        SELECT 1 FROM public.agents AS manager
        WHERE manager.id = task.agent_id AND manager.user_id = $2 AND manager.deleted_at IS NULL
    )
    ORDER BY input.rank
"#;

const CHILDREN: &str = r#"
    SELECT parent_id::text AS parent,id::text,agent_id,status::text AS phase,objective,
      jsonb_build_object('awaiting_reply',data->'awaiting_reply','delegated',data->'delegated',
                         'resolved_by_task_id',data->'resolved_by_task_id')::text AS body,
      (plan IS NOT NULL AND plan <> 'null'::jsonb) AS planned
    FROM public.tasks WHERE parent_id = ANY($1::text[]::uuid[]) AND deleted_at IS NULL
      AND status NOT IN ('SUCCESS','ERROR') ORDER BY created_at,id
"#;

/// Direct active children of Tasks already scoped by the caller, in the same
/// order as the canonical Task child reader. Shared by Chat and the panel.
pub(super) async fn active_children(
    connection: &mut PgConnection, authorized: &[String],
) -> Result<BTreeMap<String, Vec<Work>>, Error> {
    let mut children = BTreeMap::<String, Vec<Work>>::new();
    if authorized.is_empty() { return Ok(children); }
    for row in query(CHILDREN).bind(authorized).fetch_all(connection).await? {
        let parent: String = row.try_get("parent")?;
        children.entry(parent).or_default().push(Work {
            id: row.try_get("id")?,
            agent: row.try_get("agent_id")?,
            phase: row.try_get("phase")?,
            data: decode(row.try_get("body")?)?,
            objective: row.try_get("objective")?,
            plan: row.try_get("planned")?,
        });
    }
    Ok(children)
}
