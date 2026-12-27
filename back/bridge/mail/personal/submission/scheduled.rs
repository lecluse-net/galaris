//! Timed sends are explicit web approvals, never stored sessions. The encrypted
//! envelope is consumed in the same commit as the unique pre-SMTP reservation.
use super::*;
use chrono::{DateTime, Utc};
use crate::core::{authorize, params::crypto::Encryption};
use sqlx::{Postgres, Transaction};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(serde::Serialize, Deserialize)]
struct Envelope {
    draft: Uuid,
    revision: i32,
    user: i32,
    connection: i32,
    role: Option<i32>,
    agent: Option<i32>,
    account: [u8; 32],
    fingerprint: String,
    delivery: Uuid,
    message: String,
    sender: String,
    recipients: Vec<String>,
    mime: String,
}

pub(super) async fn schedule(
    state: &AppState, mut tx: Transaction<'_, Postgres>, actor: &Actor,
    owner: accounts::Owner, account: &Account, reservation: Reservation,
    mail: Message, message: String, when: DateTime<Utc>,
) -> Result<Json<Value>, ApiError> {
    let (draft, revision) = reservation.draft.ok_or_else(invalid)?;
    // A timestamp can pass while the authenticated request is in flight.
    // The usual worker claims overdue drafts after rechecking permissions.
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let agent = match owner { accounts::Owner::Agent(id) => Some(id), _ => None };
    let (sender, recipients, bytes) = mail.into_human_submission(&message);
    let envelope = Envelope {
        draft, revision, user: reservation.user, connection: reservation.connection,
        agent, role: actor.role_id, account: account.fingerprint, fingerprint: reservation.fingerprint,
        delivery: reservation.delivery, message, sender, recipients, mime: STANDARD.encode(bytes),
    };
    let payload = key.encrypt(&serde_json::to_string(&envelope).map_err(|_| invalid())?);
    let saved = sqlx::query("UPDATE public.mail_drafts SET send_at=$5,scheduled_envelope=$6,
        send_state='scheduled',updated_at=now() WHERE id=$1 AND connection_id=$2 AND user_id=$3
        AND revision=$4 AND send_at IS NULL AND NOT EXISTS (SELECT FROM public.mail_personal_submissions
        WHERE connection_id=$2 AND idempotency_key=$7)")
        .bind(draft).bind(envelope.connection).bind(envelope.user).bind(revision)
        .bind(when).bind(payload).bind(format!("draft-{draft}-{revision}"))
        .execute(&mut *tx).await?;
    if saved.rows_affected()!=1 { return Err(conflict()); }
    changed(&mut tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"status":"scheduled","send_at":when})))
}

async fn account(
    tx: &mut Transaction<'_, Postgres>, key: &Encryption, item: &Envelope,
) -> Result<Option<Account>, ApiError> {
    let grants = authorize::lock_granted_codes_in(tx, item.user, item.role, &["MAIL_EDIT","AGENT_MANAGE_ALL"]).await?;
    if !grants.contains("MAIL_EDIT") { return Ok(None); }
    let Some((service, protocol, values)) = crate::app::connection::runtime::scheduled_mail_account(
        tx, item.connection, item.user, item.agent, grants.contains("AGENT_MANAGE_ALL")
    ).await? else { return Ok(None) };
    Ok(Account::configured(service, &protocol, &values, key)
        .filter(|a| a.fingerprint == item.account && a.sender.as_ref() == Some(&item.sender)))
}

pub(in crate::bridge::mail) async fn dispatch(pool: &PgPool, key: &Encryption, id: Uuid) -> Result<(), ApiError> {
    let mut tx = pool.begin().await?;
    let row = sqlx::query_as::<_, (i32,i32,i32,String)>(
        "SELECT user_id,connection_id,revision,scheduled_envelope FROM public.mail_drafts
         WHERE id=$1 AND send_at<=now() FOR UPDATE SKIP LOCKED")
        .bind(id).fetch_optional(&mut *tx).await?;
    let Some((user,connection,revision,payload)) = row else { return Ok(()) };
    let item: Envelope = serde_json::from_str(&key.decrypt(&payload).map_err(|_| invalid())?)
        .map_err(|_| invalid())?;
    if (item.user,item.connection,item.draft,item.revision)!=(user,connection,id,revision) { return Err(invalid()); }
    let current = account(&mut tx, key, &item).await?;
    sqlx::query("UPDATE public.mail_drafts SET scheduled_envelope=NULL,send_at=NULL,send_state=$2 WHERE id=$1")
        .bind(id).bind(if current.is_some() {"uncertain"} else {"blocked"}).execute(&mut *tx).await?;
    let Some(account) = current else { tx.commit().await?; return Ok(()) };
    let reservation = Reservation { delivery:item.delivery, connection, user,
        draft:Some((id,revision)), fingerprint:item.fingerprint };
    let result = json!({"delivery_id":item.delivery,"message_id":item.message,"status":"uncertain"});
    let mime = STANDARD.decode(item.mime).map_err(|_| invalid())?.into();
    let previous = reservation.reserve(&mut tx,&format!("draft-{id}-{revision}"),&result,false).await?;
    tx.commit().await?;
    if previous.is_some() { return Ok(()) }
    let Json(receipt) = deliver(pool,account,reservation,result,item.sender,item.recipients,mime,item.message).await?;
    if receipt["status"]=="error" {
        sqlx::query("UPDATE public.mail_drafts SET send_state='error',revision=revision+1
             WHERE id=$1 AND revision=$2 AND send_state='uncertain'")
            .bind(id).bind(revision).execute(pool).await?;
    }
    Ok(())
}

pub(in crate::bridge::mail::personal) async fn changed(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<(), sqlx::Error> {
    crate::core::websocket::notify(tx, "mail_schedule.wake", None, Value::Null).await
}

pub(crate) async fn serve(state: AppState, shutdown: CancellationToken) {
    let Some(key) = state.encryption.as_deref() else { return };
    let mut clock = crate::app::signals::MAIL_SCHEDULE.clock(Duration::from_secs(5));
    let mut cleanup = tokio::time::interval(Duration::from_secs(300));
    cleanup.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let expire = tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = cleanup.tick() => true,
            _ = clock.tick() => false,
        };
        let _permit = tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            permit = crate::core::health::rollout::admitted() => permit,
        };
        if expire {
            if super::super::cache::expire(&state.pool).await.is_err() {
                tracing::warn!("Mail cache cleanup unavailable");
            }
            continue;
        }
        // Use the database clock. Only dispatch locks a due row and reads its envelope.
        let started = tokio::time::Instant::now();
        let Ok(rows) = sqlx::query_as::<_, (Uuid, i64)>(
            "SELECT id,ceil(extract(epoch FROM greatest(now(),send_at)-now())*1000)::bigint
             FROM public.mail_drafts WHERE send_at IS NOT NULL ORDER BY send_at,id LIMIT 20",
        ).fetch_all(&state.pool).await else {
            tracing::warn!("Mail schedule lookup unavailable");
            clock.retry();
            continue;
        };
        // A due page may leave locked rows or more work behind it.
        if rows.first().is_some_and(|row| row.1 == 0) {
            clock.retry();
        }
        for (id, wait_ms) in rows {
            if wait_ms > 0 {
                clock.after(Duration::from_millis(wait_ms as u64).saturating_sub(started.elapsed()));
                break;
            }
            if shutdown.is_cancelled() { return; }
            if dispatch(&state.pool,key,id).await.is_err() {
                tracing::warn!(%id, "Scheduled mail submission failed");
            }
        }
    }
}
