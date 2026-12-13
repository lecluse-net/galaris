//! Shared journal while Python still produces approvals for other domains.
//! Historical rows remain visible after a connection, policy or owner changes.
//! Reading a summary never attests to the current authority to dispatch it.

use super::*;
use serde_json::json;
use std::sync::LazyLock;
mod decision;

pub(in crate::app::services) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/services/action-authorizations/{id}",
            get(decision::detail),
        )
        .route(
            "/api/services/action-authorizations/{id}/answer",
            post(decision::answer),
        )
        .route("/api/services/action-authorizations", get(list))
        .route(
            "/api/services/action-authorizations/{id}/cancel",
            post(cancel),
        )
}

static LABELS: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("coexist/titles.json")).expect("approval labels")
});

const RUNTIME_ACTIONS: &[(&str, &str)] = &[
    ("command", "runtime_command"),
    ("terminal", "runtime_command"),
    ("shell", "runtime_command"),
    ("bash", "runtime_command"),
    ("item/commandexecution/requestapproval", "runtime_command"),
    ("write_file", "runtime_files"),
    ("edit_file", "runtime_files"),
    ("write", "runtime_files"),
    ("edit", "runtime_files"),
    ("apply_patch", "runtime_files"),
    ("item/filechange/requestapproval", "runtime_files"),
    ("read_file", "runtime_read"),
    ("read", "runtime_read"),
];

fn native_action(name: &str, service: &str, calendar: bool, messenger: bool) -> bool {
    if name.starts_with("calendar_") {
        return service == "calendar" || calendar;
    }
    if name.starts_with("messenger_") {
        return messenger;
    }
    if service == "galaris" {
        return matches!(
            name,
            "goal_update_suivi" | "goal_run_now" | "work_run" | "work_stop"
        ) || name.starts_with("process_");
    }
    if name.starts_with("file_") {
        return service == "file_sharing";
    }
    name.split_once('_')
        .is_some_and(|(family, _)| family == service)
}

fn title(labels: &Value, row: &Value) -> String {
    let name = row["capability_name"].as_str().unwrap_or_default();
    let kind = row["capability_kind"].as_str().unwrap_or_default();
    let label = |key: &str| labels[key].as_str().unwrap_or_default();
    match row["source"].as_str() {
        Some("domain") if matches!(name, "mail_send" | "mail_reply" | "mail_forward") => {
            label("send_mail").into()
        }
        Some("runtime") => {
            let code = RUNTIME_ACTIONS
                .iter()
                .find(|(action, _)| action.eq_ignore_ascii_case(name))
                .map_or("runtime_other", |(_, key)| *key);
            let runtime = match row["runtime"].as_str() {
                Some("openai_messages") => "OpenAI Messages",
                Some("codex") => "Codex",
                Some("hermes") => "Hermès",
                Some("claude_agent") => "Claude Agent",
                Some("deepseek_harness") => "DeepSeek Harness",
                _ => label("runtime_generic"),
            };
            label(code)
                .replace("${runtime}", runtime)
                .replace("${function}", name)
        }
        Some("mcp") => {
            if kind == "tool" && name == "mail_process" {
                return label("process_mail").into();
            }
            if kind == "tool"
                && let Some(code) = row["service_code"].as_str()
                && native_action(
                    name,
                    code,
                    row["calendar"] == true,
                    row["messenger"] == true,
                )
                && let Some(action) = labels["actions"][name].as_str()
            {
                return action.to_owned();
            }
            let key = match kind {
                "resource" => "external_resource",
                "prompt" => "external_prompt",
                _ => "external_tool",
            };
            let service = row["service_label"].as_str().map_or_else(
                || label("unknown_service").to_owned(),
                |label| format!("« {label} »"),
            );
            label(key)
                .replace("${service}", &service)
                .replace("${function}", name)
        }
        _ => label("unknown_action").into(),
    }
}

fn matching_names(labels: &Value, needle: &str) -> Vec<String> {
    if needle.is_empty() {
        return Vec::new();
    }
    let matches = |label: &Value| {
        label
            .as_str()
            .is_some_and(|s| s.to_lowercase().contains(needle))
    };
    labels["actions"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, text)| matches(text))
        .map(|(name, _)| name.clone())
        .chain(
            RUNTIME_ACTIONS
                .iter()
                .filter(|(_, key)| matches(&labels[*key]))
                .map(|(name, _)| name.to_string()),
        )
        .collect()
}

const FILTERS: &str = "
    FROM public.service_action_authorizations r
    JOIN public.agents a ON a.id=r.agent_id
    WHERE ($1 OR r.approver_user_id=$2 OR (a.user_id=$2 AND a.deleted_at IS NULL))
      AND ($3::integer IS NULL OR r.agent_id=$3)
      AND ($4::text IS NULL OR r.status=$4)
      AND ($4 IS DISTINCT FROM 'pending' OR r.expires_at IS NULL OR r.expires_at>now())
      AND ($5='' OR strpos(lower(r.preview),$5)>0 OR strpos(lower(r.capability_name),$5)>0
           OR strpos(lower(r.runtime),$5)>0 OR lower(r.capability_name)=ANY($6::text[]))";

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<ListQuery>,
) -> Result<Json<Value>, ApiError> {
    let (mut db, scope) = authorize_reader(&state, &actor, &headers).await?;
    if !(1..=500).contains(&query.limit)
        || query.q.chars().count() > 500
        || query.q.contains('\0')
        || query.status.as_ref().is_some_and(|s| s.contains('\0'))
        || query.offset > i64::MAX as usize
    {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid authorization filters",
        ));
    }
    let labels = &LABELS[language_text(&actor, &headers, ["en", "fr", "zh"])];
    let needle = query.q.trim().to_lowercase();
    let names = matching_names(labels, &needle);
    let total: i64 = sqlx::query_scalar(&format!("SELECT count(*) {FILTERS}"))
        .bind(scope.manage_all)
        .bind(scope.viewer)
        .bind(query.agent_id)
        .bind(&query.status)
        .bind(&needle)
        .bind(&names)
        .fetch_one(&mut *db)
        .await?;
    let sql = format!("WITH page AS (
        SELECT r.id,r.agent_id,r.approver_user_id,r.source,r.capability_kind,r.capability_name,
            r.runtime,r.status,r.preview,r.decision_source,r.created_at,r.expires_at,
            r.decided_at,r.claimed_at,r.finished_at,r.notification_failed_at IS NOT NULL AS notification_failed,
            r.runtime_permission_id IS NOT NULL OR COALESCE(r.decision_source='human' AND
              r.policy_source='connection' AND r.mode IN ('enabled','disabled'),false) AS remembered,
            r.service_id
        {FILTERS} ORDER BY r.created_at DESC,r.id LIMIT $7 OFFSET $8
    ) SELECT (to_jsonb(page)-'service_id') || jsonb_build_object(
        'service_code',s.code,'service_label',s.label,
        'calendar',jsonb_typeof(s.calendar_config)='object',
        'messenger',s.messenger_config->>'service'='mail' OR s.messenger_config->>'service'=ANY($9::text[]),
        'selected_option_id',CASE WHEN page.decision_source='human' AND page.decided_at IS NOT NULL
            THEN (CASE WHEN page.status='denied' THEN 'deny' ELSE 'allow' END)
              || (CASE WHEN page.remembered THEN '_always' ELSE '' END) END)
        FROM page LEFT JOIN public.services s ON s.id=page.service_id ORDER BY page.created_at DESC,page.id");
    let channels = crate::app::services::management_read::configured_channels(&mut db).await?;
    let mut items = sqlx::query_scalar::<_, Value>(&sql)
        .bind(scope.manage_all)
        .bind(scope.viewer)
        .bind(query.agent_id)
        .bind(query.status)
        .bind(needle)
        .bind(names)
        .bind(query.limit as i64)
        .bind(query.offset as i64)
        .bind(channels)
        .fetch_all(&mut *db)
        .await?;
    db.commit().await?;
    for row in &mut items {
        row["title"] = json!(title(labels, row));
        let fields = row.as_object_mut().ok_or_else(ApiError::internal)?;
        for key in ["service_code", "service_label", "calendar", "messenger"] {
            fields.remove(key);
        }
    }
    Ok(Json(json!({"items":items, "total":total})))
}

async fn cancel(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    actor.require_web_session(&headers)?;
    let mut db = state.pool.begin().await?;
    let scope = authorize_revoker(&mut db, &actor, &headers).await?;
    // Take locks in the same order as the human answer path (agent, user, action).
    let (active, owner) = sqlx::query_as::<_, (bool, i32)>(
        "SELECT a.deleted_at IS NULL, a.user_id FROM public.agents a
         JOIN public.service_action_authorizations r ON r.agent_id=a.id
         WHERE r.id=$1 AND ($2 OR (a.user_id=$3 AND a.deleted_at IS NULL))
         FOR NO KEY UPDATE OF a",
    )
    .bind(id)
    .bind(scope.manage_all)
    .bind(scope.viewer)
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(|| not_found(&headers))?;
    actor.lock_web_session(&mut db, &headers).await?;
    if !authorize::lock_any(&mut db, scope.viewer, actor.role_id, REVOKE).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Permission revocation denied",
        ));
    }
    if owner != scope.viewer
        && !authorize::lock_any(&mut db, scope.viewer, actor.role_id, &["AGENT_MANAGE_ALL"]).await?
    {
        return Err(not_found(&headers));
    }
    if !active {
        return Err(cancellation_closed(&headers));
    }
    let changed = sqlx::query(
        "UPDATE public.service_action_authorizations SET status='invalidated',
           cancelled_by_user_id=$2,cancelled_at=statement_timestamp(),finished_at=statement_timestamp(),
           wake_due_at=statement_timestamp(),encrypted_arguments=NULL,notification_due_at=NULL
         WHERE id=$1 AND status IN ('pending','approved')"
    ).bind(id).bind(scope.viewer).execute(&mut *db).await?;
    if changed.rows_affected() != 1 {
        return Err(cancellation_closed(&headers));
    }
    crate::app::messenger::choices::sync_authorizations(&mut db, Some(id)).await?;
    db.commit().await?;
    Ok(Json(json!({"cancelled":true})))
}
