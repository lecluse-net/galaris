//! Prepare launch capabilities for the managed files supported by run_download.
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

pub(in crate::app::process) const MAX_BYTES: u64 = 512 * 1024 * 1024;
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
        .map(|request| {
            file_share::managed::file_id(&request.uri.trim().to_ascii_lowercase())
                .ok_or_else(invalid)
        })
        .collect::<Result<Vec<_>, _>>()?;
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
    let mut result = Vec::with_capacity(ids.len());
    // Distinct slot bindings to the same file have independent opaque IDs.
    for (input, file) in req.files.iter().zip(ids) {
        let (name, media_type, size) = metadata
            .get(&file)
            .ok_or_else(|| ApiError::new(StatusCode::FORBIDDEN, "Managed file unavailable"))?;
        if *size > MAX_BYTES {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("File file://{file} exceeds the {MAX_BYTES}-byte process limit."),
            ));
        }
        let filename = storage::display_name(name).ok_or_else(invalid)?;
        let content_type = content_type(&filename, media_type);
        let id = Uuid::new_v4().simple().to_string();
        result.push(json!({
            "kind":"galaris_file_ref", "id":id, "uri":format!("file://{file}"),
            "runtime":req.runtime, "work_id":req.work_id, "filename":filename,
            "content_type":content_type, "size":size,
            "description":input.description, "slot":input.slot,
            "download_url":format!("{base}/api/processes/runs/{run}/files/{id}"),
            "expires_at":expiry
        }));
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
        .bind(MAX_BYTES as i64 + 1)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        files(&mut tx, &req, run).await.unwrap_err().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    sqlx::query("DELETE FROM file_owners WHERE file_id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        files(&mut tx, &req, run).await.unwrap_err().status(),
        StatusCode::FORBIDDEN
    );
    for unavailable in [
        "file:///tmp/secret.txt",
        "console://folder/",
        "https://example.invalid/file",
    ] {
        req.files[1].uri = unavailable.to_owned();
        assert_eq!(
            files(&mut tx, &req, run).await.unwrap_err().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    tx.rollback().await?;
    Ok(())
}
