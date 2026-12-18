//! Internal v1 admission, observation and control. The caller owns its business
//! transaction. InferenceStore is the only queue and the only lease authority.

use crate::{
    app::llm::store::{self, InferenceAuthority, InferenceStore, StoreError},
    core::{params::crypto::Encryption, user::Actor},
};
use axum::http::HeaderMap;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

mod control;
mod direct;
pub(crate) mod media;
mod observe;
mod owned;
mod profile;
pub(crate) use profile::Profile;
pub(crate) use store::managed;
pub(crate) mod wire;
pub(crate) use control::{command, respond};
pub(crate) use direct::{bind_identity, recheck_grant};
pub(crate) use observe::{get, observe};
pub(crate) use owned::{matches_owned_input, submit_owned, submit_owned_in};
#[cfg(test)]
mod benchmark;
#[cfg(test)]
mod tests;

pub(crate) struct Context<'a> {
    pub pool: &'a PgPool,
    pub actor: &'a Actor,
    pub key: Option<&'a Encryption>,
}

type Tx<'a> = Transaction<'a, Postgres>;
type Code = &'static str;

fn problem(code: &str) -> Value {
    let code = match code {
        "invalid_request"
        | "unsupported_version"
        | "unsupported"
        | "forbidden"
        | "not_found"
        | "conflict"
        | "stale_revision"
        | "wait_closed"
        | "cursor_expired"
        | "unavailable"
        | "quota"
        | "budget_exhausted"
        | "deadline"
        | "provider"
        | "protocol"
        | "invalid_output"
        | "storage"
        | "effect_unknown"
        | "outcome_unknown"
        | "subscription_denied"
        | "model_not_found"
        | "request_limit"
        | "output_retries_exhausted" => code,
        _ => "unavailable",
    };
    let recovery = match code {
        "stale_revision" | "cursor_expired" | "wait_closed" => "refresh",
        "storage" | "unavailable" => "same_request",
        "effect_unknown" | "outcome_unknown" => "reconcile",
        _ => "none",
    };
    json!({"code":code,"message":match code{
        "stale_revision"=>"Execution has changed.",
        "forbidden"=>"Access denied.",
        "not_found"=>"Execution not found.",
        "cursor_expired"=>"Refresh the execution snapshot.",
        "conflict"=>"The request conflicts with an earlier decision.",
        "storage"=>"Execution storage is unavailable.",
        "wait_closed"=>"The interaction is no longer available.",
        "unsupported"=>"The selected driver cannot honor the request.",
        "protocol"=>"The driver returned an invalid event stream.",
        _=>"The execution request could not be completed.",
    },"recovery":recovery})
}

fn failure(request_id: Uuid, code: Code) -> wire::Error {
    wire::Error::failure(request_id, code, None)
}

fn storage(_: sqlx::Error) -> Code {
    "storage"
}
fn error(e: StoreError) -> Code {
    match e {
        StoreError::NotFound => "not_found",
        StoreError::InvalidRequest(_) => "invalid_request",
        StoreError::Conflict("cursor_expired") => "cursor_expired",
        StoreError::Conflict(_) | StoreError::LostLease => "conflict",
        StoreError::Admission(e) => e.inference_error().code(),
        StoreError::Database(_) => "storage",
    }
}

fn id(value: &Value) -> Result<Uuid, Code> {
    value
        .as_str()
        .and_then(|v| v.parse().ok())
        .filter(|v: &Uuid| !v.is_nil())
        .ok_or("invalid_request")
}

struct Intent {
    key: Uuid,
    hash: String,
}

fn fingerprint(request: &Value) -> [u8; 32] {
    // JSON object order may change in transit. Array order carries meaning,
    // including the chronology of prompts and the order of answer parts.
    let mut normalized = request.clone();
    normalized.sort_all_objects();
    Sha256::digest(normalized.to_string()).into()
}

impl Intent {
    fn new(user: i32, domain: &str, request_id: Uuid, request: &Value) -> Self {
        Self {
            key: Uuid::new_v5(
                &request_id,
                format!("galaris.execution.v1:{domain}:{user}").as_bytes(),
            ),
            hash: hex::encode(fingerprint(request)),
        }
    }

    async fn lookup(&self, tx: &mut Tx<'_>) -> Result<Option<Value>, Code> {
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended('execution:'||$1::uuid::text,0))",
        )
        .bind(self.key)
        .execute(&mut **tx)
        .await
        .map_err(storage)?;
        let prior: Option<(String, Value)> =
            sqlx::query_as("SELECT fingerprint,receipt FROM llm_execution_receipts WHERE id=$1")
                .bind(self.key)
                .fetch_optional(&mut **tx)
                .await
                .map_err(storage)?;
        match prior {
            Some((hash, receipt)) if hash == self.hash => Ok(Some(receipt)),
            Some(_) => Err("conflict"),
            None => Ok(None),
        }
    }

    async fn record(&self, tx: &mut Tx<'_>, run: Uuid, response: &Value) -> Result<(), Code> {
        sqlx::query("INSERT INTO llm_execution_receipts(id,inference_id,fingerprint,receipt) VALUES($1,$2,$3,$4)")
            .bind(self.key).bind(run).bind(&self.hash).bind(response).execute(&mut **tx).await.map_err(storage)?;
        Ok(())
    }
}

fn admission(request: &wire::Submit, run: Uuid) -> Result<wire::Admission, Code> {
    wire::Admission::try_from(
        json!({"type":"admission","version":1,"request_id":request.request_id(),
        "execution_id":run,"revision":1,"level":request["level"],
        "state":if request["start"]=="prepared" {"prepared"} else {"queued"}}),
    )
}

const DIRECT_PRIVILEGES: &[&str] = &["LLM_API_ACCESS"];

async fn direct_grant(ctx: &Context<'_>, tx: &mut Tx<'_>) -> Result<(), Code> {
    ctx.actor
        .lock_grant(tx, &HeaderMap::new(), DIRECT_PRIVILEGES)
        .await
        .map_err(|_| "forbidden")
}

pub(crate) enum AdmissionContext<'a, 'db> {
    Direct(&'a Context<'a>),
    Profile(Profile<'a, 'db>),
}

impl<'a, 'db> From<&'a Context<'a>> for AdmissionContext<'a, 'db> {
    fn from(ctx: &'a Context<'a>) -> Self {
        Self::Direct(ctx)
    }
}

impl<'a, 'db> From<Profile<'a, 'db>> for AdmissionContext<'a, 'db> {
    fn from(profile: Profile<'a, 'db>) -> Self {
        Self::Profile(profile)
    }
}

pub(crate) async fn submit<'a, 'db: 'a>(
    ctx: impl Into<AdmissionContext<'a, 'db>>,
    request: wire::Submit,
) -> Result<wire::Admission, wire::Error> {
    match (ctx.into(), request["level"].as_str()) {
        (AdmissionContext::Direct(ctx), Some("llm_call" | "agent_call")) => {
            submit_direct(ctx, &request).await
        }
        (AdmissionContext::Profile(profile), Some("agent_run")) => profile.admit(&request).await,
        _ => Err("forbidden"),
    }
    .map_err(|code| failure(request.request_id(), code))
}

async fn submit_direct(ctx: &Context<'_>, request: &wire::Submit) -> Result<wire::Admission, Code> {
    let intent = Intent::new(ctx.actor.user.id, "direct", request.request_id(), request);
    // Model preparation may acquire a pool connection. Do not retain a
    // transaction across it, and serialize a second time before admission.
    {
        let mut tx = ctx.pool.begin().await.map_err(storage)?;
        direct_grant(ctx, &mut tx).await?;
        if let Some(receipt) = intent.lookup(&mut tx).await? {
            return wire::Admission::try_from(receipt);
        }
        tx.commit().await.map_err(storage)?;
    }
    let run = Uuid::new_v4();
    let (mut frozen, authority, deadline) =
        direct::prepare(ctx.pool, ctx.key, ctx.actor, run, request).await?;
    let mut tx = ctx.pool.begin().await.map_err(storage)?;
    direct_grant(ctx, &mut tx).await?;
    if let Some(receipt) = intent.lookup(&mut tx).await? {
        return wire::Admission::try_from(receipt);
    }
    bind_identity(&mut *tx, ctx.actor, &mut frozen).await.map_err(|error| error.code())?;
    reserve(
        &mut tx,
        &InferenceStore::new(ctx.pool.clone()),
        run,
        request,
        frozen,
        &authority,
        deadline,
        Value::Null,
        &intent,
    )
    .await
    .map_err(error)?;
    tx.commit().await.map_err(storage)?;
    admission(request, run)
}

async fn reserve(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    run: Uuid,
    request: &wire::Submit,
    mut frozen: Value,
    authority: &InferenceAuthority,
    deadline: Option<DateTime<Utc>>,
    dispatch: Value,
    intent: &Intent,
) -> Result<Uuid, StoreError> {
    let receipt =
        admission(request, run).map_err(|_| StoreError::InvalidRequest("Invalid admission"))?;
    frozen["execution"] = json!({"level":request["level"],"format":request["output"]["format"].as_str().unwrap_or("plain"),
        "dispatch":dispatch,"origin":request["origin"]});
    store
        .create_execution_in(
            tx,
            run,
            &frozen,
            authority,
            request["start"] == "prepared",
            deadline,
        )
        .await?;
    intent
        .record(tx, run, &receipt)
        .await
        .map_err(|_| StoreError::storage())?;
    Ok(run)
}
