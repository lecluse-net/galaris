//! Portable definitions never include account credentials or global defaults.
use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{definition_result, definitions, management, not_found};
use crate::core::{
    authorize,
    http::{ApiError, AppState, query_flag},
    user::Actor,
};

fn invalid() -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid Service YAML")
}

fn mask(config: &mut Value, field: &str) {
    if let Some(fields) = config.as_object_mut()
        && fields.remove(&format!("{field}_configured")) == Some(Value::Bool(true))
    {
        fields.insert(field.into(), json!("********"));
    }
}

fn portable(public: &Value) -> Value {
    let mut definition = json!({
        "code":public["code"], "label":public["label"], "capabilities":public["capabilities"]
    });
    for name in [
        "description",
        "icon",
        "catalog",
        "mcp_config",
        "rest_config",
        "mail_config",
        "calendar_config",
        "carddav_config",
        "file_share_config",
        "messenger_config",
        "listener_config",
        "connection_schema",
        "work_config",
    ] {
        let value = &public[name];
        if value.is_null()
            || value == ""
            || (name == "connection_schema"
                && value["params"]
                    .as_object()
                    .is_none_or(|params| params.is_empty()))
        {
            continue;
        }
        definition[name] = value.clone();
    }
    if let Some(mcp) = definition.get_mut("mcp_config") {
        mask(&mut mcp["auth"], "token_static");
    }
    if let Some(listener) = definition.get_mut("listener_config") {
        mask(listener, "token");
    }
    definition
}

pub(super) async fn export(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<impl IntoResponse, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, management::READ_PRIVILEGES).await?;
    let mut db = state.pool.acquire().await?;
    let record = management::detail(&mut db, id)
        .await?
        .ok_or_else(|| not_found(&headers))?;
    if record.public["can_edit"] != true {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Internal Service export is forbidden",
        ));
    }
    let body =
        serde_saphyr::to_string(&portable(&record.public)).map_err(|_| ApiError::internal())?;
    let code = record.public["code"]
        .as_str()
        .ok_or_else(ApiError::internal)?;
    let safe: String = code
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ".-_+".contains(ch) {
                ch
            } else {
                '_'
            }
        })
        .collect();
    Ok((
        [(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{safe}.yaml\""),
        )],
        body,
    ))
}

#[derive(Deserialize)]
pub(super) struct ImportQuery {
    overwrite: Option<String>,
}

/// Service codes select the advisory lock. Recheck the code on the
/// locked definition before importing any replacement into that row.
async fn import_target(
    db: &mut sqlx::PgConnection,
    code: &str,
    overwrite: bool,
    headers: &HeaderMap,
) -> Result<Option<(definitions::LockedDefinition, String)>, ApiError> {
    let existing: Option<(i32, bool)> =
        sqlx::query_as("SELECT id,can_disable FROM public.services WHERE code=$1")
            .bind(code)
            .fetch_optional(&mut *db)
            .await?;
    let Some((id, editable)) = existing else {
        return Ok(None);
    };
    if !editable {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "System Service is read-only"));
    }
    if !overwrite {
        return Err(ApiError::new(StatusCode::CONFLICT, "Service code already exists"));
    }
    let current = definitions::lock_for_update(db, id).await?.ok_or_else(|| not_found(headers))?;
    let mode = current.import_mode(code)?.ok_or_else(|| not_found(headers))?;
    Ok(Some((current, mode)))
}

pub(super) async fn import(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(options): Query<ImportQuery>,
    body: String,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &["SERVICE_EDIT"]).await?;
    let overwrite = query_flag(options.overwrite.as_deref())?.unwrap_or(false);
    if body.len() > 524_288 {
        return Err(invalid());
    }
    let options = serde_saphyr::options! {
        budget: serde_saphyr::budget! { max_documents: 1, max_events: 65_536 },
    };
    let mut definition: Value =
        serde_saphyr::from_str_with_options(&body, options).map_err(|_| invalid())?;
    let code = definition["code"]
        .as_str()
        .filter(|s| !s.is_empty() && !s.contains('\0'))
        .ok_or_else(invalid)?;
    if !management::can_edit_service(code, true) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "System Service is read-only",
        ));
    }
    let mut tx = state.pool.begin().await?;
    if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["SERVICE_EDIT"]).await? {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Missing privilege"));
    }
    let existing = import_target(&mut tx, code, overwrite, &headers).await?;
    let created = existing.is_none();
    let outcome = if let Some((current, mode)) = existing {
        super::super::catalog_validation::validate(&definition).map_err(|_| invalid())?;
        let fields = definition.as_object_mut().ok_or_else(invalid)?;
        fields.entry("description").or_insert(json!(""));
        fields
            .entry("connection_schema")
            .or_insert(json!({"params":{}}));
        for key in [
            "icon",
            "catalog",
            "capabilities",
            "mcp_config",
            "rest_config",
            "file_share_config",
            "messenger_config",
            "listener_config",
            "mail_config",
            "calendar_config",
            "carddav_config",
            "work_config",
        ] {
            fields.entry(key).or_insert(Value::Null);
        }
        fields.insert("expected_mcp_auth_type".into(), json!(mode));
        current.write(&mut tx, definition, state.encryption.as_deref()).await?
    } else {
        definitions::create_locked(&mut tx, definition, state.encryption.as_deref()).await?
    };
    let mut result = definition_result(outcome, &headers)?;
    result["created"] = json!(created);
    crate::core::events::Fact::ServiceImported.commit(tx).await?;
    Ok(Json(result))
}
