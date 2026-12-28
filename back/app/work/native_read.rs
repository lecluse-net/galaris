//! Read-side Work contract, including records settled by the Python runtime.
//! Runtime ownership is a precondition for execution, not for management reads.
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, QueryBuilder};
use std::sync::LazyLock;
use uuid::Uuid;

mod activity;
mod memory;
mod origins;
pub(super) use activity::activity;
pub(crate) use activity::inspect_workflow_work_items;
pub(crate) use memory::{
    MemoryCapture, file_memory_allowed, file_memory_scope, memory_capture, memory_scope,
};
pub(crate) use origins::{
    active_browser_owners, agent_result_language, analysis_attempts, lineage_parents, lock_agent_source,
    lock_execution_evidence, lock_mail_work_owner, lock_managed_revision, lock_plan, mail_operations, requested_mail_operations,
    review_sources, source_requester,
};

/// File Sharing has authorized the Work collection. Limit rows to the
/// executing or requesting agent and only materialize details for one URI.
pub(crate) async fn browse_files(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    agent: i32,
    id: Option<&str>,
    query: &str,
    offset: usize,
    limit: usize,
) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar(include_str!("native_read/browse_files.sql"))
        .bind(agent)
        .bind(id)
        .bind(query)
        .bind(i64::try_from(offset).unwrap_or(i64::MAX))
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .fetch_all(&mut **tx)
        .await
}

#[derive(Serialize)]
struct Blocker {
    id: Uuid,
    label: String,
}

#[derive(Default, Serialize)]
pub(crate) struct HarnessBlockers {
    paused_work_items: Vec<Blocker>,
    active_count: usize,
    active_work_items: Vec<Blocker>,
}

impl HarnessBlockers {
    /// Management can see the target's root Work items. Their labels and
    /// execution state can change after the list was delivered.
    pub(crate) async fn receipt_visible(
        db: &mut PgConnection,
        agent_id: i32,
        result: &Value,
    ) -> Result<bool, sqlx::Error> {
        if result["agent_id"] != agent_id {
            return Ok(false);
        }
        let mut ids = Vec::new();
        for field in ["active_work_items", "paused_work_items"] {
            let Some(items) = result[field].as_array() else { return Ok(false) };
            for item in items {
                let Some(id) = item["uri"].as_str()
                    .and_then(|uri| uri.strip_prefix("galaris://work/"))
                    .and_then(|raw| Uuid::parse_str(raw).ok())
                    .filter(|id| item["uri"] == format!("galaris://work/{id}"))
                else { return Ok(false) };
                ids.push(id);
            }
        }
        if ids.is_empty() {
            return Ok(true);
        }
        let visible = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM public.work WHERE agent_id=$1 AND id=ANY($2)
               AND parent_id IS NULL AND deleted_at IS NULL ORDER BY id FOR SHARE",
        )
        .bind(agent_id)
        .bind(&ids)
        .fetch_all(db)
        .await?;
        Ok(visible.len() == ids.len())
    }

    pub(crate) fn for_agent_admin(self, agent_id: i32) -> Value {
        let entry =
            |item: Blocker| json!({"uri":format!("galaris://work/{}",item.id),"label":item.label});
        json!({
            "agent_id":agent_id, "active_count":self.active_count,
            "active_work_items":self.active_work_items.into_iter().map(entry).collect::<Vec<_>>(),
            "paused_work_items":self.paused_work_items.into_iter().map(entry).collect::<Vec<_>>(),
        })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.active_work_items.is_empty() && self.paused_work_items.is_empty()
    }

    pub(super) fn paused_ids(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.paused_work_items.iter().map(|item| item.id)
    }
}

/// Open roots from either scheduler can block a Harness change. A failed
/// attempt with a pending retry is still active until Work itself settles.
pub(crate) async fn harness_blockers(
    db: &mut PgConnection,
    agent_id: i32,
) -> Result<HarnessBlockers, sqlx::Error> {
    let rows = sqlx::query_as::<_, (Uuid, String, bool)>(
        "SELECT id, label, paused FROM public.work
         WHERE agent_id = $1 AND parent_id IS NULL AND deleted_at IS NULL
           AND status NOT IN ('SUCCESS', 'ERROR')
         ORDER BY updated_at DESC, created_at DESC",
    )
    .bind(agent_id)
    .fetch_all(db)
    .await?;
    let mut blockers = HarnessBlockers::default();
    for (id, label, paused) in rows {
        let item = Blocker { id, label };
        if paused {
            blockers.paused_work_items.push(item);
        } else {
            blockers.active_work_items.push(item);
        }
    }
    blockers.active_count = blockers.active_work_items.len();
    Ok(blockers)
}

const VISIBLE: &str = " FROM public.work w
    JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
    WHERE w.deleted_at IS NULL AND (";
pub(super) const PROJECTION: &str = "w.id, w.revision, w.label, w.objective, w.objective_media_type,
    'rich-text' AS content_profile, 1 AS content_profile_version,
    w.status, w.paused, w.ai, w.feedback, w.cost, w.effort, w.forced_route,
    w.forced_effort, w.reasoning_effort_override, w.auto_approve, w.agent_id, w.goal_id,
    w.topic_id, w.requester_agent_id, w.requester_user_id, w.contact_memory_item_id,
    w.messenger_connection_id, w.messenger_message_id, w.message_platform, w.message_group_id,
    w.dispatch_result, w.execution_result, CASE WHEN jsonb_typeof(w.data)='object'
       THEN w.data - '_agent_run_checkpoint'
       - 'native_dispatch_wait' - 'native_dispatch_handoff_failure' - 'native_retry' - 'native_goal_admission'
       - 'native_goal_terminal_after_dispatch' - 'native_chat_submission' - 'native_initial' - 'native_service_skill'
       - '_replacement' - '_replacement_successor' END AS data,
    w.messages, w.parent_id, w.source_work_id,
    w.plan, w.created_at, w.created_by, w.updated_at, w.updated_by, w.deleted_at, w.deleted_by";
const CHILD_PROJECTION: &str = "w.id, w.revision, w.label, w.objective, w.status,
    w.paused, w.cost, w.updated_at, jsonb_build_object(
        'plan_step', w.data->'plan_step', 'pause_reasons', w.data->'pause_reasons',
        'awaiting_reply', w.data->'awaiting_reply', 'resolves_await',w.data->'resolves_await',
        'plan_skipped',w.data->'plan_skipped', 'objective_blocker',w.data->'objective_blocker'
    ) AS data";

/// Chat supplies an authorized room. Only its Agent's manager may additionally
/// see unlinked ongoing Work, including automatic waits. Linked children keep the
/// same public projection and redaction rules as direct Work reads.
pub(crate) async fn room_page(
    db: &mut PgConnection,
    room: Uuid,
    anchor: Option<Uuid>,
    managed_agent: Option<i32>,
    page: i64,
    size: i64,
) -> Result<Value, sqlx::Error> {
    static SQL: LazyLock<String> = LazyLock::new(|| {
        include_str!("native_read/room_page.sql")
            .replace("/* room tree */", room_tree_sql())
            .replace("/* public work */", PROJECTION)
    });
    let (total, rows): (i64, Value) = sqlx::query_as(&SQL)
        .bind(room)
        .bind(anchor)
        .bind(managed_agent)
        .bind((page - 1).saturating_mul(size))
        .bind(size)
        .fetch_one(db)
        .await?;
    let items = match rows {
        Value::Array(rows) => rows.into_iter().map(public).collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    Ok(json!({"items":items,"total":total,"page":page,"page_size":size}))
}

#[derive(Clone, Copy)]
pub(super) struct Scope {
    pub user: i32,
    pub global: bool,
}

impl Scope {
    /// Management is additive. A global manager still needs one of the
    /// operation's specific rights under the same selected role.
    pub(super) async fn lock(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        user: i32,
        role: Option<i32>,
        rights: &[&str],
    ) -> Result<Option<Self>, sqlx::Error> {
        const GLOBAL: &str = "AGENT_MANAGE_ALL";
        let mut codes = rights.to_vec();
        codes.push(GLOBAL);
        let grants = crate::core::authorize::lock_granted_codes_in(tx, user, role, &codes).await?;
        Ok(rights.iter().any(|right| grants.contains(*right)).then(|| Self {
            user,
            global: grants.contains(GLOBAL),
        }))
    }

    pub(super) async fn may_edit(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        user: i32,
        role: Option<i32>,
        manager: i32,
    ) -> Result<bool, sqlx::Error> {
        Ok(Self::lock(tx, user, role, &["WORK_EDIT"]).await?
            .is_some_and(|scope| scope.global || scope.user == manager))
    }

    pub(super) async fn contains(
        self,
        db: &mut PgConnection,
        id: Uuid,
        deleted: bool,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.work w
             JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
             WHERE w.id=$1 AND ($2 OR a.user_id=$3) AND (w.deleted_at IS NOT NULL)=$4)",
        )
        .bind(id)
        .bind(self.global)
        .bind(self.user)
        .bind(deleted)
        .fetch_one(db)
        .await
    }

    fn visible(self, query: &mut QueryBuilder<'_, sqlx::Postgres>) {
        query
            .push(VISIBLE)
            .push_bind(self.global)
            .push(" OR a.user_id=")
            .push_bind(self.user)
            .push(")");
    }
}

// FastAPI also accepts numeric and short boolean spellings in query strings.
pub(super) fn query_bool<'de, D: serde::Deserializer<'de>>(input: D) -> Result<bool, D::Error> {
    match String::deserialize(input)?.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" | "t" | "y" => Ok(true),
        "false" | "0" | "no" | "off" | "f" | "n" => Ok(false),
        _ => Err(serde::de::Error::custom("invalid boolean")),
    }
}

fn optional_bool<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<bool>, D::Error> {
    query_bool(input).map(Some)
}

#[derive(Default, Deserialize)]
pub(super) struct Filters {
    #[serde(default)]
    pub skip: i64,
    #[serde(default = "default_limit")]
    pub limit: i64,
    pub agent_id: Option<i32>,
    pub goal_id: Option<Uuid>,
    pub topic_id: Option<Uuid>,
    pub q: Option<String>,
    #[serde(default, deserialize_with = "query_bool")]
    pub errors_only: bool,
    #[serde(default, deserialize_with = "query_bool")]
    pub paused_only: bool,
    #[serde(default, deserialize_with = "optional_bool")]
    pub active: Option<bool>,
    pub date_from: Option<NaiveDate>,
    pub date_to: Option<NaiveDate>,
}

fn default_limit() -> i64 {
    50
}

impl Filters {
    pub fn valid(&self) -> bool {
        self.skip >= 0 && self.limit > 0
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
            // Search each public field independently. Searching serialized tool
            // arguments or checkpoints would let a query reveal redacted values.
            query.push(" AND EXISTS (SELECT FROM unnest(ARRAY[
                w.label,w.objective,w.feedback,w.message_platform,w.message_group_id,
                w.requester_agent_id::text,w.status::text,a.first_name,a.last_name,a.code,a.job_title,
                w.data->>'_original_demand',w.data->>'objective_blocker',
                w.dispatch_result->>'result',w.execution_result->>'result',
                jsonb_path_query_array(w.messages,'$[*].content')::text,
                jsonb_path_query_array(w.execution_result,'$.messages[*].content')::text
            ]) AS field(value) WHERE field.value ILIKE ")
                .push_bind(format!("%{term}%")).push(")");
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

/// Chat only needs a label. Apply the detail read scope and restrict the
/// reference to the conversation agent without hydrating the Work result.
#[cfg(target_os = "linux")]
pub(crate) async fn message_work_label(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    actor: &crate::core::user::Actor,
    agent: i32,
    id: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    let Some(scope) = Scope::lock(tx, actor.user.id, actor.role_id, &["WORK_ACCESS", "WORK_EDIT"]).await? else {
        return Ok(None);
    };
    let mut query = QueryBuilder::new("SELECT coalesce(w.label,'')");
    scope.visible(&mut query);
    query.push(" AND w.id=").push_bind(id)
        .push(" AND w.agent_id=").push_bind(agent)
        .push(" FOR SHARE OF w,a");
    query.build_query_scalar().fetch_optional(&mut **tx).await
}

pub(super) async fn by_id(
    db: &mut PgConnection,
    scope: Scope,
    id: Uuid,
) -> Result<Option<Value>, sqlx::Error> {
    let mut query = QueryBuilder::new("SELECT to_jsonb(visible) FROM (SELECT ");
    query.push(PROJECTION);
    query.push(", (SELECT t.data#>'{native_tools,effects}' FROM public.work_attempts t
        WHERE t.work_id=w.id AND t.attempt_number=w.attempt_count AND t.worker_id=")
        .push_bind(super::native_text::WORKER)
        .push(" AND w.status IN ('SUCCESS','ERROR') AND t.status=w.status::text
          AND t.finished_at IS NOT NULL AND t.data#>>'{agent_run,driver_code}' IN ('internal','claude_embedded')
          AND t.data#>'{agent_run,attempt_id}'=to_jsonb(t.id)) AS _effects");
    scope.visible(&mut query);
    query.push(" AND w.id=").push_bind(id).push(") visible");
    let Some(mut work) = query.build_query_scalar::<Value>().fetch_optional(&mut *db).await? else {
        return Ok(None);
    };
    super::result_content::hydrate_work(db, id, &mut work).await?;
    let effects = work.as_object_mut().and_then(|row| row.remove("_effects"));
    if let Some(effects) = effects.as_ref().and_then(Value::as_array)
        && let Some(messages) = work.get_mut("execution_result")
            .and_then(|result| result.get_mut("messages")).and_then(Value::as_array_mut)
        && !messages.iter().any(|message| message["type"] == "tool")
    {
        messages.splice(..0, activity::native_tool_messages(effects));
    }
    Ok(Some(public(work)))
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
        let Value::Array(rows) = rows else { return Vec::new() };
        rows.into_iter()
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

pub(super) fn outcome(work: &Value) -> &str {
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

pub(super) fn public(mut work: Value) -> Value {
    for key in ["execution_result", "dispatch_result"] {
        if let Some(fields) = work.get_mut(key).and_then(Value::as_object_mut) {
            fields.remove("native_result");
            fields.remove("native_failure");
        }
    }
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

pub(super) fn redact(value: &mut Value) {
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

/// Live Work descendants and causal delegations for the current Chat window.
/// Bind the authorized room as $1 and the first visible message as $2.
pub(crate) fn room_tree_sql() -> &'static str {
    static SQL: LazyLock<String> = LazyLock::new(|| {
        include_str!("native_read/room_tree.sql").replace(
            "/* visible rounds */",
            crate::app::conversation::activity::ROOM_ROUNDS,
        )
    });
    SQL.as_str()
}
