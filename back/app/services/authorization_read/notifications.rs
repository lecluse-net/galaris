//! Deliver a pending native decision to its approver's direct Chat. The lease
//! is durable, but a prompt and its link always commit together. This worker
//! never claims, resumes or dispatches the underlying operation.
use super::{Scope, Tx, detail, storage};
use crate::{
    app::{
        harness::contracts::InferenceError, messenger::process_choices::Recipient,
        services::authorization_read_router::titles_for,
    },
    core::{authorize, http::AppState, params::crypto::Encryption},
};
use axum::http::HeaderMap;
use chrono::{DateTime, Utc};
use serde_json::json;
use sqlx::{FromRow, PgConnection, PgPool};
use tokio::time::{Duration, MissedTickBehavior};
use uuid::Uuid;

/// Postgres releases these hints only when the action transaction commits.
/// Recipients reread the durable journal, including after listener recovery.
pub(in crate::app::services) async fn requested(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    crate::core::websocket::notify(db, "approval.request", None, serde_json::Value::Null).await
}

pub(in crate::app::services) async fn changed(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    crate::core::websocket::notify(db, "approval.wake", None, serde_json::Value::Null).await
}

pub(crate) async fn serve(state: AppState) {
    let mut notifications = crate::app::signals::APPROVAL.clock(Duration::from_secs(2));
    let mut reconciliation = tokio::time::interval(Duration::from_secs(30));
    reconciliation.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _=state.shutdown.cancelled()=>break,
            _=reconciliation.tick()=>{
                if super::reconciliation::tick(&state.pool).await.is_err(){
                    tracing::warn!("Authorization reconciliation failed");
                }
            }
            _=notifications.tick()=>{
                if let Some(key) = state.encryption.as_deref() {
                    notifications.deadline(tick(&state.pool, key).await);
                }
            }
        }
    }
}

#[derive(FromRow)]
struct Lease {
    id: Uuid,
    agent: i32,
    reviewer: i32,
    context_key: String,
    due: DateTime<Utc>,
    version: String,
}

async fn tick(pool: &PgPool, key: &Encryption) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    // Keep the short retry interval while any due item could be locked or
    // beyond the first page. Quiet queues need one round trip per deadline.
    let (ids, next): (Vec<Uuid>, Option<DateTime<Utc>>) = sqlx::query_as(
        "WITH pending AS NOT MATERIALIZED (
         SELECT id,created_at,notification_due_at FROM public.service_action_authorizations
         WHERE notification_due_at IS NOT NULL AND status='pending' AND interaction_id IS NULL
           AND (expires_at IS NULL OR expires_at>statement_timestamp())
           AND ((source='mcp' AND runtime='internal') OR (source='runtime' AND runtime='openai_messages')))
         SELECT ARRAY(SELECT id FROM pending WHERE notification_due_at<=statement_timestamp()
                      ORDER BY created_at,id LIMIT 20), (SELECT min(notification_due_at) FROM pending)",
    ).fetch_one(pool).await?;
    for id in ids {
        if attempt(pool, key, id).await.is_err() {
            tracing::warn!(%id,"Authorization notification deferred");
        }
    }
    Ok(next)
}

async fn claim(db: &mut Tx<'_>, id: Uuid) -> Result<Option<Lease>, sqlx::Error> {
    sqlx::query_as(
        "WITH due AS (SELECT id FROM public.service_action_authorizations
         WHERE id=$1 AND notification_due_at<=statement_timestamp() AND status='pending'
           AND interaction_id IS NULL AND (expires_at IS NULL OR expires_at>statement_timestamp())
           AND ((source='mcp' AND runtime='internal') OR (source='runtime' AND runtime='openai_messages'))
         FOR UPDATE SKIP LOCKED)
         UPDATE public.service_action_authorizations a
         SET notification_due_at=clock_timestamp()+interval '60 seconds'
         FROM due WHERE a.id=due.id
         RETURNING a.id,a.agent_id AS agent,a.approver_user_id AS reviewer,a.context_key,
                   a.notification_due_at AS due,a.xmin::text AS version"
    ).bind(id).fetch_optional(&mut **db).await
}

async fn attempt(pool: &PgPool, key: &Encryption, id: Uuid) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let claimed = claim(&mut tx, id).await?;
    tx.commit().await?;
    let Some(lease) = claimed else { return Ok(()) };
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL lock_timeout='3s'")
        .execute(&mut *tx)
        .await?;
    match Box::pin(deliver(&mut tx, key, &lease)).await {
        Ok(true) => tx.commit().await?,
        Ok(false) => tx.rollback().await?,
        Err(_) => {
            tx.rollback().await?;
            sqlx::query("UPDATE public.service_action_authorizations SET notification_failed_at=clock_timestamp()
                WHERE id=$1 AND status='pending' AND interaction_id IS NULL AND notification_due_at=$2 AND xmin::text=$3")
                .bind(id).bind(lease.due).bind(&lease.version).execute(pool).await?;
            tracing::warn!(%id,"Authorization notification failed, lease retained for retry");
        }
    }
    Ok(())
}

async fn deliver(db: &mut Tx<'_>, key: &Encryption, lease: &Lease) -> Result<bool, InferenceError> {
    let user = lease.reviewer;
    // The inference heartbeat takes the room before the round. Pin the
    // owner's room before detail() locks the round and its attempt, so the
    // later participant check cannot wait on a heartbeat waiting on us.
    // Other approvers still receive the standard private delivery.
    let context = lease.context_key.as_str();
    let live = super::live_context(context);
    let work = match live {
        Some(("native-work", id, _)) => Some(id),
        _ => context.strip_prefix("work:").and_then(|id| id.parse().ok()),
    };
    let room = if let Some(("conversation", round, _)) = live {
        sqlx::query_scalar(
            "SELECT m.id FROM conversation_rounds r JOIN messenger_rooms m ON m.id=r.room_id
             WHERE r.id=$1 AND r.requester_user_id=$2 FOR UPDATE OF m",
        )
        .bind(round)
        .bind(user)
        .fetch_optional(&mut **db)
        .await
        .map_err(storage)?
    } else if let Some((session, submission)) = match live {
        Some(("native-deep", session, submission)) => Some((session, submission)),
        _ => super::deep_context(context),
    } {
        sqlx::query_scalar(
            "SELECT m.id FROM deep_sessions s JOIN deep_submissions d ON d.session_id=s.id
             JOIN messenger_rooms m ON m.id=s.room_id
             WHERE s.id=$1 AND d.id=$2 AND s.requester_user_id=$3 AND s.agent_id=$4
             FOR UPDATE OF m",
        )
        .bind(session)
        .bind(submission)
        .bind(user)
        .bind(lease.agent)
        .fetch_optional(&mut **db)
        .await
        .map_err(storage)?
    } else {
        None
    };
    if !authorize::lock_any(db, user, None, &["PERMISSION_DECIDE"])
        .await
        .map_err(storage)?
    {
        return Ok(false);
    }
    let language: String =
        sqlx::query_scalar("SELECT coalesce(language,(SELECT value FROM public.params WHERE name='DEFAULT_LANGUAGE'),'en')
            FROM public.users WHERE id=$1")
            .bind(user)
            .fetch_one(&mut **db)
            .await
            .map_err(storage)?;
    let [title, allow, deny, all, none, once, connection, runtime] = match language.as_str() {
        "fr" => [
            "Demande d’autorisation",
            "Autoriser une fois",
            "Refuser une fois",
            "Toujours autoriser",
            "Toujours interdire",
            "Cette décision concerne uniquement cette action.",
            "Le choix permanent s’applique à cette fonction sur cette connexion.",
            "Le choix permanent s’applique à cet agent et à cette action tant que la configuration du harnais reste identique.",
        ],
        "zh" => [
            "授权请求",
            "允许一次",
            "拒绝一次",
            "始终允许",
            "始终拒绝",
            "此决定仅适用于本次操作。",
            "永久决定适用于此连接上的此功能。",
            "在此代理的运行配置保持不变时，可以为这一操作记住此决定。",
        ],
        _ => [
            "Permission request",
            "Allow once",
            "Deny once",
            "Always allow",
            "Always deny",
            "This decision applies only to this action.",
            "A remembered choice applies to this function on this connection.",
            "A remembered choice applies to this agent and action while its Harness configuration stays the same.",
        ],
    };
    // Use exactly the live proposal proof and safe presentation exposed by
    // the authorization review endpoint. Never copy journal arguments to Chat.
    let Some(review) = Box::pin(detail(
        db,
        Some(key),
        Scope {
            viewer: user,
            manage_all: false,
        },
        lease.id,
        titles_for(Some(&language), &HeaderMap::new()),
        Some(once),
        Some(connection),
        Some(runtime),
        false,
    ))
    .await?
    .filter(|r| {
        r.can_answer && r.summary.agent_id == lease.agent && r.summary.approver_user_id == user
    }) else {
        return Ok(false);
    };
    let Some(recipient) = Recipient::permission_manager(db, lease.agent, user)
        .await
        .map_err(storage)?
    else {
        return Err(InferenceError::Forbidden);
    };
    // Work takes the attempt and approval owner before its room, also
    // when dispatching a directory prompt inline. Keep that lock order.
    let room = if let Some(work) = work {
        crate::app::work::execution::approval_room(db, work, lease.agent, user).await?
    } else {
        room
    };
    let mut options = vec![
        json!({"id":"allow","label":allow}),
        json!({"id":"deny","label":deny}),
    ];
    if review.can_remember {
        options.push(json!({"id":"allow_always","label":all}));
        options.push(json!({"id":"deny_always","label":none}));
    }
    let body = format!(
        "{} · {}\n{}",
        review.summary.capability_name,
        review.summary.preview,
        review.decision_scope.unwrap_or(once)
    );
    let interaction = recipient
        .ask_authorization(db, lease.id, title, &body, &language, json!(options), room)
        .await?;
    // A concurrent decision, expiration, or a worker that reclaimed this
    // lease must cause the entire Chat write to roll back.
    let linked=sqlx::query(
        "WITH linked AS (
           UPDATE public.service_action_authorizations SET interaction_id=$2,
               notification_due_at=NULL,notification_failed_at=NULL
           WHERE id=$1 AND notification_due_at=$3 AND xmin::text=$4 AND status='pending'
             AND interaction_id IS NULL AND decision_source IS NULL AND decided_at IS NULL
             AND (expires_at IS NULL OR expires_at>clock_timestamp())
           RETURNING expires_at
         ) UPDATE public.messenger_interactions i SET expires_at=linked.expires_at FROM linked WHERE i.id=$2"
    ).bind(lease.id).bind(interaction).bind(lease.due).bind(&lease.version)
     .execute(&mut **db).await.map_err(storage)?.rows_affected();
    Ok(linked == 1)
}

#[cfg(test)]
pub(crate) async fn deliver_in_test(db: &mut Tx<'_>, key: &Encryption, id: Uuid) -> Result<(), InferenceError> {
    let lease = claim(db, id).await.map_err(storage)?.ok_or(InferenceError::Forbidden)?;
    assert!(Box::pin(deliver(db, key, &lease)).await?);
    Ok(())
}

#[cfg(test)]
pub(crate) async fn verify(
    pool: &PgPool,
    key: &Encryption,
    id: Uuid,
    second: Uuid,
    role: i32,
    token: i32,
) {
    let count = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM messenger_interactions
        WHERE kind='tool_action_authorization' AND metadata->>'idempotency_key'=$1",
        )
        .bind(format!("authorization:{id}"))
        .fetch_one(pool)
    };
    assert_eq!(count().await.unwrap(), 0);
    // Expiration, a disabled principal and a missing decision privilege all
    // prevent delivery, even if the request itself still exists.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "UPDATE service_action_authorizations SET expires_at=clock_timestamp() WHERE id=$1",
    )
    .bind(id)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(claim(&mut tx, id).await.unwrap().is_none());
    tx.rollback().await.unwrap();
    for (sql, param) in [
        (
            "UPDATE agent_mcp_tokens SET enabled=false WHERE id=$1",
            token,
        ),
        (
            "DELETE FROM role_privileges WHERE role_id=$1 AND privilege_id IN
            (SELECT id FROM privileges WHERE code='PERMISSION_DECIDE')",
            role,
        ),
    ] {
        let mut tx = pool.begin().await.unwrap();
        let lease = claim(&mut tx, id).await.unwrap().unwrap();
        sqlx::query(sql)
            .bind(param)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert!(!Box::pin(deliver(&mut tx, key, &lease)).await.unwrap());
        tx.rollback().await.unwrap();
    }

    // Crash between claim and delivery. A live lease cannot be stolen.
    let mut tx = pool.begin().await.unwrap();
    let first = claim(&mut tx, id).await.unwrap().unwrap();
    tx.commit().await.unwrap();
    attempt(pool, key, id).await.unwrap();
    assert_eq!(count().await.unwrap(), 0);
    sqlx::query(
        "UPDATE service_action_authorizations SET notification_due_at=clock_timestamp(),
        notification_failed_at=clock_timestamp() WHERE id=$1",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert!(!Box::pin(deliver(&mut tx, key, &first)).await.unwrap());
    tx.rollback().await.unwrap();
    // Concurrent first delivery, including a duplicate wake for the same
    // request, must yield two independent choices in a single private room.
    let (a, b, c) = tokio::join!(
        Box::pin(attempt(pool, key, id)),
        Box::pin(attempt(pool, key, id)),
        Box::pin(attempt(pool, key, second))
    );
    a.unwrap();
    b.unwrap();
    c.unwrap();
    let deliveries: (i64, i64, i64) = sqlx::query_as(
        "SELECT count(DISTINCT i.id), count(DISTINCT i.prompt_message_id), count(DISTINCT i.room_id)
         FROM service_action_authorizations a JOIN messenger_interactions i ON i.id=a.interaction_id
         WHERE a.id IN ($1,$2) AND i.status='PENDING'",
    ).bind(id).bind(second).fetch_one(pool).await.unwrap();
    assert_eq!(deliveries, (2, 2, 1));
    attempt(pool, key, id).await.unwrap();
    assert_eq!(count().await.unwrap(), 1);
    // The historical sender could commit a prompt before attaching its ID.
    sqlx::query("UPDATE service_action_authorizations SET interaction_id=NULL,
      notification_due_at=clock_timestamp() WHERE id=$1")
        .bind(id).execute(pool).await.unwrap();
    attempt(pool,key,id).await.unwrap();
    assert_eq!(count().await.unwrap(), 1);
    let valid: bool = sqlx::query_scalar(
        "SELECT a.status='pending' AND a.claimed_at IS NULL AND a.notification_due_at IS NULL
          AND a.notification_failed_at IS NULL AND a.encrypted_arguments IS NOT NULL
          AND i.status='PENDING' AND i.user_id='user:'||a.approver_user_id::text
          AND i.metadata->>'language'='fr' AND i.options->0->>'label'='Autoriser une fois'
          AND (SELECT array_agg(item->>'id' ORDER BY item->>'id') FROM jsonb_array_elements(i.options) item)
              = ARRAY['allow','allow_always','deny','deny_always']
          AND i.expires_at IS NOT DISTINCT FROM a.expires_at
          AND m.direction='outbound' AND m.platform='internal' AND m.text LIKE '%team_list%'
          AND m.text NOT LIKE '%synthetic%' AND m.text NOT LIKE '%search%'
        FROM service_action_authorizations a JOIN messenger_interactions i ON i.id=a.interaction_id
        JOIN messenger_messages m ON m.id::text=i.prompt_message_id WHERE a.id=$1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(valid);
}
