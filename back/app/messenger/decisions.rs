//! Remembered permission mutations. Agent responsibility, decision and choice
//! are locked in that order. The decision and its Chat invalidation commit together.
use crate::core::http::ApiError;
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

pub(super) struct Search<'a> {
    pub agent: Option<i32>,
    pub query: &'a str,
    pub pending: Option<bool>,
    pub allowed: Option<bool>,
    pub limit: i64,
    pub offset: i64,
}

pub(super) async fn page(
    db: &mut Tx<'_>,
    user: i32,
    global: bool,
    filters: Search<'_>,
) -> Result<Value, sqlx::Error> {
    sqlx::query_scalar(include_str!("decisions/permissions.sql"))
        .bind(user)
        .bind(global)
        .bind(filters.agent)
        .bind(filters.query.trim().to_lowercase())
        .bind(filters.pending)
        .bind(filters.allowed)
        .bind(filters.limit)
        .bind(filters.offset)
        .fetch_one(&mut **db)
        .await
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

type Prompt = (Option<String>, Option<String>);

async fn changed(db: &mut Tx<'_>, prompt: Prompt) -> Result<(), sqlx::Error> {
    if let (Some(room), Some(message)) = prompt
        && let Ok(room) = Uuid::parse_str(&room)
        && !message.is_empty()
    {
        super::notify_chat_message(db, room, &message, false).await?;
    }
    Ok(())
}

pub(super) async fn change(
    db: &mut Tx<'_>,
    id: Uuid,
    user: i32,
    allowed: bool,
) -> Result<(), ApiError> {
    let record = lock(db, id, user, false)
        .await?
        .filter(|row| row.approver_user_id == user && row.allowed.is_some())
        .ok_or_else(stale)?;
    if record.allowed != Some(allowed) {
        sqlx::query(
            "WITH retired AS (
               UPDATE public.permission_decisions
               SET deleted_at=now(),deleted_by=$2,updated_at=now(),updated_by=$2
               WHERE id=$1 RETURNING agent_id,permission_key,question
             )
             INSERT INTO public.permission_decisions
               (id,agent_id,permission_key,question,approver_user_id,allowed,answered_at,created_by)
             SELECT gen_random_uuid(),agent_id,permission_key,question,$2,$3,clock_timestamp(),$2
             FROM retired",
        )
        .bind(id)
        .bind(user)
        .bind(allowed)
        .execute(&mut **db)
        .await?;
    }
    Ok(())
}

pub(super) async fn revoke(
    db: &mut Tx<'_>,
    id: Uuid,
    user: i32,
    global: bool,
) -> Result<(), ApiError> {
    let record = lock(db, id, user, global).await?.ok_or_else(missing)?;
    retire(db, id, user).await?;
    if let Some(interaction) = record.interaction_id
        && let Some(prompt) = sqlx::query_as::<_, Prompt>(
            "UPDATE messenger_interactions SET expires_at=clock_timestamp()
             WHERE id=$1 AND status='PENDING' RETURNING room_id,prompt_message_id",
        )
        .bind(interaction)
        .fetch_optional(&mut **db)
        .await?
    {
        changed(db, prompt).await?;
    }
    Ok(())
}

// A remembered choice has no remote effect. Resolve the persisted option and
// apply it atomically, leaving Python's leased PROCESSING choices untouched.
pub(super) async fn resolve(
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
    if selected.is_some_and(|(choice, agent, _)| choice != interaction || agent != record.agent_id)
    {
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
