//! Text and voice resources use the current execution supervision scope.
//! Recheck it even when a caller already has a URI or a prior receipt.
use crate::app::{
    inference::contracts::InferenceError, services::native_capabilities::resource_owners,
    conversation::execution_port::work::resources::sanitize,
};
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

mod observation;
pub(crate) use observation::Observation;

type Tx<'a> = Transaction<'a, Postgres>;

fn voice(medium: &str) -> Result<bool, InferenceError> {
    match medium {
        "text" => Ok(false),
        "voice" => Ok(true),
        _ => Err(InferenceError::Forbidden),
    }
}

/// Console directory metadata in the caller's current management scope.
/// Search terms are literal here, unlike the agent's pattern search.
pub(crate) async fn browse_rounds(
    tx: &mut Tx<'_>,
    scope: Option<&[i32]>,
    audio: bool,
    id: Option<&str>,
    query: &str,
    offset: usize,
    limit: usize,
) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT jsonb_build_object('id',t.id,'status',t.status,'created_at',t.created_at,'finished_at',t.finished_at,
             'label',CASE WHEN t.voice_session_id IS NULL THEN 'Text' ELSE 'Voice' END ||
             CASE WHEN nullif(r.label,'') IS NOT NULL THEN ' conversation — '||r.label ELSE ' conversation round '||t.id END)
         FROM public.conversation_rounds t JOIN public.messenger_rooms r ON r.id=t.room_id
         JOIN public.connections c ON c.id=r.connection_id
         WHERE ($1::integer[] IS NULL OR c.agent_id=ANY($1)) AND ($2::text IS NULL OR t.id=$2::text::uuid)
           AND ($3='' OR strpos(lower(r.label),lower($3))>0 OR strpos(lower(t.status),lower($3))>0 OR strpos(t.id::text,lower($3))>0
                OR EXISTS(SELECT FROM public.conversation_round_messages p JOIN public.messenger_messages m ON m.id=p.message_id
                     WHERE p.round_id=t.id AND m.connection_id=c.id AND m.messenger_room_id=r.id
                       AND m.deleted_at IS NULL AND strpos(lower(m.text),lower($3))>0))
           AND (t.voice_session_id IS NOT NULL)=$6
         ORDER BY t.created_at DESC,t.id DESC OFFSET $4 LIMIT $5",
    )
    .bind(scope)
    .bind(id)
    .bind(query)
    .bind(i64::try_from(offset).unwrap_or(i64::MAX))
    .bind(i64::try_from(limit).unwrap_or(i64::MAX))
    .bind(audio)
    .fetch_all(&mut **tx)
    .await
}

pub(crate) async fn fetch(
    tx: &mut Tx<'_>,
    agent: i32,
    medium: &str,
    id: Uuid,
) -> Result<Value, InferenceError> {
    let audio = voice(medium)?;
    let owners = resource_owners(tx, agent, "service").await?;
    let mut body = Box::pin(super::inspection::export_medium(
        tx,
        None,
        owners.as_deref(),
        id,
        audio,
    ))
    .await?;
    // The supervision dashboard advances these counters with wall time.
    // Resource receipts must remain stable until an underlying row changes.
    if let Some(timings) = body["work_startup_timings"].as_array_mut() {
        for timing in timings.iter_mut().filter_map(Value::as_object_mut) {
            timing.remove("lifecycle_seconds");
            timing.remove("phase_seconds");
        }
    }
    body["medium"] = medium.into();
    body["resource_uri"] = format!("galaris://{medium}/{id}").into();
    sanitize(&mut body);
    Ok(body)
}

pub(crate) async fn authorize_observation(
    tx: &mut Tx<'_>, agent: i32, medium: &str, ids: &[Uuid],
) -> Result<(), InferenceError> {
    let owners = resource_owners(tx, agent, "service").await?;
    authorize_rounds(tx, None, owners.as_deref(), voice(medium)?, ids).await
}

async fn authorize_rounds(
    tx: &mut Tx<'_>, owner: Option<i32>, members: Option<&[i32]>, voice: bool, ids: &[Uuid],
) -> Result<(), InferenceError> {
    let rows = sqlx::query_scalar::<_, Uuid>(concat!(
        "SELECT r.id ", include_str!("resource_scope.sql"),
        " AND r.id=ANY($3) AND ($4::integer IS NULL OR a.user_id=$4) ORDER BY r.id FOR SHARE OF r,m,c,a"
    ))
    .bind(members).bind(voice).bind(ids).bind(owner)
    .fetch_all(&mut **tx).await.map_err(|_| InferenceError::Storage)?;
    (rows.len() == ids.len()).then_some(()).ok_or(InferenceError::Forbidden)
}

pub(crate) async fn matching(
    tx: &mut Tx<'_>,
    agent: i32,
    medium: &str,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>, InferenceError> {
    let audio = voice(medium)?;
    let owners = match resource_owners(tx, agent, "service").await {
        Err(InferenceError::Forbidden) => return Ok(Vec::new()),
        result => result?,
    };
    let mut rows: Vec<Value> = sqlx::query_scalar(concat!(
        "SELECT jsonb_build_object('id',r.id,'room_id',r.room_id,'room_label',coalesce(m.label,''),
             'room_kind',coalesce(m.kind,''),'medium',$3::text,'status',r.status,'language',r.language,
             'attempt_count',r.attempt_count,'created_at',r.created_at,'finished_at',r.finished_at,
             'resource_uri','galaris://'||$3::text||'/'||r.id::text)
         ", include_str!("resource_scope.sql"), "
           AND ($4::text IS NULL OR m.label ILIKE $4 OR r.status ILIKE $4 OR r.id::text ILIKE $4
                OR EXISTS (SELECT FROM public.conversation_round_messages l
                    JOIN public.messenger_messages e ON e.id=l.message_id
                    WHERE l.round_id=r.id AND e.deleted_at IS NULL AND e.connection_id=c.id
                    AND e.messenger_room_id=m.id AND e.text ILIKE $4))
         ORDER BY r.created_at DESC,r.id DESC OFFSET $5 LIMIT $6 FOR SHARE OF r,m,c,a",
    ))
    .bind(owners)
    .bind(audio)
    .bind(medium)
    .bind((!query.trim().is_empty()).then(|| format!("%{}%", query.trim())))
    .bind(offset.max(0))
    .bind(limit.max(1))
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    rows.iter_mut().for_each(sanitize);
    Ok(rows)
}

#[cfg(test)]
include!("tests/resources/cases.rs");
