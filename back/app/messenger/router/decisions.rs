//! Remembered permission mutations. Agent responsibility, decision and choice
//! are locked in that order. The decision and its Chat invalidation commit together.
use super::*;
use axum::{
    extract::{Path, rejection::JsonRejection},
    routing::{post, put},
};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/messenger/permissions/{id}",
            put(change).delete(revoke),
        )
        .route("/api/messenger/permissions/{id}/answer", post(answer))
}

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid permission request",
    )
}

fn conflict() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "Permission already answered or approver no longer authorized",
    )
}

fn stale() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "Decision changed or manager no longer authorized; reload permissions",
    )
}

fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Permission not found")
}

async fn begin<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
    privilege: &'static str,
) -> Result<Tx<'a>, ApiError> {
    let mut db = state.pool.begin().await?;
    if privilege == "PERMISSION_DECIDE" {
        actor.lock_web_session(&mut db, headers).await?;
    }
    if !authorize::lock_any(&mut db, actor.user.id, actor.role_id, &[privilege]).await? {
        return Err(authorize::missing_privileges(headers, &[privilege]));
    }
    Ok(db)
}

#[derive(sqlx::FromRow)]
struct Decision {
    agent_id: i32,
    approver_user_id: i32,
    allowed: Option<bool>,
    interaction_id: Option<Uuid>,
}

async fn lock(
    db: &mut Tx<'_>,
    id: Uuid,
    user: i32,
    global: bool,
) -> Result<Option<Decision>, sqlx::Error> {
    let agent = sqlx::query_scalar::<_, i32>(
        "SELECT a.id FROM agents a JOIN permission_decisions p ON p.agent_id=a.id
         WHERE p.id=$1 AND p.deleted_at IS NULL AND ($2 OR (a.deleted_at IS NULL AND a.user_id=$3))
         FOR NO KEY UPDATE OF a",
    )
    .bind(id)
    .bind(global)
    .bind(user)
    .fetch_optional(&mut **db)
    .await?;
    let Some(agent) = agent else { return Ok(None) };
    sqlx::query_as(
        "SELECT agent_id,approver_user_id,allowed,interaction_id FROM permission_decisions
        WHERE id=$1 AND agent_id=$2 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(id)
    .bind(agent)
    .fetch_optional(&mut **db)
    .await
}

async fn retire(db: &mut Tx<'_>, id: Uuid, user: i32) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE permission_decisions SET deleted_at=now(),deleted_by=$2,updated_at=now(),updated_by=$2 WHERE id=$1")
        .bind(id).bind(user).execute(&mut **db).await?;
    Ok(())
}

#[derive(Deserialize)]
struct Change {
    allowed: Value,
}

async fn change(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    payload: Result<Json<Change>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let mut db = begin(&state, &actor, &headers, "PERMISSION_DECIDE").await?;
    let allowed = match payload.map_err(|_| invalid())?.0.allowed {
        Value::Bool(value) => value,
        Value::String(value) => query_flag(Some(&value))?.ok_or_else(invalid)?,
        Value::Number(value) if value.as_f64() == Some(1.) => true,
        Value::Number(value) if value.as_f64() == Some(0.) => false,
        _ => return Err(invalid()),
    };
    let user = actor.user.id;
    let record = lock(&mut db, id, user, false)
        .await?
        .filter(|row| row.approver_user_id == user && row.allowed.is_some())
        .ok_or_else(stale)?;
    if record.allowed != Some(allowed) {
        retire(&mut db, id, user).await?;
        sqlx::query("INSERT INTO permission_decisions
            (id,agent_id,permission_key,question,approver_user_id,allowed,answered_at,created_by)
            SELECT $2,agent_id,permission_key,question,$3,$4,clock_timestamp(),$3 FROM permission_decisions WHERE id=$1")
            .bind(id).bind(Uuid::new_v4()).bind(user).bind(allowed).execute(&mut *db).await?;
    }
    db.commit().await?;
    Ok(Json(json!({"accepted":true})))
}

type Prompt = (Option<String>, Option<String>);

async fn changed(db: &mut Tx<'_>, prompt: Prompt) -> Result<(), sqlx::Error> {
    if let (Some(room), Some(message)) = prompt
        && let Ok(room) = Uuid::parse_str(&room)
        && !message.is_empty()
    {
        super::super::notify_chat_message(db, room, &message, false).await?;
    }
    Ok(())
}

async fn revoke(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let mut db = begin(&state, &actor, &headers, "PERMISSION_REVOKE").await?;
    let user = actor.user.id;
    let global = authorize::lock_any(&mut db, user, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    let record = lock(&mut db, id, user, global).await?.ok_or_else(missing)?;
    retire(&mut db, id, user).await?;
    if let Some(interaction) = record.interaction_id
        && let Some(prompt) = sqlx::query_as::<_, Prompt>(
            "UPDATE messenger_interactions SET expires_at=clock_timestamp()
             WHERE id=$1 AND status='PENDING' RETURNING room_id,prompt_message_id",
        )
        .bind(interaction)
        .fetch_optional(&mut *db)
        .await?
    {
        changed(&mut db, prompt).await?;
    }
    db.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Answer {
    option_id: String,
}

async fn answer(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    payload: Result<Json<Answer>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let mut db = begin(&state, &actor, &headers, "PERMISSION_DECIDE").await?;
    let option = payload.map_err(|_| invalid())?.0.option_id;
    if !(1..=100).contains(&option.chars().count()) {
        return Err(invalid());
    }
    resolve(&mut db, id, actor.user.id, option.trim(), None).await?;
    db.commit().await?;
    Ok(Json(json!({"accepted":true})))
}

// A remembered choice has no remote effect. Resolve the persisted option and
// apply it atomically, leaving Python's leased PROCESSING choices untouched.
pub(in crate::app::messenger) async fn resolve(
    db: &mut Tx<'_>,
    id: Uuid,
    user: i32,
    option: &str,
    selected: Option<(Uuid, i32, &str)>,
) -> Result<(), ApiError> {
    let allowed = match option {
        "allow" | "allow_always" => true,
        "deny" | "deny_always" => false,
        _ => return Err(conflict()),
    };
    let record = lock(db, id, user, false)
        .await?
        .filter(|row| row.approver_user_id == user && row.allowed.is_none())
        .ok_or_else(conflict)?;
    let interaction = record.interaction_id.ok_or_else(conflict)?;
    if selected.is_some_and(|(choice, agent, _)| choice != interaction || agent != record.agent_id) {
        return Err(conflict());
    }
    let metadata: Value = sqlx::query_scalar(
        "SELECT metadata - ARRAY['_body_html','_authorization_process_diagram','_reminder_due','_reminder_delays']
         FROM messenger_interactions WHERE id=$1 AND kind='remembered_permission' AND agent_id=$2
         AND (user_id=$3 OR EXISTS (SELECT FROM messenger_users mu JOIN connections c ON c.service_id=mu.service_id
            WHERE c.id=messenger_interactions.connection_id AND c.active AND c.agent_id=$2 AND mu.service_id=messenger_interactions.service_id
            AND mu.external_id=messenger_interactions.user_id AND mu.galaris_user_id=$6 AND mu.deleted_at IS NULL AND NOT mu.is_ai
            FOR SHARE OF c,mu)) AND btrim(room_id)<>'' AND status='PENDING'
         AND metadata->>'permission_decision_id'=$4 AND options @> jsonb_build_array(jsonb_build_object('id',$5::text))
         AND (expires_at IS NULL OR expires_at>clock_timestamp()) FOR UPDATE",
    ).bind(interaction).bind(record.agent_id).bind(format!("user:{user}")).bind(id.to_string())
      .bind(option).bind(user).fetch_optional(&mut **db).await?.ok_or_else(conflict)?;
    if option.ends_with("_always") {
        let key = metadata["always_key"]
            .as_str()
            .filter(|s| (1..=512).contains(&s.chars().count()))
            .ok_or_else(conflict)?;
        let question = metadata["always_question"]
            .as_str()
            .filter(|s| (1..=4000).contains(&s.chars().count()))
            .ok_or_else(conflict)?;
        sqlx::query("INSERT INTO permission_decisions(id,agent_id,permission_key,question,approver_user_id,allowed,answered_at,created_by)
            VALUES($1,$2,$3,$4,$5,$6,clock_timestamp(),$5)
            ON CONFLICT(agent_id,permission_key) WHERE deleted_at IS NULL DO UPDATE
            SET question=$4,approver_user_id=$5,allowed=$6,answered_at=excluded.answered_at,updated_by=$5,updated_at=now()")
            .bind(Uuid::new_v4()).bind(record.agent_id).bind(key).bind(question).bind(user).bind(allowed)
            .execute(&mut **db).await?;
        retire(db, id, user).await?;
    }
    sqlx::query("UPDATE permission_decisions SET allowed=$2,answered_at=clock_timestamp(),updated_at=now(),updated_by=$3 WHERE id=$1")
        .bind(id).bind(allowed).bind(user).execute(&mut **db).await?;
    crate::core::websocket::notify(db, "approval.wake", None, serde_json::Value::Null).await?;
    let payload = json!({"interaction_id":interaction,"kind":"remembered_permission","option_id":option,"metadata":metadata,"text":selected.map(|(_,_,label)|label)});
    let prompt = sqlx::query_as::<_, Prompt>(
        "UPDATE messenger_interactions SET status='RESOLVED',
        resolution=$2,resolved_at=clock_timestamp(),processing_token=NULL,processing_expires_at=NULL
        WHERE id=$1 AND status='PENDING' AND (expires_at IS NULL OR expires_at>clock_timestamp())
        RETURNING room_id,prompt_message_id",
    )
    .bind(interaction)
    .bind(payload)
    .fetch_optional(&mut **db)
    .await?
    .ok_or_else(conflict)?;
    changed(db, prompt).await?;
    Ok(())
}
