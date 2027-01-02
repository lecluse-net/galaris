//! An explicit owner command consumes an authorized receipt once. Neither
//! journal reads nor Dream actions are allowed to dispatch incoming Work.
use super::agent::{LockedReceipt, Plan};
use crate::{
    app::{
        inference::contracts::InferenceError,
        messenger::inbound_work::{InboundRoom, already_dispatched},
        services::authorization_views,
        work,
    },
    core::{
        authorize,
        http::{ApiError, AppState},
        crypto::Encryption,
        user::Actor,
    },
};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) fn admit_message() -> axum::routing::MethodRouter<AppState> {
    post(admit)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    paused: bool,
}

struct Receipt {
    agent: i32,
    owner: i32,
    account: i32,
    message_ref: String,
    locked: LockedReceipt,
    selector: Value,
}

impl Receipt {
    async fn live_work(&self, tx: &mut Tx<'_>) -> Result<Option<Uuid>, ApiError> {
        let Some(work) = self.locked.work_id else { return Ok(None) };
        let owner = work::lock_mail_work_owner(tx, work, self.agent).await?;
        Ok((owner == Some(self.owner)).then_some(work))
    }

    /// The caller holds the receipt lock. Reserve the Work and bind the
    /// admission proof before either the new Work or its event can be seen.
    async fn dispatch(
        &self,
        tx: &mut Tx<'_>,
        actor: &Actor,
        headers: &HeaderMap,
        key: &Encryption,
        paused: bool,
    ) -> Result<Uuid, ApiError> {
        let room = InboundRoom {
            agent_id: self.agent,
            connection_id: self.account,
            room: &self.message_ref,
        };
        if self.locked.dispatched || already_dispatched(tx, "mail", room).await? {
            return Err(ApiError::new(StatusCode::CONFLICT, "Mail dispatch already reserved"));
        }
        let work = Box::pin(crate::bridge::mail::execution_port::work::admit_mail(tx, actor, self.agent, &self.selector, paused, key))
            .await
            .map_err(|error| crate::bridge::mail::execution_port::work::native_router::map_error(error, headers))?;
        sqlx::query_scalar::<_, Uuid>(
            "UPDATE public.mail_inbound_receipts SET work_id=$2,dispatch_requested=true,status='admitted',
             admitted_at=clock_timestamp(),updated_at=clock_timestamp(),error=NULL
             WHERE id=$1 AND status='authorized' AND NOT dispatch_requested AND admitted_at IS NULL
             RETURNING id",
        )
        .bind(self.locked.id)
        .bind(work)
        .fetch_one(&mut **tx)
        .await?;
        Ok(work)
    }
}

/// Reuse the account resolver, mailbox boundaries, processing policy and
/// configuration fingerprint of mail_get. Preparing this grant does no IMAP I/O.
async fn authorized(
    tx: &mut Tx<'_>, key: &Encryption, id: Uuid, owner: Option<i32>,
) -> Result<Option<Receipt>, ApiError> {
    let identity: Option<(i32, i32, String)> = sqlx::query_as(
        "SELECT a.id,c.id,r.message_ref FROM mail_inbound_receipts r
         JOIN agents a ON a.id=r.agent_id AND a.deleted_at IS NULL
         JOIN connections c ON c.id=r.connection_id AND c.active AND c.agent_id=a.id
         JOIN services s ON s.id=c.service_id
         WHERE r.id=$1 AND r.authorized_at IS NOT NULL AND r.status IN ('authorized','admitted')
           AND ($2::integer IS NULL OR a.user_id=$2) FOR SHARE OF a,c,s",
    ).bind(id).bind(owner).fetch_optional(&mut **tx).await?;
    let Some((agent, account, message_ref)) = identity else { return Ok(None) };
    let plan = Box::pin(Plan::for_admission(tx, key, agent, account, &message_ref, id)).await;
    let (owner, locked, selector) = match plan {
        Ok(current) => current,
        Err(InferenceError::Storage) => return Err(ApiError::internal()),
        _ => return Ok(None),
    };
    if let Some(approval) = locked.authorization_id
        && !authorization_views::lock_completed_mail_processing(tx, approval, agent, account).await?
    {
        return Ok(None);
    }
    Ok(Some(Receipt { agent, owner, account, message_ref, locked, selector }))
}

fn unavailable() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Mail admission unavailable")
}

async fn admit(
    State(state): State<AppState>, actor: Actor, headers: HeaderMap,
    Path(id): Path<Uuid>, Json(request): Json<Request>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let mut tx = state.pool.begin().await?;
    actor.lock_identity(&mut tx, &headers).await?;
    let grants = authorize::lock_granted_codes_in(
        &mut tx,
        actor.user.id,
        actor.role_id,
        &["MAIL_EDIT", "WORK_EDIT"],
    )
    .await?;
    if !grants.contains("MAIL_EDIT") || !grants.contains("WORK_EDIT") {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "The required privilege is no longer available"));
    }
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let row = authorized(&mut tx, key, id, Some(actor.user.id)).await?.ok_or_else(unavailable)?;
    let response = |work: Uuid| Json(json!({"status":"admitted","work_uri":format!("galaris://work/{work}")}));
    if row.locked.admitted {
        let work = row.live_work(&mut tx).await?.ok_or_else(unavailable)?;
        tx.commit().await?;
        return Ok((StatusCode::OK, response(work)));
    }
    let work = row.dispatch(&mut tx, &actor, &headers, key, request.paused).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, response(work)))
}
