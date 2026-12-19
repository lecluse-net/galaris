//! Runtime callers may propose or claim one action and report its result.
//! Human decisions stay on the authenticated action-authorizations surface.
use super::runtime_grants::{self, fingerprint};
use crate::{
    app::{harness::contracts::InferenceError, mcp::system},
    core::{
        http::{ApiError, AppState},
        params::crypto::Encryption,
    },
};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;
type Response = Result<Json<Value>, ApiError>;
const LIMIT: usize = 1024 * 1024;
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/services/runtime-authorizations", post(request))
        .route("/api/services/runtime-authorizations/context", get(context))
        .route("/api/services/runtime-authorizations/{id}", get(status))
        .route(
            "/api/services/runtime-authorizations/receipt",
            post(receipt),
        )
}

pub(super) fn coexist_routes() -> Router<AppState> {
    use journal_request::propose;
    Router::new()
        .route("/api/services/runtime-authorizations", post(propose))
        .route(
            "/api/services/runtime-authorizations/context",
            get(journal_context),
        )
        .route(
            "/api/services/runtime-authorizations/{id}",
            get(journal_status),
        )
        .route(
            "/api/services/runtime-authorizations/receipt",
            post(journal_receipt),
        )
}

fn forbidden() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "Invalid or expired runtime run context",
    )
}
fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Authorization not found")
}
fn invalid() -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid runtime action")
}

#[derive(sqlx::FromRow)]
struct Scope {
    id: Uuid,
    agent_id: i32,
    context_key: String,
    context_fingerprint: String,
    owner: i32,
    version: i32,
    token_id: i32,
}
async fn load(tx: &mut Tx<'_>, id: Uuid) -> Result<Option<Scope>, sqlx::Error> {
    sqlx::query_as("SELECT g.id,g.agent_id,g.context_key,g.context_fingerprint,a.user_id AS owner,a.authorization_version AS version,g.token_id
 FROM public.runtime_run_grants g JOIN public.agents a ON a.id=g.agent_id
 WHERE g.id=$1 AND g.active AND g.runtime='openai_messages' AND (g.expires_at IS NULL OR g.expires_at>clock_timestamp()) FOR SHARE OF g,a")
 .bind(id).fetch_optional(&mut **tx).await
}

async fn credentials<'a>(
    headers: &'a HeaderMap,
    tx: &mut Tx<'_>,
) -> Result<(i32, i32, &'a str), ApiError> {
    let unauthorized = || {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            "A runtime principal and run context are required",
        )
    };
    let mut contexts = headers.get_all("x-galaris-run-context").iter();
    let secret = contexts
        .next()
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty())
        .ok_or_else(unauthorized)?;
    if contexts.next().is_some() {
        return Err(forbidden());
    }
    let (agent, token) = system::runtime_principal(tx, headers)
        .await?
        .ok_or_else(unauthorized)?;
    Ok((agent, token, secret))
}

async fn scope<'a>(
    state: &'a AppState,
    headers: &HeaderMap,
    tx: &mut Tx<'_>,
) -> Result<(Scope, &'a Encryption), ApiError> {
    let key = state.encryption.as_deref().ok_or_else(forbidden)?;
    let (agent, token, secret) = credentials(headers, tx).await?;
    let id = runtime_grants::control_grant(tx, key, secret, agent, token)
        .await?
        .ok_or_else(forbidden)?;
    Ok((load(tx, id).await?.ok_or_else(forbidden)?, key))
}

async fn context(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let mut tx = state.pool.begin().await?;
    scope(&state, &headers, &mut tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"active":true,"configuration":{}})))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Action {
    callback_key: String,
    name: String,
    session: String,
    arguments: Map<String, Value>,
}
impl Action {
    fn valid(&self) -> bool {
        [&self.name, &self.callback_key, &self.session]
            .iter()
            .all(|v| {
                !v.trim().is_empty() && !v.chars().any(char::is_control) && v.chars().count() <= 300
            })
            && self.name.len() <= 255
            && json!(self.arguments).to_string().len() <= LIMIT
    }
    fn fingerprints(
        &self,
        key: &Encryption,
        scope: &Scope,
    ) -> Result<(String, String, String), sqlx::Error> {
        let operation = fingerprint(
            key,
            json!([
                scope.agent_id,
                "openai_messages",
                scope.context_key,
                scope.id,
                self.session,
                self.callback_key,
                "runtime",
                "tool",
                self.name,
                null
            ]),
        )?;
        let args = fingerprint(key, json!(self.arguments))?;
        let config = fingerprint(
            key,
            json!({"runtime_grant":scope.id,"snapshot":scope.context_fingerprint,"session":self.session}),
        )?;
        Ok((operation, args, config))
    }
}

#[derive(sqlx::FromRow)]
struct Stored {
    id: Uuid,
    status: String,
    operation_key: String,
    fingerprint: String,
    configuration_fingerprint: String,
    capability_name: String,
    encrypted_arguments: Option<String>,
    ready: bool,
    runtime_permission_id: Option<Uuid>,
}

async fn find(
    tx: &mut Tx<'_>,
    scope: &Scope,
    id: Option<Uuid>,
    op: Option<&str>,
) -> Result<Option<Stored>, sqlx::Error> {
    sqlx::query_as("SELECT r.id,r.status,r.operation_key,r.fingerprint,r.configuration_fingerprint,r.capability_name,r.encrypted_arguments,r.runtime_permission_id,
 (r.context_key NOT LIKE 'work:%' OR EXISTS(
    SELECT FROM public.work_attempts a JOIN public.work_attempts prior ON prior.work_id=a.work_id
    WHERE a.id=g.attempt_key AND a.status='CLAIMED' AND prior.attempt_number<a.attempt_number
      AND prior.status='WAITING_APPROVAL' AND prior.data->'native_runtime_grant'=to_jsonb(g.id)
      AND prior.data->'native_runtime_wait' ? r.id::text)) AS ready
 FROM public.service_action_authorizations r JOIN public.runtime_run_grants g ON g.id=r.runtime_grant_id
 WHERE r.agent_id=$1 AND r.runtime_grant_id=$2 AND r.runtime_grant_ref=$2::uuid::text AND r.context_key=$3
 AND r.policy_version=$4 AND r.approver_user_id=$5 AND r.runtime='openai_messages' AND r.source='runtime' AND r.capability_kind='tool'
 AND r.mode='ask' AND r.policy_source='software' AND r.service_id IS NULL AND r.connection_id IS NULL
 AND (r.id=$6 OR r.operation_key=$7) FOR UPDATE OF r")
 .bind(scope.agent_id).bind(scope.id).bind(&scope.context_key).bind(scope.version).bind(scope.owner).bind(id).bind(op).fetch_optional(&mut **tx).await
}
impl Stored {
    fn public_status(&self) -> &str {
        if !self.ready
            && matches!(
                self.status.as_str(),
                "approved" | "denied" | "invalidated" | "expired"
            )
        {
            "pending"
        } else {
            &self.status
        }
    }
}
async fn status(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Response {
    let mut tx = state.pool.begin().await?;
    let (scope, _) = scope(&state, &headers, &mut tx).await?;
    let row = find(&mut tx, &scope, Some(id), None)
        .await?
        .ok_or_else(missing)?;
    tx.commit().await?;
    Ok(Json(json!({"status":row.public_status()})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    request_id: Uuid,
    outcome: String,
    #[serde(default)]
    receipt: Map<String, Value>,
}
async fn receipt(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<Receipt>,
) -> Response {
    if !matches!(
        input.outcome.as_str(),
        "completed" | "failed" | "outcome_unknown"
    ) {
        return Err(invalid());
    }
    let mut tx = state.pool.begin().await?;
    let (scope, key) = scope(&state, &headers, &mut tx).await?;
    let row = find(&mut tx, &scope, Some(input.request_id), None)
        .await?
        .ok_or_else(missing)?;
    let data = json!(input.receipt).to_string();
    let encrypted = (data.len() <= LIMIT).then(|| key.encrypt(&data));
    sqlx::query("UPDATE public.service_action_authorizations SET status=$2,finished_at=clock_timestamp(),encrypted_receipt=$3,
 encrypted_arguments=CASE WHEN $2='outcome_unknown' THEN encrypted_arguments END WHERE id=$1
 AND (status='executing' OR (status='outcome_unknown' AND $2 IN ('completed','failed')))")
 .bind(row.id).bind(input.outcome).bind(encrypted).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"recorded":true})))
}

async fn request(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<Action>,
) -> Response {
    if !input.valid() {
        return Err(invalid());
    }
    let mut tx = state.pool.begin().await?;
    let (scope, key) = scope(&state, &headers, &mut tx).await?;
    // A runtime can echo its own secrets. Neither the persisted preview
    // nor the review's list of parameter names may disclose them.
    let fields = std::iter::once(&input.name).chain(input.arguments.keys());
    let credential = headers["x-galaris-run-context"]
        .to_str()
        .map_err(|_| forbidden())?;
    let bearer = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_whitespace().nth(1))
        .ok_or_else(forbidden)?;
    if fields
        .into_iter()
        .any(|field| field.contains(credential) || field.contains(bearer))
    {
        tx.rollback().await?;
        return Err(invalid());
    }
    if scope.context_key.starts_with("work:") && !sqlx::query_scalar::<_,bool>(
        "SELECT EXISTS(SELECT FROM public.runtime_run_grants g JOIN public.work_attempts a ON g.attempt_key=a.id
        WHERE g.id=$1 AND a.data->'native_runtime_grant'=to_jsonb(g.id))")
        .bind(scope.id).fetch_one(&mut *tx).await? {
        return Err(forbidden());
    }
    let permission =
        super::runtime_permissions::matching(&mut tx, key, scope.agent_id, &input.name).await?;
    if matches!(permission, Some((_, false))) {
        return Err(forbidden());
    }
    let (operation, args, config) = input.fingerprints(key, &scope)?;
    let parked=sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM public.runtime_run_grants g JOIN public.work_attempts a ON g.attempt_key=a.id WHERE g.id=$1 AND a.status='WAITING_APPROVAL')").bind(scope.id).fetch_one(&mut *tx).await?;
    // Same owner-wide quota as the MCP approval journal.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('galaris-service-approval-owner:' || $1::integer::text,0))")
 .bind(scope.owner).execute(&mut *tx).await?;
    let response=if let Some(row)=find(&mut tx,&scope,None,Some(&operation)).await?{
  if row.fingerprint!=args || row.configuration_fingerprint!=config || row.capability_name!=input.name{
    return Err(ApiError::new(StatusCode::CONFLICT,"Runtime action changed"))
  }
  match row.public_status(){
    "approved"=>{
       if let Some(id)=row.runtime_permission_id && permission!=Some((id,true)){return Err(forbidden())}
       let changed=sqlx::query("UPDATE public.service_action_authorizations SET status='executing',claimed_at=clock_timestamp() WHERE id=$1 AND status='approved' AND decision_source='human' AND decided_at IS NOT NULL AND claimed_at IS NULL AND (expires_at IS NULL OR expires_at>clock_timestamp())")
       .bind(row.id).execute(&mut *tx).await?;
       if changed.rows_affected()!=1{return Err(forbidden())}
       json!({"request_id":row.id,"status":"executing","claimed":true})
    }
    "pending"=>json!({"request_id":row.id,"status":"pending"}),
    status=>json!({"request_id":row.id,"status":status,"claimed":false})
  }
 }else if parked{return Err(forbidden())}else if let Some(id)=sqlx::query_scalar::<_,Uuid>("SELECT id FROM public.service_action_authorizations WHERE agent_id=$1 AND runtime_grant_id=$2 AND capability_name=$3 AND fingerprint=$4 AND configuration_fingerprint=$5 AND status='denied' AND created_at>clock_timestamp()-interval '24 hours' LIMIT 1")
    .bind(scope.agent_id).bind(scope.id).bind(&input.name).bind(&args).bind(&config).fetch_optional(&mut *tx).await?{
    let prior=find(&mut tx,&scope,Some(id),None).await?.ok_or_else(forbidden)?;
    json!({"status":prior.public_status(),"request_id":id,"claimed":false})
 }else{
   let id=Uuid::new_v4();
   let ciphertext=key.encrypt(&json!(input).to_string());
   let inserted=sqlx::query("INSERT INTO public.service_action_authorizations(id,operation_key,agent_id,approver_user_id,runtime_grant_id,runtime_grant_ref,source,capability_kind,capability_name,runtime,context_key,fingerprint,configuration_fingerprint,policy_source,mode,status,policy_version,encrypted_arguments,preview,notification_due_at)
   SELECT $1,$2,$3,$4,$5,$5::uuid::text,'runtime','tool',$6,'openai_messages',$7,$8,$9,'software','ask','pending',$10,$11,'openai_messages: '||$6,clock_timestamp()
   WHERE (SELECT count(*) FROM public.service_action_authorizations WHERE agent_id=$3 AND status IN ('pending','approved','executing','outcome_unknown'))<50
   AND (SELECT count(*) FROM public.service_action_authorizations WHERE approver_user_id=$4 AND status IN ('pending','approved','executing','outcome_unknown'))<200
   ON CONFLICT(operation_key) DO NOTHING")
   .bind(id).bind(operation).bind(scope.agent_id).bind(scope.owner).bind(scope.id).bind(input.name).bind(&scope.context_key).bind(args).bind(config).bind(scope.version).bind(ciphertext).execute(&mut *tx).await?;
   if inserted.rows_affected()!=1{return Err(ApiError::new(StatusCode::TOO_MANY_REQUESTS,"Authorization unavailable"))}
   crate::core::websocket::notify(&mut tx, "approval.request", None, serde_json::Value::Null).await?;
   if let Some((permission,true))=permission {
       // A remembered choice skips the human wait, never the individual
       // dispatch record. Existing pending actions still need a decision.
       let activated=sqlx::query("UPDATE service_action_authorizations r SET status='executing',decision_source='runtime_policy',
          decided_at=clock_timestamp(),claimed_at=clock_timestamp(),notification_due_at=NULL,
          runtime_permission_id=p.id,remember_configuration_fingerprint=p.configuration_fingerprint
          FROM runtime_action_permissions p WHERE p.id=$2 AND p.revoked_at IS NULL AND p.allowed AND r.id=$1 AND r.status='pending'")
          .bind(id).bind(permission).execute(&mut *tx).await?;
       if activated.rows_affected()!=1{return Err(forbidden())}
       json!({"request_id":id,"status":"executing","claimed":true})
   }else{json!({"request_id":id,"status":"pending"})}
 };
    tx.commit().await?;
    Ok(Json(response))
}

pub(super) async fn review(
    db: &mut Tx<'_>,
    key: &Encryption,
    agent: i32,
    request: Uuid,
) -> Result<Option<super::external_mcp::approval::Review>, InferenceError> {
    let storage = |_| InferenceError::Storage;
    let Some(id)=sqlx::query_scalar::<_,Uuid>("SELECT runtime_grant_id FROM public.service_action_authorizations WHERE id=$1 AND agent_id=$2 AND source='runtime' AND runtime_grant_id IS NOT NULL")
 .bind(request).bind(agent).fetch_optional(&mut **db).await.map_err(storage)? else{return Ok(None)};
    let Some(scope) = load(db, id).await.map_err(storage)? else {
        return Ok(None);
    };
    if scope.agent_id != agent
        || !runtime_grants::review_grant(db, key, agent, scope.token_id, id)
            .await
            .map_err(storage)?
    {
        return Ok(None);
    }
    let Some(row) = find(db, &scope, Some(request), None)
        .await
        .map_err(storage)?
    else {
        return Ok(None);
    };
    let Some(input) = row
        .encrypted_arguments
        .as_ref()
        .and_then(|v| key.decrypt(v).ok())
        .and_then(|s| serde_json::from_str::<Action>(&s).ok())
    else {
        return Ok(None);
    };
    let (operation, args, config) = input.fingerprints(key, &scope).map_err(storage)?;
    if !input.valid()
        || input.name != row.capability_name
        || operation != row.operation_key
        || args != row.fingerprint
        || config != row.configuration_fingerprint
        || matches!(
            super::runtime_permissions::matching(db, key, agent, &input.name)
                .await
                .map_err(storage)?,
            Some((_, false))
        )
    {
        return Ok(None);
    }
    let title = format!("openai_messages · {}", input.name);
    let fields = input
        .arguments
        .keys()
        .filter(|s| s.len() <= 50 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .take(16)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    Ok(Some(super::external_mcp::approval::Review::runtime(
        request,
        scope.owner,
        title,
        fields,
    )))
}

mod journal_request;

async fn journal_scope<'a>(
    state: &'a AppState,
    headers: &HeaderMap,
    tx: &mut Tx<'_>,
) -> Result<(Scope, &'a Encryption, Value), ApiError> {
    let key = state.encryption.as_deref().ok_or_else(forbidden)?;
    let (agent, token, secret) = credentials(headers, tx).await?;
    let (id, snapshot) = runtime_grants::journal::validate(tx, key, secret, agent, token)
        .await?
        .ok_or_else(forbidden)?;
    Ok((load(tx, id).await?.ok_or_else(forbidden)?, key, snapshot))
}

async fn journal_context(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let mut tx = state.pool.begin().await?;
    journal_scope(&state, &headers, &mut tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"active":true,"configuration":{}})))
}

async fn journal_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Response {
    let mut tx = state.pool.begin().await?;
    let (scope, _, _) = journal_scope(&state, &headers, &mut tx).await?;
    let status = sqlx::query_scalar::<_,String>(
        "SELECT CASE WHEN g.context_key LIKE 'work:%'
         AND (r.runtime_grant_id IS NULL OR r.status IN ('approved','denied','expired','invalidated'))
         AND NOT EXISTS (
            SELECT FROM public.work w JOIN public.work_attempts t ON t.work_id=w.id
            WHERE 'work:'||w.id::text=g.context_key AND t.id=g.attempt_key AND w.agent_id=g.agent_id
            AND w.status='EXEC' AND NOT w.paused AND NOT w.cancel_requested AND w.deleted_at IS NULL
            AND t.lease_token=w.lease_token AND w.lease_expires_at>clock_timestamp()
            AND t.status='CLAIMED' AND t.finished_at IS NULL
            AND w.lease_owner IS DISTINCT FROM 'rust-task-text' AND t.worker_id IS DISTINCT FROM 'rust-task-text'
            AND t.started_at >= COALESCE(CASE WHEN r.runtime_grant_id IS NULL THEN coalesce(r.decided_at,r.created_at)
              ELSE coalesce(r.finished_at,CASE WHEN r.decision_source='human' THEN r.decided_at END) END,
              '-infinity'::timestamptz)
         ) THEN 'pending' ELSE r.status END
         FROM public.service_action_authorizations r JOIN public.runtime_run_grants g ON g.agent_id=r.agent_id
         WHERE r.id=$1 AND g.id=$2 AND (
           (r.runtime_grant_id=g.id AND r.context_key=g.context_key)
           OR (r.runtime_grant_ref IS NULL AND r.runtime_grant_id IS NULL AND r.source='mcp'
            AND EXISTS(SELECT FROM public.mail_inbound_receipts m WHERE m.agent_id=g.agent_id
                AND m.authorization_id=r.id AND 'mail-inbound:'||m.id::text=r.context_key
                AND m.waiting_contexts @> jsonb_build_array(g.context_key))))"
    ).bind(id).bind(scope.id).fetch_optional(&mut *tx).await?.ok_or_else(missing)?;
    tx.commit().await?;
    Ok(Json(json!({"status":status})))
}

async fn journal_receipt(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<Receipt>,
) -> Response {
    if !matches!(
        input.outcome.as_str(),
        "completed" | "failed" | "outcome_unknown"
    ) {
        return Err(invalid());
    }
    let mut tx = state.pool.begin().await?;
    let (scope, key, _) = journal_scope(&state, &headers, &mut tx).await?;
    let id = sqlx::query_scalar::<_,Uuid>(
        "SELECT id FROM public.service_action_authorizations WHERE id=$1 AND agent_id=$2
         AND runtime_grant_id=$3 AND runtime='openai_messages' AND context_key=$4 AND source='runtime'
         FOR UPDATE"
    ).bind(input.request_id).bind(scope.agent_id).bind(scope.id).bind(scope.context_key)
        .fetch_optional(&mut *tx).await?.ok_or_else(missing)?;
    let data = json!(input.receipt).to_string();
    let encrypted = (data.len() <= LIMIT).then(|| key.encrypt(&data));
    sqlx::query(
        "UPDATE public.service_action_authorizations SET status=$2,finished_at=clock_timestamp(),
        encrypted_receipt=coalesce($3,encrypted_receipt),
        encrypted_arguments=CASE WHEN $2='outcome_unknown' THEN encrypted_arguments END
        WHERE id=$1 AND NOT (dispatch_expected AND $2='completed')
        AND (status='executing' OR (status='outcome_unknown' AND $2 IN ('completed','failed')))",
    )
    .bind(id)
    .bind(input.outcome)
    .bind(encrypted)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"recorded":true})))
}
