//! Launch human Work submitted for immediate execution. The CREATE row is the
//! durable queue entry. The normal launch transaction still owns every lease,
//! budget reservation, dispatch and inference identity.
use super::{
    Encryption, InferenceError, LaunchError, ModelSetting, Tx, WORKER, authorize, json, launch_draft_in,
};
use sqlx::{Acquire, PgPool};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(in crate::app::orchestration::work) mod coexist;
pub(super) use coexist::adopt;

const BLOCKED: &str =
    "Automatic launch unavailable. Check permissions and configuration before resuming.";

pub(super) fn blocked_messages() -> Vec<&'static str> {
    [ModelSetting::Profile, ModelSetting::Standard, ModelSetting::High, ModelSetting::Low]
        .into_iter().flat_map(ModelSetting::messages).chain([BLOCKED]).collect()
}

const ELIGIBLE: &str = "w.status='CREATE' AND w.attempt_count=0
    AND (w.lease_owner=$1 OR (w.lease_owner IS NULL AND w.revision=1
      AND w.data#>'{native_initial,coexist}' IS NOT NULL AND w.lifecycle_timing->>'state'='queue'))
    AND w.data ? 'native_initial' AND w.lease_token IS NULL AND w.lease_expires_at IS NULL
    AND w.deleted_at IS NULL AND NOT w.cancel_requested AND NOT w.paused
    AND w.next_attempt_at IS NULL AND NOT (w.data ? 'pause_reasons')
    AND w.requester_user_id=w.created_by AND w.agent_id IS NOT NULL AND NOT w.ai
    AND w.parent_id IS NULL AND w.source_work_id IS NULL AND w.goal_id IS NULL
    AND w.messenger_message_id IS NULL AND w.messenger_connection_id IS NULL
    AND NOT EXISTS (SELECT FROM public.conversation_work_links l WHERE l.work_id=w.id)";

pub(crate) async fn serve_initial(
    pool: PgPool,
    encryption: Option<Arc<Encryption>>,
    shutdown: CancellationToken,
) {
    // Rotate even when the head agent is at capacity. Never keep locks on
    // other submissions while resolving a model or reserving a slot.
    let mut clock = crate::app::signals::SUBMISSION.clock(Duration::from_secs(1));
    let mut cursor = None;
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            _ = async {
                clock.tick().await;
                match candidates(&pool, cursor).await {
                    Ok(ids) => {
                        if !ids.is_empty() { clock.retry(); }
                        cursor=ids.last().copied();
                        for (_, id) in ids {
                            if shutdown.is_cancelled() {break;}
                            if let Err(error)=claim(&pool, id, encryption.as_deref()).await {
                                tracing::warn!(work_id=%id, ?error, "Initial Work reservation deferred");
                            }
                        }
                    }
                    Err(error)=>{clock.retry(); tracing::warn!(sqlstate=?error.as_database_error().and_then(|e|e.code()), "Could not read initial Work submissions")},
                }
            } => {}
        }
    }
}

type Position = (chrono::DateTime<chrono::Utc>, Uuid);
pub(in crate::app::orchestration::work) async fn candidates(
    pool: &PgPool,
    cursor: Option<Position>,
) -> Result<Vec<Position>, sqlx::Error> {
    let (created, id) = cursor.unzip();
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT w.created_at,w.id FROM public.work w WHERE {ELIGIBLE}
         ORDER BY ((w.created_at,w.id) <= ($2::timestamptz,$3::uuid)),w.created_at,w.id LIMIT 10"
    )))
    .bind(WORKER)
    .bind(created)
    .bind(id)
    .fetch_all(pool)
    .await
}

pub(super) async fn authorize_project(
    tx: &mut Tx<'_>,
    user: i32,
    role: Option<i32>,
    task: i32,
) -> Result<(), LaunchError> {
    if !authorize::lock_any(tx, user, role, &["PROJECT_EDIT"]).await?
        || !crate::app::project::lock_editable_task(tx, user, task).await?
    {
        return Err(LaunchError::Forbidden);
    }
    Ok(())
}

pub(in crate::app::orchestration::work) async fn claim(
    pool: &PgPool,
    id: Uuid,
    encryption: Option<&Encryption>,
) -> Result<bool, LaunchError> {
    let mut tx = pool.begin().await?;
    let Some((user, editor, mut ticket, unowned, language)) =
        sqlx::query_as::<_, (i32, Option<i32>, serde_json::Value,bool, String)>(sqlx::AssertSqlSafe(format!(
            "SELECT w.requester_user_id,w.updated_by,w.data->'native_initial',w.lease_owner IS NULL,
                    coalesce(w.data->>'language','en') FROM public.work w
         WHERE {ELIGIBLE} AND w.id=$2 FOR NO KEY UPDATE OF w SKIP LOCKED"
        )))
        .bind(WORKER)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(false);
    };
    if unowned {
        let Some(role) = coexist::role(id, user, &ticket, encryption) else {
            return Ok(false);
        };
        if !adopt(&mut tx, id, user).await? {
            return Ok(false);
        }
        ticket = json!({"user":user,"role":role});
    }
    let mut reservation = tx.begin().await?;
    let result = async {
        let role = serde_json::from_value::<Option<i32>>(ticket["role"].clone())
            .map_err(|_| LaunchError::Forbidden)?;
        if editor != Some(user) || ticket != json!({"user":user,"role":role}) {
            return Err(LaunchError::Forbidden);
        }
        let scope = crate::app::orchestration::work::native_read::Scope::lock(
            &mut reservation, user, role, &["WORK_EDIT"],
        )
        .await?
        .ok_or(LaunchError::Forbidden)?;
        Box::pin(launch_draft_in(
            pool,
            &mut reservation,
            id,
            (user, role),
            scope.global,
            None,
            encryption,
        ))
        .await
    }
    .await;
    match result {
        Ok(_) => {
            reservation.commit().await?;
            tx.commit().await?;
            Ok(true)
        }
        Err(LaunchError::Conflict) => Ok(false),
        Err(
            error @ (LaunchError::Storage(_) | LaunchError::Inference(InferenceError::Storage)),
        ) => Err(error),
        Err(error) => {
            // Roll back any partial admission. Preserve the editable draft
            // and require an explicit human resume after a lasting refusal.
            reservation.rollback().await?;
            let feedback = error.missing_model().map(|setting| setting.message(&language)).unwrap_or(BLOCKED);
            sqlx::query(
                "UPDATE public.work SET paused=true,revision=revision+1,updated_at=clock_timestamp(),
                 feedback=coalesce(feedback,$2),
                 data=(data-'native_initial')||jsonb_build_object('pause_reasons',jsonb_build_array('user'))
                 WHERE id=$1"
            ).bind(id).bind(feedback).execute(&mut *tx).await?;
            crate::core::websocket::notify(&mut tx, "task.update", None, json!({"id":id})).await?;
            tx.commit().await?;
            Ok(false)
        }
    }
}
