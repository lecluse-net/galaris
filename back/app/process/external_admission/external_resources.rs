//! Prepare launch capabilities for files selected from authorized resources.
//! The durable snapshot contains the URI and metadata, never file contents.
use axum::http::StatusCode;
use chrono::{TimeDelta, Utc};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use super::external_inputs::Request;
use crate::{
    app::file_share,
    core::{http::ApiError, params, storage},
};

const TTL: &str = "PROCESS_FILE_REF_TTL_SECONDS";
pub(in crate::app::process) const BASE_URL: &str = "PROCESS_GALARIS_BASE_URL";

pub(in crate::app::process) fn download_base(stored: Option<&str>) -> String {
    let base = params::normalized_runtime_value(BASE_URL, stored)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            std::env::var("APP_HOST").unwrap_or_else(|_| "http://localhost:8484".into())
        });
    base.trim_end_matches('/').to_owned()
}

pub(in crate::app::process) fn content_type<'a>(name: &str, media_type: &'a str) -> &'a str {
    if media_type.is_empty() {
        mime_guess::from_path(name)
            .first_raw()
            .unwrap_or("application/octet-stream")
    } else {
        media_type
    }
}

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid file resource URI",
    )
}

/// A callback authorizes one slot on one run. It cannot grant an
/// unprivileged user access to an arbitrary resource, so reconstruct the
/// exact role and verify launch authority before resolving a provider URI.
pub(in crate::app::process) async fn actor(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    run: Uuid,
    agent: i32,
) -> Result<crate::core::user::Actor, ApiError> {
    let denied = || {
        ApiError::new(
            StatusCode::FORBIDDEN,
            "The file source is no longer available",
        )
    };
    let (user,role,retry,definition,workflow) = sqlx::query_as::<_,(i32,Option<i32>,bool,i32,String)>(
        "SELECT requester_user_id,(launch_snapshot->>'external_dispatch_role_id')::integer,
                launch_snapshot->>'external_dispatch_retry_source' IS NOT NULL,
                process_id,launch_snapshot->>'workflow_id' FROM public.process_runs
         WHERE id=$1 AND launcher_agent_id=$2 AND requester_user_id IS NOT NULL AND deleted_at IS NULL
           AND engine_code='n8n' AND launch_snapshot->>'external_dispatch_runtime'='rust'
           AND launch_snapshot ? 'external_dispatch_role_id' FOR SHARE",
    ).bind(run).bind(agent).fetch_optional(&mut **tx).await?.ok_or_else(denied)?;
    let grants = super::super::run_access::Grants::lock_execution(tx, user, role).await?;
    if !grants.any(if retry {
        super::super::external_refresh::CONTROL
    } else {
        &["PROCESS_LAUNCH"]
    }) || !crate::app::agent::lock_managed(tx, agent, user, grants.management().0).await?
        || !super::eligible(tx, agent, &workflow)
            .await?
            .is_some_and(|(id, _)| id == definition)
    {
        return Err(denied());
    }
    Ok(crate::core::user::Actor {
        user: crate::core::user::profile(&mut **tx, user).await?,
        role_id: role,
        web_session: false,
        session_family: None,
        auth_version: 0,
        api_token_label: None,
        api_token_hash: None,
    })
}

pub(super) async fn files(
    db: &mut PgConnection,
    req: &Request,
    run: Uuid,
) -> Result<Vec<Value>, ApiError> {
    if req.files.is_empty() {
        return Ok(Vec::new());
    }
    let ids = req
        .files
        .iter()
        .filter_map(|request| {
            file_share::managed::file_id(&request.uri.trim().to_ascii_lowercase())
        })
        .collect::<Vec<_>>();
    let settings = params::stored_values_in(&mut *db, &[TTL, BASE_URL]).await?;
    let setting = |name| settings.get(name).and_then(Option::as_deref);
    let ttl = params::normalized_runtime_value(TTL, setting(TTL))
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(3600);
    let expiry = TimeDelta::try_seconds(ttl)
        .and_then(|duration| Utc::now().checked_add_signed(duration))
        .ok_or_else(ApiError::internal)?;
    let base = download_base(setting(BASE_URL));
    let metadata = file_share::managed_metadata(db, req.agent_id, &ids).await?;
    let mut result = Vec::with_capacity(req.files.len());
    // Distinct slot bindings to the same file have independent opaque IDs.
    for input in &req.files {
        let uri = input.uri.trim();
        let id = Uuid::new_v4().simple().to_string();
        let mut reference = json!({
            "kind":"galaris_file_ref", "id":id, "uri":uri,
            "runtime":req.runtime, "work_id":req.work_id,
            "description":input.description, "slot":input.slot,
            "download_url":format!("{base}/api/processes/runs/{run}/files/{id}"),
            "expires_at":expiry
        });
        if let Some(file) = file_share::managed::file_id(&uri.to_ascii_lowercase()) {
            let (name, media_type, size) = metadata
                .get(&file)
                .ok_or_else(|| ApiError::new(StatusCode::FORBIDDEN, "Managed file unavailable"))?;
            let filename = storage::display_name(name).ok_or_else(invalid)?;
            reference["uri"] = json!(format!("file://{file}"));
            reference["content_type"] = json!(content_type(&filename, media_type));
            reference["filename"] = json!(filename);
            reference["size"] = json!(size);
        } else {
            // Provider access may involve I/O. Resolve it in the dispatcher
            // outside the admission lock and again on an actual download.
            if !uri.contains("://")
                || uri.contains('\0')
                || uri.to_ascii_lowercase().starts_with("file://")
            {
                return Err(invalid());
            }
            reference["provider_resource"] = json!(true);
            reference["filename"] = json!("attachment");
            reference["content_type"] = json!("application/octet-stream");
            reference["size"] = Value::Null;
        }
        result.push(reference);
    }
    Ok(result)
}

#[cfg(test)]
include!("../tests/external_admission/external_resources/cases.rs");
