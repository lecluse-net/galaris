//! Sidecar admission is independent of every user and agent bearer.
use axum::{
    Json,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;

use super::{ApiError, AppState, ports};
use crate::app::agent;
use crate::app::connection::runtime::{self, ConnectionValues};
use destination::{Destination, words};

mod destination;
mod questions;

const ALL: &str = "browser:v1:all-sites";
const METHODS: &[&str] = &[
    "GET",
    "HEAD",
    "OPTIONS",
    "POST",
    "PUT",
    "PATCH",
    "DELETE",
    "WEBSOCKET",
];

#[derive(Deserialize)]
struct Owner {
    agent_id: Option<i32>,
    user_id: Option<i32>,
    work_id: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct NetworkRequest {
    owner: Owner,
    url: String,
    method: String,
    addresses: Vec<String>,
}

#[derive(Serialize)]
pub(super) struct Decision {
    allowed: bool,
    code: &'static str,
    permission_keys: Vec<String>,
}

fn result(code: &'static str) -> Decision {
    Decision {
        allowed: code == "allowed",
        code,
        permission_keys: vec![],
    }
}

fn authenticated(headers: &HeaderMap, credential: &str) -> bool {
    let credential = credential.trim().as_bytes();
    credential.len() >= 32
        && headers
            .get("x-galaris-browser-token")
            .is_some_and(|v| bool::from(v.as_bytes().ct_eq(credential)))
}

pub(super) async fn authorize(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<NetworkRequest>, JsonRejection>,
) -> Result<Json<Decision>, ApiError> {
    let invalid = || ApiError::invalid_body("value_error", "Invalid browser network request");
    let Json(request) = body.map_err(|_| invalid())?;
    if !matches!(
        (request.owner.agent_id, request.owner.user_id),
        (Some(1..), None) | (None, Some(1..))
    ) || (request.owner.user_id.is_some() && request.owner.work_id.is_some())
        || request.url.is_empty()
        || request.method.is_empty()
        || request.addresses.is_empty()
    {
        return Err(invalid());
    }
    let denied = || ApiError::new(StatusCode::UNAUTHORIZED, "Unauthorized");
    if !headers.contains_key("x-galaris-browser-token") {
        return Err(denied());
    }
    let token = tokio::fs::read_to_string("/run/galaris-browser/token")
        .await
        .map_err(|_| ApiError::internal())?;
    if !authenticated(&headers, &token) {
        return Err(denied());
    }
    evaluate(&state, request).await.map(Json)
}

fn actions(
    target: &Destination,
    method: &str,
    values: Option<&ConnectionValues>,
) -> Result<Vec<String>, &'static str> {
    let invalid = "invalid_network_policy";
    let param = |name: &str, default: &str| -> Result<String, &'static str> {
        let effective = values
            .map(|v| v.effective_value(name, None))
            .transpose()
            .map_err(|_| invalid)?
            .flatten();
        Ok(effective.unwrap_or_else(|| default.to_owned()))
    };
    let local = param("allow_local_network", "false")?.to_ascii_lowercase();
    let mode = param("network_filter_mode", "block")?;
    if !matches!(local.as_str(), "true" | "false") || !matches!(mode.as_str(), "allow" | "block") {
        return Err(invalid);
    }
    if target.local && local != "true" {
        return Err("local_network_blocked");
    }
    if !target
        .accepts(&param("network_filter", "")?, mode == "allow")
        .ok_or(invalid)?
    {
        return Err("destination_blocked");
    }
    let methods =
        param("permission_methods", "POST PUT PATCH DELETE WEBSOCKET")?.to_ascii_uppercase();
    if words(&methods).any(|s| !METHODS.contains(&s)) {
        return Err(invalid);
    }
    let mut required = vec![];
    if target.local {
        required.push("local".into());
    }
    if words(&methods).any(|s| s == method) {
        required.push(method.to_ascii_lowercase());
    }
    Ok(required)
}

async fn evaluate(state: &AppState, request: NetworkRequest) -> Result<Decision, ApiError> {
    let invalid = result("invalid_network_policy");
    let Some(target) = Destination::parse(&request.url, &request.addresses) else {
        return Ok(invalid);
    };
    let method = request.method.to_ascii_uppercase();
    if !METHODS.contains(&method.as_str()) {
        return Ok(result("blocked_method"));
    }
    let Some(agent) = request.owner.agent_id else {
        return Ok(result(match actions(&target, &method, None) {
            Ok(required) if required.is_empty() => "allowed",
            Ok(_) => "blocked_url",
            Err(code) => code,
        }));
    };
    let mut db = state.pool.begin().await?;
    let decision = agent_decision(&mut db, agent, target, &method).await?;
    db.commit().await?;
    Ok(decision)
}

async fn agent_decision(
    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    agent: i32,
    target: Destination,
    method: &str,
) -> Result<Decision, ApiError> {
    let invalid = result("invalid_network_policy");
    let Some((manager, language)) = agent::lock_manager_language(db, agent).await? else {
        return Ok(invalid);
    };
    let Some(values) = runtime::browser_policy(db, agent).await? else {
        return Ok(result("connection_inactive"));
    };
    let public = match values
        .effective_value("public_access_mode", None)
        .as_ref()
        .map(|value| value.as_deref())
    {
        Ok(Some("allow")) => true,
        Ok(None | Some("ask")) => false,
        _ => return Ok(invalid),
    };
    let required = match actions(&target, method, Some(&values)) {
        Err(code) => return Ok(result(code)),
        Ok(actions) if actions.is_empty() => return Ok(result("allowed")),
        Ok(actions) => actions,
    };
    // Keep global, origin and method decisions in one manager-locked snapshot.
    let site = format!("browser:v1:site:{}", target.origin);
    let mut keys = required.iter()
        .map(|action| format!("browser:v1:{action}:{}", target.origin))
        .collect::<Vec<_>>();
    keys.push(site.clone());
    keys.push(ALL.into());
    #[cfg(all(test, galaris_server))]
    crate::bind_domain_adapters();
    let decisions = ports::DECISIONS
        .emit((db, agent, manager, &keys))
        .await
        .map_err(|_| ApiError::internal())??;
    keys.truncate(required.len());
    let global = decisions.get(ALL).copied();
    if global == Some(false) {
        return Ok(Decision {
            permission_keys: vec![ALL.into()],
            ..result("permission_denied")
        });
    }
    let general = global == Some(true) || decisions.get(&site) == Some(&true);
    let mut denied = false;
    let mut pending = false;
    for (action, key) in required.iter().zip(&keys) {
        let answer = match decisions.get(key).copied() {
            Some(allowed) => Some(allowed),
            None if (public && !target.local) || (general && action != "local") => Some(true),
            // Only a new prompt must fit permission_decisions.permission_key.
            None if key.chars().count() > 512 => return Ok(invalid),
            None => {
                let (question, scope) = questions::question(&language, action, &target.origin);
                ports::ASK.emit((
                    db,
                    ports::Permission {
                        agent,
                        manager,
                        key,
                        language: &language,
                        question: &question,
                        always: scope.map(|text| (ALL, text)),
                    },
                ))
                .await
                .map_err(|_| ApiError::internal())??
            }
        };
        denied |= answer == Some(false);
        pending |= answer.is_none();
    }
    Ok(if denied || pending {
        Decision {
            permission_keys: keys,
            ..result(if denied {
                "permission_denied"
            } else {
                "permission_required"
            })
        }
    } else {
        result("allowed")
    })
}

#[cfg(test)]
#[path = "tests/network/mod.rs"]
mod tests;
