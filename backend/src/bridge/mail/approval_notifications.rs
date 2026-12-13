//! Deliver prepared Mail decisions to private Chat. A notification never
//! prepares a message, opens SMTP or changes the delivery state.
use crate::{
    app::messenger::{choices, process_choices::Recipient},
    core::authorize,
};
use chrono::{DateTime, Utc};
use sqlx::{PgPool, Postgres, Transaction};
use tokio::time::{Duration, MissedTickBehavior, timeout};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod preview;
#[cfg(test)]
mod tests;

pub(crate) async fn serve(pool: PgPool, shutdown: CancellationToken) {
    let mut timer = tokio::time::interval(Duration::from_secs(30));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _=shutdown.cancelled()=>return,
            _=timer.tick()=>{}
        }
        tokio::select! {
            biased;
            _=shutdown.cancelled()=>return,
            result=timeout(Duration::from_secs(450),tick(&pool))=>{
                if !matches!(result,Ok(Ok(()))) {
                    tracing::warn!("Mail approval notification sweep deferred");
                }
            }
        }
    }
}

async fn tick(pool: &PgPool) -> Result<(), sqlx::Error> {
    // Bound the two queues independently so an unavailable Chat does not
    // prevent the withdrawal of decisions already made in the Mail journal.
    let pending:Vec<Uuid>=sqlx::query_scalar(
        "SELECT id FROM public.mail_outbound_deliveries
         WHERE status='pending_approval' AND raw_message IS NOT NULL AND approval_notified_at IS NULL
           AND (approval_notification_after IS NULL OR approval_notification_after<=statement_timestamp())
         ORDER BY created_at,id LIMIT 20"
    ).fetch_all(pool).await?;
    for id in pending {
        if !matches!(
            timeout(Duration::from_secs(20), attempt(pool, id)).await,
            Ok(Ok(()))
        ) {
            tracing::warn!(%id,"Mail approval notification deferred");
        }
    }
    let finished: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM public.mail_outbound_deliveries
         WHERE status<>'pending_approval' AND approval_notified_at IS NOT NULL
           AND approval_notification_after IS NOT NULL ORDER BY updated_at,id LIMIT 20",
    )
    .fetch_all(pool)
    .await?;
    for id in finished {
        if !matches!(
            timeout(Duration::from_secs(2), withdraw(pool, id)).await,
            Ok(Ok(()))
        ) {
            tracing::warn!(%id,"Mail approval withdrawal deferred");
        }
    }
    Ok(())
}

async fn withdraw(pool: &PgPool, id: Uuid) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let agent=sqlx::query_scalar::<_,Option<i32>>(
        "UPDATE public.mail_outbound_deliveries SET approval_notification_after=NULL,updated_at=clock_timestamp()
         WHERE id=$1 AND status<>'pending_approval' AND approval_notified_at IS NOT NULL
           AND approval_notification_after IS NOT NULL RETURNING agent_id"
    ).bind(id).fetch_optional(&mut *tx).await?.flatten();
    if let Some(agent) = agent {
        choices::expire_mail_approval(&mut tx, agent, id).await?;
    }
    tx.commit().await
}

async fn attempt(pool: &PgPool, id: Uuid) -> Result<(), sqlx::Error> {
    // Commit the retry deadline separately. A crash or rollback of the
    // journal + Chat transaction leaves a bounded retry for another worker.
    let lease:Option<(DateTime<Utc>,Option<i32>,Option<i32>)>=sqlx::query_as(
        "WITH due AS (SELECT id FROM public.mail_outbound_deliveries
          WHERE id=$1 AND status='pending_approval' AND raw_message IS NOT NULL AND approval_notified_at IS NULL
            AND (approval_notification_after IS NULL OR approval_notification_after<=statement_timestamp())
          FOR UPDATE SKIP LOCKED)
         UPDATE public.mail_outbound_deliveries d SET approval_notification_after=clock_timestamp()+interval '60 seconds',
             updated_at=clock_timestamp()
         FROM due WHERE d.id=due.id RETURNING d.approval_notification_after,d.agent_id,d.approver_user_id"
    ).bind(id).fetch_optional(pool).await?;
    let Some((due, Some(agent), Some(user))) = lease else {
        return Ok(());
    };
    let mut tx = pool.begin().await?;
    if !deliver(&mut tx, id, due, agent, user).await? {
        return tx.rollback().await;
    }
    tx.commit().await
}

async fn deliver(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    due: DateTime<Utc>,
    agent: i32,
    user: i32,
) -> Result<bool, sqlx::Error> {
    if !authorize::lock_any(tx, user, None, &["MAIL_EDIT"]).await?
        || !authorize::lock_any(tx, user, None, &["PERMISSION_DECIDE"]).await?
    {
        return Ok(false);
    }
    let global = authorize::lock_any(tx, user, None, &["AGENT_MANAGE_ALL"]).await?;
    let Some(preview)=sqlx::query_as::<_,preview::Preview>(
        "SELECT d.sender_address,d.to_addresses,d.cc_addresses,d.bcc_addresses,d.subject,
            left(d.body,6000) AS body,left(nullif(d.html_body,''),6000) AS html,d.attachment_metadata,
            coalesce(nullif(u.language,''),(SELECT value FROM public.params WHERE name='DEFAULT_LANGUAGE'),'en') AS language
         FROM public.mail_outbound_deliveries d
         JOIN public.agents a ON a.id=d.agent_id AND a.deleted_at IS NULL
         JOIN public.users u ON u.id=d.approver_user_id AND u.is_active
         WHERE d.id=$1 AND d.approval_notification_after=$2 AND d.agent_id=$3 AND u.id=$4
           AND ($5 OR a.user_id=u.id) AND d.status='pending_approval'
           AND d.raw_message IS NOT NULL AND d.approval_notified_at IS NULL
         FOR NO KEY UPDATE OF d FOR SHARE OF a,u"
    ).bind(id).bind(due).bind(agent).bind(user).bind(global).fetch_optional(&mut **tx).await? else {return Ok(false)};
    let Some(recipient) = Recipient::permission_manager(tx, agent, user).await? else {
        return Ok(false);
    };
    let (language, title, body, options) = preview.render();
    recipient
        .ask_mail(tx, id, title, &body, language, options)
        .await
        .map_err(|_| sqlx::Error::Protocol("Private Mail approval unavailable".into()))?;
    sqlx::query("UPDATE public.mail_outbound_deliveries SET approval_notified_at=clock_timestamp(),
        approval_notification_after=clock_timestamp()+interval '60 seconds',updated_at=clock_timestamp()
        WHERE id=$1").bind(id).execute(&mut **tx).await?;
    Ok(true)
}
