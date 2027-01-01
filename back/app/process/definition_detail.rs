//! Saved Process editor view. Read the current revision, its source bundle and
//! permissions in one snapshot. An unsupported diagram remains available as XML.
use crate::app::process::persistence::definition_detail as statements;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::HeaderMap,
    routing::get,
};
use serde_json::{Value, json};
use sqlx::FromRow;

use super::{
    bpmn_linear_compiler::validation,
    definition_store::{self, Definition},
};
use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/internal/definitions/{code}", get(read))
}

#[derive(FromRow)]
struct Saved {
    metadata: Value,
    xml: String,
    sources: Option<Value>,
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(code): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let (mut tx, scope) = definition_store::snapshot(&state, &actor, &headers).await?;
    let definition = Definition::read(&mut tx, &code, &actor, scope).await?;
    respond(tx, definition.id, &actor, scope, true, false).await
}

pub(super) async fn commit_definition(
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    changed: bool,
) -> Result<(), sqlx::Error> {
    if changed {
        crate::core::websocket::notify(&mut tx, crate::app::signals::DREAM_WAKE, None, Value::Null).await?;
    }
    tx.commit().await?;
    if changed {
        super::DEFINITION_SIGNALS.emit(super::DEFINITION_CHANGED, &());
    }
    Ok(())
}

/// Read under the caller's authorization and commit the command
/// together, then compile the response outside the transaction.
pub(super) async fn finish_response(
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    id: i32,
    actor: &Actor,
    include_imports: bool,
    changed: bool,
) -> Result<Json<Value>, ApiError> {
    let scope = super::run_access::Grants::read(&mut tx, actor).await?.management();
    respond(tx, id, actor, scope, include_imports, changed).await
}

async fn respond(
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    id: i32,
    actor: &Actor,
    (global, admin): (bool, bool),
    include_imports: bool,
    changed: bool,
) -> Result<Json<Value>, ApiError> {
    let saved: Saved = sqlx::query_as(sqlx::AssertSqlSafe(statements::respond_select_principals()))
    .bind(id)
    .bind(actor.user.id)
    .bind(global)
    .bind(None::<i32>)
    .bind(admin)
    .bind(include_imports)
    .fetch_one(&mut *tx)
    .await?;
    commit_definition(tx, changed).await?;
    tokio::task::spawn_blocking(move || Json(saved.response()))
        .await
        .map_err(|_| ApiError::internal())
}

// Only the closed graph profile is supported here. No imported resource is
// fetched and a diagram outside the compiler's profile is never reserialized.
pub fn compiled(xml: &str) -> Option<Value> {
    if let Some(model) = super::signal_deliveries::profile::model(xml) { return Some(model); }
    let mut result = validation::validate(&json!({"xml":xml}))?;
    let doc = roxmltree::Document::parse(xml).ok()?;
    let root = doc.root_element();
    let process = super::bpmn_linear_compiler::selected_process(root)?;
    result.as_object_mut()?.remove("valid");
    result["target_namespace"] = json!(root.attribute("targetNamespace"));
    result["declared_executable"] = json!(
        process
            .attribute("isExecutable")
            .map(|s| matches!(s.trim(), "1" | "true"))
    );
    result["signal_definitions"] = json!([]);
    Some(result)
}

impl Saved {
    fn response(self) -> Value {
        let mut data = compiled(&self.xml).unwrap_or_else(|| {
            json!({"graph":null, "diagnostics":[], "target_namespace":null,
                   "declared_executable":null, "signal_definitions":[]})
        });
        if let Value::Object(metadata) = self.metadata {
            data.as_object_mut().unwrap().extend(metadata);
        }
        data["xml"] = Value::String(self.xml);
        if let Some(Value::Object(mut sources)) = self.sources {
            for key in ["location", "imports"] {
                if let Some(value) = sources.remove(key) {
                    data[key] = value;
                }
            }
        }
        data
    }
}

#[cfg(all(test, galaris_server))]
#[path = "tests/definition_detail/mod.rs"]
mod tests;
#[cfg(all(test, galaris_server))]
pub(super) use tests::verify;
