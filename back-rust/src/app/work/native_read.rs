//! Read-side Work contract, including records settled by the Python runtime.
//! Runtime ownership is a precondition for execution, not for management reads.
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, QueryBuilder};
use uuid::Uuid;

use super::native_timing;

const VISIBLE: &str = " FROM public.work w
    JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
    WHERE w.deleted_at IS NULL AND (";
const PROJECTION: &str = "w.id, w.revision, w.label, w.objective, w.objective_media_type,
    'rich-text' AS content_profile, 1 AS content_profile_version,
    w.status, w.paused, w.ai, w.feedback, w.cost, w.effort, w.forced_route,
    w.forced_effort, w.reasoning_effort_override, w.auto_approve, w.agent_id, w.goal_id,
    w.topic_id, w.requester_agent_id, w.requester_user_id, w.contact_memory_item_id,
    w.messenger_connection_id, w.messenger_message_id, w.message_platform, w.message_group_id,
    w.dispatch_result, w.execution_result, w.data - '_agent_run_checkpoint'
       - 'native_dispatch_wait' - 'native_dispatch_handoff_failure' - 'native_retry' - 'native_goal_admission'
       - 'native_goal_terminal_after_dispatch' AS data,
    w.messages, w.parent_id, w.source_work_id,
    w.plan, w.created_at, w.created_by, w.updated_at, w.updated_by, w.deleted_at, w.deleted_by";
const CHILD_PROJECTION: &str = "w.id, w.revision, w.label, w.objective, w.status,
    w.paused, w.cost, w.updated_at, jsonb_build_object(
        'plan_step', w.data->'plan_step', 'pause_reasons', w.data->'pause_reasons',
        'awaiting_reply', w.data->'awaiting_reply', 'resolves_await',w.data->'resolves_await',
        'plan_skipped',w.data->'plan_skipped', 'objective_blocker',w.data->'objective_blocker'
    ) AS data";

#[derive(Clone, Copy)]
pub(super) struct Scope {
    pub user: i32,
    pub global: bool,
}

impl Scope {
    fn visible(self, query: &mut QueryBuilder<'_, sqlx::Postgres>) {
        query
            .push(VISIBLE)
            .push_bind(self.global)
            .push(" OR a.user_id=")
            .push_bind(self.user)
            .push(")");
    }
}

#[derive(Deserialize)]
pub(super) struct Filters {
    #[serde(default)]
    pub skip: i64,
    #[serde(default = "default_limit")]
    pub limit: i64,
    pub agent_id: Option<i32>,
    pub goal_id: Option<Uuid>,
    pub topic_id: Option<Uuid>,
    pub q: Option<String>,
    #[serde(default)]
    pub errors_only: bool,
    #[serde(default)]
    pub paused_only: bool,
    pub active: Option<bool>,
    pub date_from: Option<NaiveDate>,
    pub date_to: Option<NaiveDate>,
}

fn default_limit() -> i64 {
    50
}

impl Filters {
    pub fn valid(&self) -> bool {
        self.skip >= 0 && (1..=500).contains(&self.limit)
    }

    fn base(&self, query: &mut QueryBuilder<'_, sqlx::Postgres>, scope: Scope) {
        scope.visible(query);
        for (field, id) in [("goal_id", self.goal_id), ("topic_id", self.topic_id)] {
            if let Some(id) = id {
                query.push(" AND w.").push(field).push("=").push_bind(id);
            }
        }
        if let Some(id) = self.agent_id {
            query.push(" AND w.agent_id=").push_bind(id);
        }
        if let Some(date) = self.date_from {
            query
                .push(" AND w.created_at >= (")
                .push_bind(date)
                .push("::timestamp AT TIME ZONE 'UTC')");
        }
        if let Some(date) = self.date_to {
            query
                .push(" AND w.created_at < ((")
                .push_bind(date)
                .push("::date+1)::timestamp AT TIME ZONE 'UTC')");
        }
        for term in self.q.as_deref().unwrap_or_default().split_whitespace() {
            // Deliberately do not make hidden tool/checkpoint data searchable.
            query.push(" AND concat_ws(' ',w.label,w.objective,w.feedback,w.message_platform,
                w.message_group_id,w.requester_agent_id,w.status,a.first_name,a.last_name,a.code,a.job_title)
                ILIKE ").push_bind(format!("%{term}%"));
        }
    }

    fn states(&self, query: &mut QueryBuilder<'_, sqlx::Postgres>) {
        if self.errors_only {
            query.push(" AND status='ERROR' AND (data @> '{\"plan_skipped\":true}') IS NOT TRUE");
        }
        if self.paused_only {
            query.push(" AND status NOT IN ('SUCCESS','ERROR') AND paused");
        }
        if let Some(active) = self.active {
            query
                .push(" AND (status NOT IN ('SUCCESS','ERROR') AND NOT paused)=")
                .push_bind(active);
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Listing {
    All,
    Recent,
    Active,
}

#[derive(Serialize)]
struct Page {
    items: Vec<Value>,
    total: i64,
    summary: Summary,
}

#[derive(Serialize)]
struct Summary {
    running: i64,
    completed: i64,
    paused: i64,
    errors: i64,
}

pub(super) async fn list(
    db: &mut PgConnection,
    scope: Scope,
    filters: &Filters,
    listing: Listing,
) -> Result<Value, sqlx::Error> {
    let order = match listing {
        Listing::Recent => " ORDER BY w.created_at DESC, w.id DESC",
        _ => " ORDER BY w.updated_at DESC, w.id DESC",
    };
    if matches!(listing, Listing::Recent) {
        // Compute page totals, overview and paginated rows in one PostgreSQL snapshot.
        let mut query = QueryBuilder::new("WITH matching AS NOT MATERIALIZED (SELECT ");
        query.push(PROJECTION);
        filters.base(&mut query, scope);
        query.push("), page AS (SELECT * FROM matching WHERE true");
        filters.states(&mut query);
        query.push(" ORDER BY created_at DESC,id DESC OFFSET ").push_bind(filters.skip)
            .push(" LIMIT ").push_bind(filters.limit).push(") SELECT
              (SELECT COALESCE(jsonb_agg(to_jsonb(page) ORDER BY created_at DESC,id DESC),'[]') FROM page),
              count(*) FILTER (WHERE true");
        filters.states(&mut query);
        query.push("), count(*) FILTER (WHERE status NOT IN ('SUCCESS','ERROR') AND NOT paused),
              count(*) FILTER (WHERE status='SUCCESS'),
              count(*) FILTER (WHERE status NOT IN ('SUCCESS','ERROR') AND paused),
              count(*) FILTER (WHERE status='ERROR' AND (data @> '{\"plan_skipped\":true}') IS NOT TRUE)
              FROM matching");
        let (items, total, running, completed, paused, errors): (Value, i64, i64, i64, i64, i64) =
            query.build_query_as().fetch_one(&mut *db).await?;
        let items = items
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(public)
            .collect();
        return Ok(json!(Page {
            items,
            total,
            summary: Summary {
                running,
                completed,
                paused,
                errors
            }
        }));
    }
    let mut query = QueryBuilder::new("SELECT to_jsonb(visible) FROM (SELECT ");
    query.push(PROJECTION);
    filters.base(&mut query, scope);
    if matches!(listing, Listing::Active) {
        query.push(" AND w.status IN ('DISPATCH','EXEC','PLAN') AND NOT w.paused");
    }
    query
        .push(order)
        .push(" OFFSET ")
        .push_bind(filters.skip)
        .push(" LIMIT ")
        .push_bind(filters.limit)
        .push(") visible");
    let items = query.build_query_scalar::<Value>().fetch_all(db).await?;
    Ok(json!(items.into_iter().map(public).collect::<Vec<_>>()))
}

pub(super) async fn active_agents(
    db: &mut PgConnection,
    scope: Scope,
) -> Result<Vec<i32>, sqlx::Error> {
    let mut query = QueryBuilder::new("SELECT DISTINCT w.agent_id");
    scope.visible(&mut query);
    query.push(
        " AND w.status IN ('DISPATCH','EXEC','PLAN') AND NOT w.paused AND NOT w.cancel_requested
        ORDER BY w.agent_id",
    );
    query.build_query_scalar().fetch_all(db).await
}

pub(super) async fn by_id(
    db: &mut PgConnection,
    scope: Scope,
    id: Uuid,
) -> Result<Option<Value>, sqlx::Error> {
    let mut query = QueryBuilder::new("SELECT to_jsonb(visible) FROM (SELECT ");
    query.push(PROJECTION);
    scope.visible(&mut query);
    query.push(" AND w.id=").push_bind(id).push(") visible");
    Ok(query
        .build_query_scalar()
        .fetch_optional(db)
        .await?
        .map(public))
}

pub(super) async fn children(
    db: &mut PgConnection,
    scope: Scope,
    parent: Uuid,
    summary: bool,
) -> Result<Option<Vec<Value>>, sqlx::Error> {
    let mut query = QueryBuilder::new("WITH parent AS (SELECT w.id");
    scope.visible(&mut query);
    query.push(" AND w.id=").push_bind(parent)
        .push(") SELECT (SELECT COALESCE(jsonb_agg(to_jsonb(child)-'sort_created_at' ORDER BY sort_created_at,id),'[]')
              FROM (SELECT ").push(if summary { CHILD_PROJECTION } else { PROJECTION })
        .push(",w.created_at AS sort_created_at");
    scope.visible(&mut query);
    query.push(" AND w.parent_id=parent.id) child) FROM parent");
    let value = query
        .build_query_scalar::<Value>()
        .fetch_optional(db)
        .await?;
    Ok(value.map(|rows| {
        rows.as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|mut row| {
                if summary {
                    row["outcome"] = outcome(&row).into();
                    row
                } else {
                    public(row)
                }
            })
            .collect()
    }))
}

pub(super) async fn activity(
    db: &mut PgConnection,
    scope: Scope,
    ids: &[Uuid],
) -> Result<Vec<Value>, sqlx::Error> {
    let mut query = QueryBuilder::new(
        "WITH visible AS (SELECT w.id, w.revision, w.status, w.paused,
        w.lease_token IS NOT NULL AS leased, w.parent_id, w.source_work_id,
        w.messenger_message_id, w.next_attempt_at, w.data, w.label, w.lifecycle_timing,
        w.last_error, w.feedback",
    );
    scope.visible(&mut query);
    query.push(" AND w.id=ANY(").push_bind(ids).push(") ORDER BY w.id)
        SELECT jsonb_build_object(
          'work_id', w.id, 'revision', w.revision, 'phase', w.status,
          'parent_work_id',w.parent_id, 'source_work_id',w.source_work_id,
          'messenger_message_id',w.messenger_message_id, 'next_attempt_at', w.next_attempt_at,
          'attempt_number',COALESCE(latest.phase_count,0), 'attempt_status', latest.status,
          'latest_attempt', CASE WHEN latest.id IS NOT NULL THEN jsonb_build_object(
              'id',latest.id,'attempt_number',latest.attempt_number,'phase',latest.phase,
              'status',latest.status,'started_at',latest.started_at,'finished_at',latest.finished_at) END,
          'last_activity_at',COALESCE(latest.finished_at,latest.started_at),
          'run_id',w.data#>'{_agent_run_identity,request_run_id}',
          'streams_ai_messages',w.data#>'{_agent_run_identity,execution_target,metadata,streams_ai_messages}' IS DISTINCT FROM 'false'::jsonb,
          'delivery_policy',w.data->'delivery_policy',
          '_leased',w.leased,'_paused',w.paused,'_reasons',w.data->'pause_reasons',
          '_clarifications',w.data->'clarification_questions', '_own_wait',w.data->'awaiting_reply',
          '_timing',jsonb_build_object('label',w.label,'admission',w.data->'_startup_timing',
              'lifecycle',w.lifecycle_timing,'claimed',initial.data->'claimed_at',
              'mail_blocked',w.status='ERROR' AND strpos(concat_ws(' ',w.last_error,w.feedback,latest.error),
                   'MailSubscriptionAccessError')>0))
        FROM visible w LEFT JOIN public.work_attempts initial ON initial.work_id=w.id AND initial.attempt_number=1
        LEFT JOIN LATERAL (
            SELECT a.id,a.attempt_number,a.phase,a.status,a.started_at,a.finished_at,a.error,
              (SELECT count(*) FROM public.work_attempts p WHERE p.work_id=a.work_id AND p.phase=a.phase) AS phase_count
            FROM public.work_attempts a WHERE a.work_id=w.id ORDER BY a.attempt_number DESC LIMIT 1
        ) latest ON true ORDER BY w.id");
    let mut rows = query
        .build_query_scalar::<Value>()
        .fetch_all(&mut *db)
        .await?;
    native_timing::attach(db, &mut rows).await?;
    Ok(rows.into_iter().map(operational_activity).collect())
}

fn operational_activity(mut activity: Value) -> Value {
    let object = activity
        .as_object_mut()
        .expect("activity projection is an object");
    let leased = object
        .remove("_leased")
        .and_then(|v| v.as_bool())
        .unwrap_or_default();
    let paused = object
        .remove("_paused")
        .and_then(|v| v.as_bool())
        .unwrap_or_default();
    let reasons = object
        .remove("_reasons")
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    let questions = object.remove("_clarifications");
    let own_wait = object.remove("_own_wait").filter(Value::is_object);
    let manual_hold = super::has_manual_hold(&reasons);
    let phase = activity["phase"].as_str().unwrap_or_default();
    let mut waits = Vec::new();
    if !matches!(phase, "SUCCESS" | "ERROR") {
        if let Some(marker) = own_wait {
            let kind = match marker["kind"].as_str() {
                Some("process") => "PROCESS",
                Some("goal_referrer") => "HUMAN_REPLY",
                _ => "AGENT_REPLY",
            };
            waits.push(json!({"kind":kind,"status":"PENDING","coordination_work_id":activity["work_id"],
                "peer_display":marker["peer_display"],"asked_at":marker["asked_at"],"deadline":marker["deadline"],"process_run_id":marker["run_id"]}));
        }
        if reasons.iter().any(|r| r == "clarify") {
            let question = questions
                .as_ref()
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n");
            waits.push(json!({"kind":"CLARIFICATION","status":"PENDING","question":question}));
        }
        if reasons.iter().any(|r| r == "plan") {
            waits.push(json!({"kind":"PLAN_STEP","status":"PENDING"}));
        }
    }
    let state = if matches!(phase, "SUCCESS" | "ERROR") {
        "TERMINAL"
    } else if paused && manual_hold {
        "PAUSED"
    } else if paused || !waits.is_empty() {
        "WAITING"
    } else if leased {
        "RUNNING"
    } else {
        "QUEUED"
    };
    activity["operational"] = json!({"operational_state":state,"resume_phase":phase,
        "pause_reasons":reasons,"waits":waits,"amendable":false,"amend_blocker":null});
    activity["pause_pending"] = (leased && paused && manual_hold).into();
    activity["call_recovery_supported"] = false.into();
    activity
}

fn outcome(work: &Value) -> &str {
    let status = work["status"].as_str().unwrap_or_default();
    if work["data"]["plan_skipped"] == true {
        "SKIPPED"
    } else if status == "SUCCESS"
        && work["data"]["objective_blocker"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty())
    {
        "BLOCKED"
    } else {
        status
    }
}

fn public(mut work: Value) -> Value {
    work["outcome"] = outcome(&work).into();
    // The browser correlates its live events with the run ID. It never needs the
    // runtime's lease, complete execution target, or raw checkpoint.
    if let Some(identity) = work
        .get_mut("data")
        .and_then(|data| data.get_mut("_agent_run_identity"))
    {
        *identity = json!({"request_run_id":identity["request_run_id"],
            "execution_target":{"metadata":{"streams_ai_messages":identity["execution_target"]["metadata"]["streams_ai_messages"]}}});
    }
    let coordination = work["data"]["awaiting_reply"].is_object();
    let resolved = ["resolved_by_work_id", "resolved_by_task_id"]
        .iter()
        .filter_map(|key| work["data"][key].as_str())
        .find_map(|value| Uuid::parse_str(value).ok());
    work["coordination_type"] = if coordination {
        json!("await_reply")
    } else {
        Value::Null
    };
    work["is_coordination"] = coordination.into();
    work["execution_expected"] = (!coordination).into();
    work["resolved_by_work_id"] = json!(resolved.filter(|_| coordination));
    if let Some(messages) = work.get_mut("messages").and_then(Value::as_array_mut) {
        redact_messages(messages);
    }
    if let Some(messages) = work
        .get_mut("execution_result")
        .and_then(|result| result.get_mut("messages"))
        .and_then(Value::as_array_mut)
    {
        redact_messages(messages);
    }
    work
}

fn redact_messages(messages: &mut [Value]) {
    for message in messages {
        for key in ["tool_arguments", "tool_result"] {
            if let Some(payload) = message.get_mut(key) {
                redact(payload);
            }
        }
    }
}

fn redact(value: &mut Value) {
    match value {
        Value::Object(object) => {
            for (key, value) in object {
                let key = key.to_ascii_lowercase().replace('-', "_");
                if matches!(
                    key.as_str(),
                    "api_key"
                        | "apikey"
                        | "authorization"
                        | "cookie"
                        | "password"
                        | "passwd"
                        | "private_key"
                        | "secret"
                        | "token"
                ) || ["_token", "_secret", "_password", "_api_key"]
                    .iter()
                    .any(|suffix| key.ends_with(suffix))
                {
                    *value = "[REDACTED]".into();
                } else {
                    redact(value);
                }
            }
        }
        Value::Array(values) => values.iter_mut().for_each(redact),
        Value::String(value) => {
            let mut start = 0;
            while let Some(offset) = value.as_bytes()[start..]
                .windows(6)
                .position(|w| w.eq_ignore_ascii_case(b"bearer"))
            {
                let i = start + offset;
                let prefix = i + 6;
                let tail = &value[prefix..];
                let trimmed = tail.trim_start();
                let begin = value.len() - trimmed.len();
                let len = trimmed
                    .bytes()
                    .take_while(|b| b.is_ascii_alphanumeric() || b"._~+/=-".contains(b))
                    .count();
                if begin > prefix && len > 0 {
                    value.replace_range(begin..begin + len, "[REDACTED]");
                    start = begin + "[REDACTED]".len();
                } else {
                    start = prefix;
                }
            }
        }
        _ => {}
    }
}
