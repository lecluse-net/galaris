//! An explicit owner command consumes an authorized receipt once. Neither
//! journal reads nor Dream actions are allowed to dispatch incoming Work.
use super::agent::Plan;
use crate::{
    app::{
        connection::delegated_catalogue::mail_addresses,
        dream::events::{Batch, Engine},
        harness::contracts::InferenceError,
        messenger::inbound_work::{InboundRoom, already_dispatched},
        services::native_capabilities::mail::Read,
        work,
    },
    core::{
        http::{ApiError, AppState},
        params::crypto::Encryption,
        user::Actor,
    },
};
use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/mail/inbound/{receipt_id}/admit", post(admit))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    paused: bool,
}

#[derive(sqlx::FromRow)]
struct Receipt {
    agent: i32,
    owner: i32,
    account: i32,
    message_ref: String,
    authorization_generation: i32,
    authorization_id: Option<Uuid>,
    configuration_fingerprint: String,
    dispatched: bool,
    admitted: bool,
    work_id: Option<Uuid>,
}

impl Receipt {
    fn proof(&self, key: &Encryption, id: Uuid, work: Uuid) -> Result<String, ApiError> {
        let binding = serde_json::to_vec(&(
            id, work, self.agent, self.owner, self.account, &self.message_ref,
            self.authorization_generation, self.authorization_id, &self.configuration_fingerprint,
        )).map_err(|_| ApiError::internal())?;
        Ok(hex::encode(key.authenticate(b"galaris-mail-admission-v1:", &binding)))
    }
}

/// Reuse the account resolver, mailbox boundaries, processing policy and
/// configuration fingerprint of mail_get. Preparing this grant does no IMAP I/O.
async fn authorized(
    tx: &mut Tx<'_>, key: &Encryption, id: Uuid, owner: Option<i32>,
) -> Result<Option<(Receipt, Value)>, ApiError> {
    let identity: Option<(i32, i32, String, String)> = sqlx::query_as(
        "SELECT a.id,c.id,s.code,r.message_ref FROM mail_inbound_receipts r
         JOIN agents a ON a.id=r.agent_id AND a.deleted_at IS NULL
         JOIN connections c ON c.id=r.connection_id AND c.active AND c.agent_id=a.id
         JOIN services s ON s.id=c.service_id
         WHERE r.id=$1 AND r.authorized_at IS NOT NULL AND r.status IN ('authorized','admitted')
           AND ($2::integer IS NULL OR a.user_id=$2) FOR SHARE OF a,c,s",
    ).bind(id).bind(owner).fetch_optional(&mut **tx).await?;
    let Some((agent, account, code, reference)) = identity else { return Ok(None) };
    let Some(email) = mail_addresses(tx, &[account]).await?.remove(&account) else {
        return Ok(None);
    };
    let selector = json!({"service_code":code,"account_email":email,"message_ref":reference});
    match Box::pin(Plan::prepare(tx, key, agent, Read::Get, &selector)).await {
        Ok(plan) if plan.verifies(account, id) => {}
        Err(InferenceError::Storage) => return Err(ApiError::internal()),
        _ => return Ok(None),
    }
    // The Mail grant holds the receipt lock. Read the dispatch proof only
    // now, so a concurrent request observes the winner's committed Work.
    let receipt: Option<Receipt> = sqlx::query_as(
        "SELECT a.id AS agent,a.user_id AS owner,r.connection_id AS account,r.message_ref,
                r.authorization_generation,r.authorization_id,r.configuration_fingerprint,
                r.dispatch_requested AS dispatched,r.status='admitted' AND r.admitted_at IS NOT NULL AS admitted,r.work_id
         FROM mail_inbound_receipts r JOIN agents a ON a.id=r.agent_id
         WHERE r.id=$1 AND a.id=$2 AND r.connection_id=$3 AND r.message_ref=$4
           AND ((r.status='authorized' AND r.admitted_at IS NULL AND r.work_id IS NULL)
             OR (r.status='admitted' AND r.admitted_at IS NOT NULL AND r.dispatch_requested))",
    ).bind(id).bind(agent).bind(account).bind(reference).fetch_optional(&mut **tx).await?;
    let Some(row) = receipt else { return Ok(None) };
    if let Some(approval) = row.authorization_id {
        let valid = sqlx::query_scalar::<_, bool>(
            "SELECT true FROM service_action_authorizations WHERE id=$1 AND agent_id=$2
             AND connection_id=$3 AND capability_name='mail_process' AND status='completed' FOR SHARE",
        ).bind(approval).bind(agent).bind(account).fetch_optional(&mut **tx).await?;
        if valid != Some(true) { return Ok(None); }
    }
    Ok(Some((row, selector)))
}

async fn live_work(tx: &mut Tx<'_>, row: &Receipt) -> Result<Option<Uuid>, ApiError> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM work WHERE id=$1 AND agent_id=$2 AND requester_user_id=$3
         AND deleted_at IS NULL FOR SHARE",
    ).bind(row.work_id).bind(row.agent).bind(row.owner).fetch_optional(&mut **tx).await?)
}

fn unavailable() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Mail admission unavailable")
}

async fn admit(
    State(state): State<AppState>, actor: Actor, headers: HeaderMap,
    Extension(engine): Extension<Engine>, Path(id): Path<Uuid>, Json(request): Json<Request>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let mut tx = state.pool.begin().await?;
    actor.lock_grant(&mut tx, &headers, &["MAIL_EDIT"]).await?;
    actor.lock_grant(&mut tx, &headers, &["WORK_EDIT"]).await?;
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let (row, selector) = authorized(&mut tx, key, id, Some(actor.user.id)).await?.ok_or_else(unavailable)?;
    let response = |work: Uuid| Json(json!({"status":"admitted","work_uri":format!("galaris://work/{work}")}));
    if row.admitted {
        let work = live_work(&mut tx, &row).await?.ok_or_else(unavailable)?;
        tx.commit().await?;
        return Ok((StatusCode::OK, response(work)));
    }
    if row.dispatched || already_dispatched(&mut tx, "mail", InboundRoom {
        agent_id: row.agent, connection_id: row.account, room: &row.message_ref,
    }).await? {
        return Err(ApiError::new(StatusCode::CONFLICT, "Mail dispatch already reserved"));
    }
    let mut batch = Batch::new(Some(Extension(engine)));
    let work = Box::pin(work::admit_mail(&mut tx, &actor, row.agent, &selector, request.paused, key))
        .await.map_err(|error| work::native_router::map_error(error, &headers))?;
    sqlx::query_scalar::<_, Uuid>(
        "UPDATE mail_inbound_receipts SET work_id=$2,dispatch_requested=true,status='admitted',
         admitted_at=clock_timestamp(),updated_at=clock_timestamp(),error=NULL
         WHERE id=$1 AND status='authorized' AND NOT dispatch_requested AND admitted_at IS NULL RETURNING id",
    ).bind(id).bind(work).fetch_one(&mut *tx).await?;
    batch.record_mail(id, row.agent, row.account, &row.proof(key, id, work)?);
    batch.commit(tx).await?;
    Ok((StatusCode::CREATED, response(work)))
}

pub(crate) async fn still_admitted(
    tx: &mut Tx<'_>, key: &Encryption, id: Uuid, agent: i32, account: i32, proof: &str,
) -> Result<bool, ApiError> {
    let Some((row, _)) = authorized(tx, key, id, None).await? else { return Ok(false) };
    if !row.admitted || row.agent != agent || row.account != account { return Ok(false); }
    let Some(work) = live_work(tx, &row).await? else { return Ok(false) };
    Ok(row.proof(key, id, work)? == proof)
}
