//! OpenAI Messages catalogue. Remote discovery finishes before we take
//! database write locks. The caller rechecks grants and the selected row
//! before publishing a probe or applying a change.

use std::collections::HashSet;

use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};
use url::Url;
use uuid::Uuid;

use super::changes;
use crate::{
    app::inference::transport::provider_transport,
    core::{http::{ApiError, AppState}, params::reveal_managed_secret},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Probe {
    pub harness_id: Option<Uuid>,
    base_url: String,
    token: Option<String>,
}

#[derive(Serialize)]
pub(super) struct Models {
    ok: bool,
    base_url: String,
    models: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Edit {
    provider_code: Option<String>,
    name: String,
    base_url: Option<String>,
    token: Option<String>,
    model: Option<String>,
    enabled: Option<bool>,
    #[serde(default)]
    settings: Settings,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    streams_ai_messages: Option<bool>,
}

#[derive(FromRow, PartialEq)]
pub(super) struct Stored {
    id: Uuid,
    name: String,
    enabled: bool,
    revision: i32,
    base_url: Option<String>,
    model: Option<String>,
    api_token_encrypted: Option<String>,
    settings: Value,
}

pub(super) async fn stored(
    db: &mut PgConnection,
    id: Option<Uuid>,
    lock: bool,
) -> Result<Option<Stored>, ApiError> {
    let Some(id) = id else { return Ok(None) };
    let suffix = if lock { " FOR UPDATE" } else { "" };
    sqlx::query_as::<_, Stored>(sqlx::AssertSqlSafe(format!(
        "SELECT id, name, enabled, revision, base_url, model, api_token_encrypted, settings
         FROM public.harnesses WHERE id=$1 AND provider_code='openai_messages'
           AND deleted_at IS NULL{suffix}"
    )))
    .bind(id).fetch_optional(db).await?.map(Some)
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Harness not found."))
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn unavailable() -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "Harness /models returned an invalid response.")
}

pub(super) fn normalized(value: &str) -> Result<String, ApiError> {
    let value = value.trim().trim_end_matches('/');
    let absolute = || invalid("Harness base_url must be an absolute http:// or https:// URL.");
    // A literal backslash in a path is data. In the authority, parsers may
    // disagree on where the destination ends, so never send credentials there.
    let (scheme, rest) = value.split_once("://").ok_or_else(absolute)?;
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    if authority.contains('\\') || authority.is_empty() || value.contains('\0') {
        return Err(absolute());
    }
    let value = format!("{scheme}://{authority}{}", path.replace('\\', "%5C"));
    let parsed = Url::parse(&value).map_err(|_| absolute())?;
    if !matches!(parsed.scheme(), "http" | "https") || !parsed.has_host()
    {
        return Err(absolute());
    }
    if !parsed.username().is_empty() || parsed.password().is_some()
        || parsed.query().is_some() || parsed.fragment().is_some()
    {
        return Err(invalid("Harness base_url cannot contain credentials, a query, or a fragment."));
    }
    Ok(value)
}

fn clean(value: Option<String>) -> Option<String> {
    value.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn credential(
    state: &AppState,
    base_url: &str,
    supplied: Option<String>,
    current: Option<&Stored>,
) -> Result<Option<String>, ApiError> {
    if let Some(token) = clean(supplied) {
        if axum::http::HeaderValue::from_bytes(format!("Bearer {token}").as_bytes()).is_err() {
            return Err(invalid("Invalid Harness token."));
        }
        return Ok(Some(token));
    }
    let Some(row) = current else { return Ok(None) };
    let Some(secret) = row.api_token_encrypted.as_deref().filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    // Never forward an omitted credential to a user-supplied replacement URL.
    if row.base_url.as_deref().map(|s| s.trim_end_matches('/')) != Some(base_url) {
        return Err(invalid("Enter a new token when changing the Harness endpoint."));
    }
    let encryption = state.encryption.as_ref().ok_or_else(ApiError::internal)?;
    Ok(Some(reveal_managed_secret(encryption, secret)
        .map_err(|_| ApiError::internal())?.into_owned()))
}

async fn discover(base_url: &str, token: Option<&str>) -> Result<Vec<String>, ApiError> {
    let transport = provider_transport().map_err(|_| unavailable())?;
    let client = transport.inner().ok_or_else(unavailable)?;
    let mut request = client.get(format!("{base_url}/models"))
        .header("Accept", "application/json");
    if let Some(value) = token {
        request = request.bearer_auth(value);
    }
    let mut response = crate::core::http::control_request(request, 30)
        .send().await.map_err(|_| unavailable())?;
    if !response.status().is_success() {
        return Err(unavailable());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
        body.try_reserve(chunk.len()).map_err(|_| unavailable())?;
        body.extend_from_slice(&chunk);
    }
    let payload: Value = serde_json::from_slice(&body).map_err(|_| unavailable())?;
    let records = payload["data"].as_array().ok_or_else(unavailable)?;
    let mut seen = HashSet::new();
    let mut models = Vec::new();
    for id in records.iter().filter_map(|row| row["id"].as_str()).map(str::trim) {
        if !id.is_empty() && seen.insert(id) {
            if id.contains('\0') || token.is_some_and(|secret| id.contains(secret)) {
                continue;
            }
            models.push(id.to_owned());
        }
    }
    if models.is_empty() {
        return Err(invalid("The Harness did not expose any model."));
    }
    Ok(models)
}

pub(super) async fn probe(state: &AppState, probe: Probe, current: Option<&Stored>) -> Result<Models, ApiError> {
    let base_url = normalized(&probe.base_url)?;
    let token = credential(state, &base_url, probe.token, current)?;
    let models = discover(&base_url, token.as_deref()).await?;
    Ok(Models { ok: true, base_url, models })
}

pub(super) struct Prepared {
    name: String,
    enabled: bool,
    base_url: String,
    model: Option<String>,
    sealed: Option<String>,
    settings: Value,
    changed: bool,
}

async fn unique_name(db: &mut PgConnection, name: &str, id: Option<Uuid>) -> Result<(), ApiError> {
    let duplicate: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.harnesses WHERE lower(name)=lower($1)
         AND deleted_at IS NULL AND id IS DISTINCT FROM $2)",
    )
    .bind(name).bind(id).fetch_one(db).await?;
    if duplicate {
        return Err(ApiError::new(StatusCode::CONFLICT, "A Harness with this name already exists."));
    }
    Ok(())
}

fn assignment_error(error: changes::Error) -> ApiError {
    match error {
        changes::Error::Blocked => ApiError::new(StatusCode::CONFLICT,
            "The Harness cannot change while this agent has non-terminal WorkItems."),
        changes::Error::Database(error) => error.into(),
        _ => ApiError::internal(),
    }
}

impl Edit {
    pub(super) async fn prepare(self, state: &AppState, current: Option<&Stored>) -> Result<Prepared, ApiError> {
        if current.is_none() {
            if !self.provider_code.is_some_and(|code| code.trim().eq_ignore_ascii_case("openai_messages")) {
                return Err(ApiError::new(StatusCode::CONFLICT, "Only OpenAI Messages Harnesses can be added to the catalogue."));
            }
        } else if self.provider_code.is_some() || self.enabled.is_none() {
            return Err(invalid("Invalid Harness configuration."));
        }
        let name = self.name.trim().to_owned();
        if name.is_empty() || name.chars().count() > 200 || name.contains('\0') {
            return Err(invalid("Invalid Harness name."));
        }
        let base_url = normalized(self.base_url.as_deref().ok_or_else(|| invalid("An OpenAI Messages Harness requires a base URL."))?)?;
        let streams = self.settings.streams_ai_messages.unwrap_or(true);
        // A probe never persists an endpoint. Only a save is constrained
        // by the varchar columns in the Harness catalogue.
        if base_url.chars().count() > 2000 {
            return Err(invalid(
                "The stored Harness URL cannot exceed 2000 characters.",
            ));
        }
        let mut model = clean(self.model);
        let supplied = clean(self.token);
        let changed = current.is_none_or(|row| {
            row.base_url.as_deref() != Some(&base_url) || row.model != model || supplied.is_some()
                || row.settings["streams_ai_messages"].as_bool().unwrap_or(true) != streams
        });
        let mut sealed = None;
        if changed {
            // Avoid contacting the provider for a duplicate or a busy
            // assignment. Repeat these checks in the final transaction.
            let mut db = state.pool.begin().await?;
            unique_name(&mut db, &name, current.map(|row| row.id)).await?;
            if let Some(row) = current {
                changes::check_assignments(&mut db, row.id, None).await.map_err(assignment_error)?;
            }
            db.commit().await?;
            let token = credential(state, &base_url, supplied, current)?;
            // An explicitly selected endpoint can serve a model without
            // implementing discovery or listing every accessible deployment.
            if model.is_none() {
                let models = discover(&base_url, token.as_deref()).await?;
                if models.len() > 1 {
                    return Err(invalid(
                        "The Harness exposes multiple models; select one explicitly.",
                    ));
                }
                model = models.into_iter().next();
            }
            if let Some(selected) = &model {
                if selected.chars().count() > 500 {
                    return Err(invalid(
                        "The stored model identifier cannot exceed 500 characters.",
                    ));
                }
                if selected.contains('\0')
                    || token
                        .as_deref()
                        .is_some_and(|secret| selected.contains(secret))
                {
                    return Err(invalid("Invalid model identifier."));
                }
            }
            if let Some(secret) = token {
                sealed = Some(state.encryption.as_ref().ok_or_else(ApiError::internal)?.encrypt(&secret));
            }
        }
        Ok(Prepared {
            name, enabled: self.enabled.unwrap_or(false), base_url, model, sealed, changed,
            settings: json!({"streams_ai_messages": streams}),
        })
    }
}

impl Prepared {
    pub(super) async fn save(
        self,
        db: &mut PgConnection,
        current: Option<&Stored>,
        actor: i32,
    ) -> Result<Uuid, ApiError> {
        let id = current.map_or_else(Uuid::new_v4, |row| row.id);
        // Existing catalogue names have no unique index. The caller holds
        // the transaction-wide management lock through the uniqueness check.
        unique_name(db, &self.name, Some(id)).await?;
        if current.is_none() {
            sqlx::query(
                "INSERT INTO public.harnesses
                 (id,name,provider_code,driver_code,enabled,base_url,model,api_token_encrypted,settings,capabilities,created_by)
                 VALUES($1,$2,'openai_messages','openai_messages',$3,$4,$5,$6,$7,$8,$9)",
            )
            .bind(id).bind(self.name).bind(self.enabled).bind(self.base_url)
            .bind(self.model).bind(self.sealed).bind(self.settings)
            .bind(json!(["execute", "streaming"])).bind(actor).execute(db).await?;
            return Ok(id);
        }
        if self.changed || !self.enabled {
            changes::check_assignments(db, id, (!self.enabled).then_some(actor)).await
                .map_err(assignment_error)?;
        }
        let revision: i32 = sqlx::query_scalar(
            "UPDATE public.harnesses SET name=$2, enabled=$3, updated_by=$4, updated_at=clock_timestamp(),
             base_url=CASE WHEN $5 THEN $6 ELSE base_url END,
             model=CASE WHEN $5 THEN $7 ELSE model END,
             api_token_encrypted=CASE WHEN $5 THEN $8 ELSE api_token_encrypted END,
             settings=CASE WHEN $5 THEN settings || $9::jsonb ELSE settings END,
             last_error=CASE WHEN $5 THEN NULL ELSE last_error END,
             revision=revision + CASE WHEN $5 THEN 1 ELSE 0 END WHERE id=$1 RETURNING revision",
        )
        .bind(id).bind(self.name).bind(self.enabled).bind(actor).bind(self.changed)
        .bind(self.base_url).bind(self.model).bind(self.sealed).bind(self.settings)
        .fetch_one(&mut *db).await?;
        if self.changed {
            sqlx::query("UPDATE public.agent_harnesses SET revision=$2 WHERE harness_id=$1")
                .bind(id).bind(revision).execute(db).await?;
        }
        Ok(id)
    }
}
