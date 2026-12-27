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

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_process_external_resource_metadata_rechecks_agent_access()
-> Result<(), Box<dyn std::error::Error>> {
    let pool =
        sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    let mut tx = pool.begin().await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&mut *tx)
            .await?,
        "rust_test"
    );
    let run = Uuid::new_v4();
    let work = Uuid::new_v4();
    let id = Uuid::new_v4();
    let agent:i32 = sqlx::query_scalar(
        "WITH owner AS (
            INSERT INTO users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id
        ), title AS (INSERT INTO titles(label,gender) VALUES('Synthetic','F') RETURNING id)
        INSERT INTO agents(code,user_id,title_id,first_name,last_name)
        SELECT $2,owner.id,title.id,'Synthetic','Process' FROM owner,title RETURNING id"
    ).bind(format!("files-{run}@example.invalid")).bind(format!("files-{run}")).fetch_one(&mut *tx).await?;
    sqlx::query(
        "WITH source AS (
        INSERT INTO files(id,name,original_name,media_type,size_bytes,sha256,backend,storage_key)
        VALUES($1,'report.txt','report.txt','text/plain',13,repeat('a',64),'disk',$2) RETURNING id)
        INSERT INTO file_owners(id,file_id,agent_id) SELECT gen_random_uuid(),id,$3 FROM source",
    )
    .bind(id)
    .bind(storage::file_key(id))
    .bind(agent)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO params(name,value) VALUES($1,'600'),($2,'https://callback.example.invalid/')
        ON CONFLICT(name) DO UPDATE SET value=excluded.value",
    )
    .bind(TTL)
    .bind(BASE_URL)
    .execute(&mut *tx)
    .await?;
    let uri = format!("file://{id}");
    let mut req: Request = serde_json::from_value(json!({
        "workflow_id":"external","agent_id":agent,"work_id":work,"runtime":"internal",
        "files":[{"uri":format!(" {} ",uri.to_uppercase()), "slot":"input","description":"Draft"},{"uri":uri}]
    }))?;
    let before = Utc::now();
    let refs = files(&mut tx, &req, run).await.unwrap();
    assert_eq!(refs.len(), 2);
    assert_ne!(refs[0]["id"], refs[1]["id"]);
    assert_eq!(refs[0]["slot"], "input");
    assert_eq!(refs[0]["description"], "Draft");
    assert!(refs[1]["slot"].is_null());
    for item in &refs {
        let key = item["id"].as_str().unwrap();
        assert_eq!(key.len(), 32);
        assert_eq!(item["uri"], uri);
        assert_eq!(item["work_id"], json!(work));
        assert_eq!(item["filename"], "report.txt");
        assert_eq!(item["content_type"], "text/plain");
        assert_eq!(item["size"], 13);
        assert_eq!(
            item["download_url"],
            format!("https://callback.example.invalid/api/processes/runs/{run}/files/{key}")
        );
        let expiry: chrono::DateTime<Utc> = serde_json::from_value(item["expires_at"].clone())?;
        assert!(
            expiry >= before + TimeDelta::seconds(600)
                && expiry <= Utc::now() + TimeDelta::seconds(600)
        );
    }
    let owner = req.agent_id;
    req.agent_id = -1;
    assert_eq!(
        files(&mut tx, &req, run).await.unwrap_err().status(),
        StatusCode::FORBIDDEN
    );
    req.agent_id = owner;
    sqlx::query("UPDATE files SET size_bytes=$2 WHERE id=$1")
        .bind(id)
        .bind(536_870_913_i64)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        files(&mut tx, &req, run).await.unwrap()[0]["size"],
        536_870_913
    );
    sqlx::query("DELETE FROM file_owners WHERE file_id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        files(&mut tx, &req, run).await.unwrap_err().status(),
        StatusCode::FORBIDDEN
    );
    req.files.truncate(1);
    req.files[0].uri = "file:///synthetic/unmanaged.txt".to_owned();
    assert_eq!(
        files(&mut tx, &req, run).await.unwrap_err().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // Browser providers authorize at dispatch and download. Admission
    // issues a slot, without claiming that the source is readable.
    for resource in ["console://folder/", "https://example.invalid/file"] {
        req.files[0].uri = resource.to_owned();
        let pending = files(&mut tx, &req, run).await.unwrap();
        assert_eq!(pending[0]["provider_resource"], true);
        assert!(pending[0]["size"].is_null());
        assert_eq!(pending[0]["uri"], resource);
    }
    tx.rollback().await?;
    Ok(())
}
