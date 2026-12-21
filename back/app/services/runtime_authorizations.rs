//! Runtime callers may propose or claim one action and report its result.
//! Human decisions stay on the authenticated action-authorizations surface.
use super::runtime_grants::{self, Grant as Scope, fingerprint};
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

mod store;
use store::{Proposal, Protocol, find};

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

#[cfg(test)]
pub(super) fn journal_routes() -> Router<AppState> {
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
    let grant = runtime_grants::control_grant(tx, key, secret, agent, token)
        .await?
        .ok_or_else(forbidden)?;
    Ok((grant, key))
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
                scope.assignment.agent_id,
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

async fn status(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Response {
    let mut tx = state.pool.begin().await?;
    let (scope, _) = scope(&state, &headers, &mut tx).await?;
    let row = find(&mut tx, &scope, Some(id), None, false)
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
impl Receipt {
    async fn submit(self, state: &AppState, headers: &HeaderMap, protocol: Protocol) -> Response {
        if !matches!(self.outcome.as_str(), "completed" | "failed" | "outcome_unknown") {
            return Err(invalid());
        }
        let mut tx = state.pool.begin().await?;
        let (grant, key) = match protocol {
            Protocol::Native => scope(state, headers, &mut tx).await?,
            #[cfg(test)]
            Protocol::Journal => {
                let (grant, key, _) = journal_scope(state, headers, &mut tx).await?;
                (grant, key)
            }
        };
        self.record(&mut tx, key, &grant, protocol).await?;
        tx.commit().await?;
        Ok(Json(json!({"recorded":true})))
    }
}

async fn receipt(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<Receipt>,
) -> Response {
    input.submit(&state, &headers, Protocol::Native).await
}

#[cfg(test)]
async fn journal_receipt(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<Receipt>,
) -> Response {
    input.submit(&state, &headers, Protocol::Journal).await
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
    let response = Proposal::native(&mut tx, key, &scope, &input).await?;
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
    let Some(scope) = runtime_grants::review_action(db, key, agent, request).await.map_err(storage)? else {
        return Ok(None);
    };
    let Some(row) = find(db, &scope, Some(request), None, true)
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
            scope.assignment.matching(db, &input.name, scope.assignment.current_digest(key).map_err(storage)?.as_deref())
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
        scope.assignment.owner,
        title,
        fields,
    )))
}

#[cfg(test)]
mod journal_request;

#[cfg(test)]
async fn journal_scope<'a>(
    state: &'a AppState,
    headers: &HeaderMap,
    tx: &mut Tx<'_>,
) -> Result<(Scope, &'a Encryption, Value), ApiError> {
    let key = state.encryption.as_deref().ok_or_else(forbidden)?;
    let (agent, token, secret) = credentials(headers, tx).await?;
    let (grant, snapshot) = runtime_grants::journal::validate(tx, key, secret, agent, token)
        .await?
        .ok_or_else(forbidden)?;
    Ok((grant, key, snapshot))
}

#[cfg(test)]
async fn journal_context(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let mut tx = state.pool.begin().await?;
    journal_scope(&state, &headers, &mut tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"active":true,"configuration":{}})))
}

#[cfg(test)]
async fn journal_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Response {
    let mut tx = state.pool.begin().await?;
    let (scope, _, _) = journal_scope(&state, &headers, &mut tx).await?;
    let status = store::journal_status(&mut tx, &scope, id).await?.ok_or_else(missing)?;
    tx.commit().await?;
    Ok(Json(json!({"status":status})))
}
