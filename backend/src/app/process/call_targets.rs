//! Editor discovery only. A compatible output contract grants no launch authority.
use super::{
    bpmn_linear_compiler,
    run_access::{NATIVE_ACL, PRINCIPALS, SHARE_CONFIG},
};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};
use axum::{
    Json, Router,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use futures_util::TryStreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

use bpmn_linear_compiler::call_profile::declarations;
#[cfg(test)]
mod tests;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/internal/call-targets", post(list))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    outputs: Vec<Value>,
    selected_code: Option<String>,
}

pub(super) fn accepts(destination: &Value, source: &Value) -> bool {
    destination["type"].is_string()
        && destination["type"] == source["type"]
        && (destination["nullable"] == true || source["nullable"] == false)
        && (destination["document_format"].is_null()
            || destination["document_format"] == source["document_format"])
        && (destination["mime_type"].is_null()
            || destination["mime_type"] == source["mime_type"]
            || destination["mime_type"]
                .as_str()
                .and_then(|mime| mime.strip_suffix("/*"))
                .is_some_and(|kind| {
                    source["mime_type"]
                        .as_str()
                        .and_then(|mime| mime.split_once('/'))
                        .is_some_and(|(actual, _)| actual == kind)
                }))
}

fn compatible(outputs: &[Value], xml: &str) -> bool {
    let Some(sources) = bpmn_linear_compiler::call_profile::outputs(xml) else {
        return false;
    };
    let by_name = sources
        .iter()
        .filter_map(|s| Some((s["name"].as_str()?, s)))
        .collect::<std::collections::HashMap<_, _>>();
    outputs.iter().all(|dest| {
        dest["name"]
            .as_str()
            .and_then(|name| by_name.get(name))
            .is_some_and(|source| accepts(dest, source))
    })
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<Request>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    const READ: &[&str] = &["PROCESS_READ", "PROCESS_EDIT", "PROCESS_ADMIN"];
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Process call outputs",
        )
    };
    let Json(Request {
        outputs,
        selected_code,
    }) = body.map_err(|_| invalid())?;
    if selected_code
        .as_ref()
        .is_some_and(|code| !(1..=255).contains(&code.chars().count()))
        || !declarations(&outputs)
    {
        return Err(invalid());
    }
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    if !authorize::check_any_in(&mut *tx, &actor, READ).await? {
        return Err(authorize::missing_privileges(&headers, READ));
    }
    let global = authorize::check_any_in(&mut *tx, &actor, &["AGENT_MANAGE_ALL"]).await?;
    let admin = authorize::check_any_in(&mut *tx, &actor, &["PROCESS_ADMIN"]).await?;
    sqlx::query("SET LOCAL jit = off").execute(&mut *tx).await?;
    // Stream candidate XML in label order. An archived selection can reveal
    // its title under the same ACL, but never needs to load its XML.
    let sql = format!(
        "{PRINCIPALS}
        SELECT d.code,d.label,CASE WHEN NOT d.archived THEN d.bpmn_xml END
        FROM public.process_definitions d {SHARE_CONFIG}
        WHERE d.deleted_at IS NULL AND d.bpmn_xml IS NOT NULL AND d.code IS NOT NULL
          AND (NOT d.archived OR d.code=$1) AND {NATIVE_ACL}
        ORDER BY d.label,d.id"
    );
    let mut rows = sqlx::query_as::<_, (String, String, Option<String>)>(&sql)
        .bind(&selected_code)
        .bind(actor.user.id)
        .bind(global)
        .bind(None::<i32>)
        .bind(admin)
        .fetch(&mut *tx);
    let mut selected_title = None;
    let mut options = vec![];
    let outputs = Arc::new(outputs);
    while let Some((code, title, xml)) = rows.try_next().await? {
        if selected_code.as_ref() == Some(&code) {
            selected_title = Some(title.clone())
        }
        let Some(xml) = xml else { continue };
        let requested = Arc::clone(&outputs);
        if tokio::task::spawn_blocking(move || compatible(&requested, &xml))
            .await
            .map_err(|_| ApiError::internal())?
        {
            options.push(json!({"code":code,"title":title}));
        }
    }
    drop(rows);
    tx.commit().await?;
    Ok(Json(
        json!({"options":options,"selected_title":selected_title}),
    ))
}
