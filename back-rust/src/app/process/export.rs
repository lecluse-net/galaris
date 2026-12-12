//! Administrative diagnostic export. Use an allow-list for run columns and
//! redact every nested payload before measuring its size or returning a preview.

use std::io::{self, Write};

use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;

use super::run_access::visible_run_query;
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized, optional_timestamp, timestamp},
    user::Actor,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/runs/{id}/export", get(export))
}

#[derive(Deserialize)]
struct Page {
    after_event: Option<i64>,
    page_size: Option<i64>,
}

// The export uses the persisted ProcessRunRead fields and its defaults.
// The enriched list/detail projections include additional derived information.
#[derive(FromRow, Serialize)]
struct Diagnostic {
    id: Uuid,
    process_id: i32,
    launcher_agent_id: i32,
    work_id: Option<Uuid>,
    await_work_id: Option<Uuid>,
    service_code: String,
    engine_run_id: Option<String>,
    correlation_id: String,
    status: String,
    input: Value,
    output: Option<Value>,
    engine_metadata: Value,
    error_code: Option<String>,
    error_message: Option<String>,
    #[serde(serialize_with = "optional_timestamp")]
    started_at: Option<DateTime<Utc>>,
    #[serde(serialize_with = "optional_timestamp")]
    finished_at: Option<DateTime<Utc>>,
    #[serde(serialize_with = "timestamp")]
    created_at: DateTime<Utc>,
    #[serde(serialize_with = "optional_timestamp")]
    updated_at: Option<DateTime<Utc>>,
}

#[derive(FromRow)]
struct Snapshots {
    #[sqlx(flatten)]
    run: Diagnostic,
    raw_snapshot: Option<Value>,
    launch_snapshot: Value,
}

#[derive(FromRow, Serialize)]
struct Event {
    id: i32,
    run_id: Uuid,
    event_id: Option<String>,
    source: String,
    event_type: String,
    payload: Value,
    #[serde(serialize_with = "timestamp")]
    created_at: DateTime<Utc>,
}

async fn export(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<String>,
    query: Result<Query<Page>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid process export request",
        )
    };
    let id = Uuid::parse_str(&id).map_err(|_| invalid())?;
    let Query(page) = query.map_err(|_| invalid())?;
    let after = page.after_event.unwrap_or(0);
    let limit = page.page_size.unwrap_or(50);
    if after < 0 || !matches!(limit, 10 | 20 | 50 | 100 | 500) {
        return Err(invalid());
    }
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let admin = &["PROCESS_ADMIN"];
    if !authorize::check_any_in(&mut *tx, &actor, admin).await? {
        return Err(authorize::missing_privileges(&headers, admin));
    }
    let global = authorize::check_any_in(&mut *tx, &actor, &["AGENT_MANAGE_ALL"]).await?;
    let sql = visible_run_query(
        "r.id,r.process_id,r.launcher_agent_id,r.work_id,r.await_work_id,
         r.engine_code AS service_code,r.engine_run_id,r.correlation_id,r.status,
         r.input,r.output,r.engine_metadata,r.error_code,r.error_message,
         r.started_at,r.finished_at,r.created_at,r.updated_at,r.raw_snapshot,r.launch_snapshot",
        "",
    );
    let row: Snapshots = sqlx::query_as(&sql)
        .bind(id)
        .bind(actor.user.id)
        .bind(global)
        .bind(None::<i32>)
        .bind(true)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                localized(
                    &headers,
                    ["Run not found.", "Exécution introuvable.", "未找到运行。"],
                ),
            )
        })?;
    let mut events = Vec::new();
    let mut last = None;
    let mut next = None;
    {
        let mut rows = sqlx::query_as::<_, Event>(
            "SELECT id,run_id,event_id,source,event_type,payload,created_at
             FROM public.process_run_events
             WHERE run_id=$1 AND id>$2::bigint ORDER BY id LIMIT $3",
        )
        .bind(id)
        .bind(after)
        .bind(limit + 1)
        .fetch(&mut *tx);
        while let Some(event) = rows.try_next().await? {
            if events.len() == limit as usize {
                next = last;
                break;
            }
            last = Some(event.id);
            events.push(sanitize(
                serde_json::to_value(event).map_err(|_| ApiError::internal())?,
                false,
            )?);
        }
    }
    tx.commit().await?;
    let mut run = serde_json::to_value(row.run).map_err(|_| ApiError::internal())?;
    run["workflow_id"] = Value::Null;
    run["process_label"] = Value::Null;
    run["launcher_agent_code"] = Value::Null;
    run["fresh"] = Value::Bool(true);
    run["summary"] = Value::String(String::new());
    let mut result = json!({"version":1,"next_event":next});
    result["run"] = sanitize(run, false)?;
    result["events"] = Value::Array(events);
    result["raw_snapshot"] = sanitize(row.raw_snapshot.unwrap_or(Value::Null), false)?;
    result["launch_snapshot"] = sanitize(row.launch_snapshot, true)?;
    Ok(Json(result))
}

const MAX_BYTES: usize = 65_536;
const TRUNCATED: &str = "...(truncated)";

fn redact(value: &mut Value, depth: usize, launch: bool, max_bytes: usize) {
    if depth >= 10 {
        *value = Value::String(TRUNCATED.into());
        return;
    }
    match value {
        Value::Array(items) => {
            for item in items {
                redact(item, depth + 1, launch, max_bytes);
            }
        }
        Value::Object(fields) => {
            for (key, child) in fields {
                // Python str.strip also treats the ASCII information separators
                // as whitespace when checking the original key for credentials.
                let key = key
                    .trim_matches(|c: char| c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}'))
                    .to_lowercase()
                    .replace('-', "_");
                if matches!(
                    key.as_str(),
                    "token"
                        | "secret"
                        | "api_key"
                        | "apikey"
                        | "password"
                        | "authorization"
                        | "x_n8n_api_key"
                        | "cookie"
                        | "set_cookie"
                        | "bearer"
                        | "credential"
                        | "credentials"
                        | "private_key"
                        | "access_token"
                        | "refresh_token"
                        | "callback_token"
                ) || launch && key == "download_url"
                {
                    *child = Value::String("***".into());
                } else {
                    redact(child, depth + 1, launch, max_bytes);
                }
            }
        }
        Value::String(text) if text.len() > max_bytes => {
            text.truncate(text.floor_char_boundary(max_bytes));
            text.push_str(TRUNCATED);
        }
        _ => {}
    }
}

// Use the separator spacing of json.dumps(ensure_ascii=False) when deciding
// whether a diagnostic has reached the Python export's UTF-8 byte limit.
struct ExportFormat;
impl serde_json::ser::Formatter for ExportFormat {
    fn begin_array_value<W: Write + ?Sized>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }
    fn begin_object_key<W: Write + ?Sized>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        self.begin_array_value(w, first)
    }
    fn begin_object_value<W: Write + ?Sized>(&mut self, w: &mut W) -> io::Result<()> {
        w.write_all(b": ")
    }
}

fn sanitize(value: Value, launch: bool) -> Result<Value, ApiError> {
    sanitize_bounded(value, launch, MAX_BYTES)
}

pub(super) fn sanitize_bounded(
    mut value: Value,
    launch: bool,
    max_bytes: usize,
) -> Result<Value, ApiError> {
    redact(&mut value, 0, launch, max_bytes);
    let mut encoded = Vec::new();
    value
        .serialize(&mut serde_json::Serializer::with_formatter(
            &mut encoded,
            ExportFormat,
        ))
        .map_err(|_| ApiError::internal())?;
    if encoded.len() <= max_bytes {
        return Ok(value);
    }
    if let Value::String(text) = value {
        return Ok(Value::String(
            text.chars().take(max_bytes).collect::<String>() + TRUNCATED,
        ));
    }
    let mut preview = String::from_utf8(encoded).map_err(|_| ApiError::internal())?;
    preview.truncate(preview.floor_char_boundary(max_bytes));
    preview.push_str(TRUNCATED);
    Ok(json!({"_truncated": true, "preview":preview}))
}
#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use serde_json::Value;
    use sqlx::PgPool;
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    use super::*;
    use crate::app::process::sharing_router::tests::{token, user};
    use crate::core::params::{self, crypto::Encryption};

    #[tokio::test]
    #[ignore = "requires the synchronized disposable Rust integration database"]
    async fn postgres_process_run_export_checks_scope_and_masks_credentials() {
        let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT current_database()")
                .fetch_one(&pool)
                .await
                .unwrap(),
            "rust_test"
        );
        let account = user(&pool, &format!("export-{}", Uuid::new_v4()), false).await;
        let master = std::env::var("ENCRYPTION_MASTER_KEY")
            .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
        let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
        let key = params::auth_key(&pool, &encryption).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let run = Uuid::new_v4();
        let url = format!(
            "http://{}/api/processes/runs/{run}/export",
            listener.local_addr().unwrap()
        );
        let shutdown = CancellationToken::new();
        let state = AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: Some(encryption),
            shutdown: shutdown.clone(),
        };
        let stop = shutdown.clone();
        let server = tokio::spawn(async move {
            axum::serve(listener, crate::app::process::routes().with_state(state))
                .with_graceful_shutdown(stop.cancelled_owned())
                .await
        });
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(8))
            .build()
            .unwrap();
        let bearer = token(&account, &key);
        let get = |query: &str| {
            client
                .get(format!("{url}{query}"))
                .bearer_auth(&bearer)
                .send()
        };
        assert_eq!(
            client.get(&url).send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(get("").await.unwrap().status(), StatusCode::FORBIDDEN);
        let owner = user(&pool, &format!("launcher-{run}"), false).await;
        sqlx::query(
            "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id),
             agent AS (
                INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
                SELECT $1,$2,id,'Synthetic','Export' FROM title RETURNING id
             ), config AS (
                INSERT INTO public.share_configs(id,resource_kind)
                VALUES(gen_random_uuid(),'process') RETURNING id
             ), service AS (
                INSERT INTO public.services(code,label,description,connection_schema)
                VALUES($1,'Synthetic','','{}') RETURNING id
             ), definition AS (
                INSERT INTO public.process_definitions(service_id,engine_process_id,label,share_id,share_kind)
                SELECT service.id,$1,'Synthetic',config.id,'process' FROM service,config RETURNING id
             ), run AS (
                INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,
                    correlation_id,callback_token,launch_snapshot,raw_snapshot)
                SELECT $3,definition.id,agent.id,'fixture',$1,'hidden-callback',$4,$5
                FROM definition,agent RETURNING id
             )
             INSERT INTO public.process_run_events(run_id,source,event_type,payload)
             SELECT run.id,'fixture','synthetic',jsonb_build_object('index',i,' API-Key ','hidden-key')
             FROM run,generate_series(1,12) i"
        ).bind(format!("export-{run}")).bind(owner.0).bind(run)
            .bind(json!({"files":[{"download_url":"hidden-url"}],"future":"keep"}))
            .bind(json!({"token":"hidden-token","receipt":"safe"})).execute(&pool).await.unwrap();
        for code in ["PROCESS_ADMIN", "AGENT_MANAGE_ALL"] {
            sqlx::query(
                "INSERT INTO public.role_privileges(role_id,privilege_id)
                         SELECT $1,id FROM public.privileges WHERE code=$2",
            )
            .bind(account.1)
            .bind(code)
            .execute(&pool)
            .await
            .unwrap();
            if code == "PROCESS_ADMIN" {
                assert_eq!(get("").await.unwrap().status(), StatusCode::NOT_FOUND);
            }
        }
        for invalid in ["?page_size=11", "?after_event=-1"] {
            assert_eq!(
                get(invalid).await.unwrap().status(),
                StatusCode::UNPROCESSABLE_ENTITY
            );
        }
        let first: Value = get("?page_size=10")
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(!first.to_string().contains("hidden-"));
        assert!(first["run"].get("callback_token").is_none());
        assert_eq!(first["run"]["service_code"], "fixture");
        assert_eq!(
            first["raw_snapshot"],
            json!({"token":"***","receipt":"safe"})
        );
        assert_eq!(first["launch_snapshot"]["files"][0]["download_url"], "***");
        assert_eq!(first["launch_snapshot"]["future"], "keep");
        assert_eq!(first["events"].as_array().unwrap().len(), 10);
        assert_eq!(first["next_event"], first["events"][9]["id"]);
        let second: Value = get(&format!("?after_event={}", first["next_event"]))
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(second["events"].as_array().unwrap().len(), 2);
        assert_eq!(second["events"][0]["payload"]["index"], 11);
        assert_eq!(second["next_event"], Value::Null);
        let stored: String = sqlx::query_scalar(
            "SELECT raw_snapshot->>'token' FROM public.process_runs WHERE id=$1",
        )
        .bind(run)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(stored, "hidden-token");
        shutdown.cancel();
        server.await.unwrap().unwrap();
    }

    #[test]
    fn diagnostic_preview_redacts_before_cutting_utf8() {
        let cleaned = sanitize(
            json!({"authorization":"hidden","message":"é".repeat(MAX_BYTES)}),
            false,
        )
        .unwrap();
        assert_eq!(cleaned["_truncated"], true);
        let preview = cleaned["preview"].as_str().unwrap();
        assert!(!preview.contains("hidden"));
        assert!(preview.ends_with(TRUNCATED));
        assert!(preview.len() <= MAX_BYTES + TRUNCATED.len());
    }
}
