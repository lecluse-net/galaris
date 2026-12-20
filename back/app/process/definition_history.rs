//! Saved BPMN revisions are visible under the current definition's read policy.
//! Read the policy, page and comparison target from one consistent snapshot.

use std::collections::BTreeMap;

use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::FromRow;

use super::definition_store::{self, Definition};
use crate::core::{
    http::{ApiError, AppState, query_flag},
    user::Actor,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/processes/internal/definitions/{code}/history",
            get(history),
        )
        .route(
            "/api/processes/internal/definitions/{code}/history/{revision}",
            get(detail),
        )
}

#[derive(Deserialize)]
struct Page {
    page: Option<i64>,
    page_size: Option<i64>,
    exclude_current: Option<String>,
}

#[derive(FromRow, Deserialize)]
struct Revision {
    revision: i32,
    created_at: DateTime<Utc>,
    author_agent_id: Option<i32>,
}

impl Revision {
    fn metadata(self) -> Value {
        let precision = if self.created_at.timestamp_subsec_micros() == 0 {
            SecondsFormat::Secs
        } else {
            SecondsFormat::Micros
        };
        json!({"revision": self.revision,
            "created_at": self.created_at.to_rfc3339_opts(precision, false),
            "author_agent_id": self.author_agent_id})
    }
}

async fn history(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(code): Path<String>,
    query: Result<Query<Page>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid revision pagination",
        )
    };
    let Query(page) = query.map_err(|_| invalid())?;
    let number = page.page.unwrap_or(1);
    let limit = page.page_size.unwrap_or(50);
    if number < 1 || !(1..=500).contains(&limit) {
        return Err(invalid());
    }
    let offset = (number - 1).checked_mul(limit).ok_or_else(invalid)?;
    let exclude = query_flag(page.exclude_current.as_deref())?.unwrap_or(false);
    let (mut tx, scope) = definition_store::snapshot(&state, &actor, &headers).await?;
    let definition = Definition::read(&mut tx, &code, &actor, scope).await?;
    let result = definition.history(&mut tx, exclude, limit, offset).await?;
    tx.commit().await?;
    Ok(Json(result))
}

impl Definition {
    async fn history(
        &self,
        db: &mut sqlx::PgConnection,
        exclude: bool,
        limit: i64,
        offset: i64,
    ) -> Result<Value, sqlx::Error> {
        let (total, sqlx::types::Json(rows)): (i64, sqlx::types::Json<Vec<Revision>>) = sqlx::query_as(
            "WITH revisions AS NOT MATERIALIZED (
                 SELECT revision,created_at,author_agent_id FROM public.process_definition_revisions
                 WHERE process_id=$1 AND ($2::integer IS NULL OR revision<$2)
             ), page AS (
                 SELECT * FROM revisions ORDER BY revision DESC LIMIT $3 OFFSET $4
             )
             SELECT (SELECT count(*) FROM revisions),
                    coalesce(jsonb_agg(page ORDER BY revision DESC),'[]'::jsonb) FROM page",
        )
        .bind(self.id)
        .bind(exclude.then_some(self.revision))
        .bind(limit)
        .bind(offset)
        .fetch_one(db)
        .await?;
        Ok(json!({"items": rows.into_iter().map(Revision::metadata).collect::<Vec<_>>(),
            "total": total, "limit": limit, "offset": offset, "has_more": offset < total - limit}))
    }
}

#[derive(Deserialize)]
struct Sources {
    location: String,
    imports: BTreeMap<String, String>,
}

#[derive(FromRow)]
struct Comparison {
    #[sqlx(flatten)]
    metadata: Revision,
    content: String,
    historical: Option<sqlx::types::Json<Sources>>,
    current_revision: i32,
    current_xml: String,
    current: Option<sqlx::types::Json<Sources>>,
}

async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((code, revision)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let revision = revision.trim().parse::<i64>().map_err(|_| {
        ApiError::path_validation("revision", "int_parsing", "Input should be a valid integer")
    })?;
    let (mut tx, scope) = definition_store::snapshot(&state, &actor, &headers).await?;
    let definition = Definition::read(&mut tx, &code, &actor, scope).await?;
    let comparison = definition.comparison(&mut tx, revision).await?;
    tx.commit().await?;
    tokio::task::spawn_blocking(move || Json(comparison.response()))
        .await
        .map_err(|_| ApiError::internal())
}

impl Definition {
    async fn comparison(
        &self,
        db: &mut sqlx::PgConnection,
        revision: i64,
    ) -> Result<Comparison, ApiError> {
        sqlx::query_as(
            "SELECT r.revision,r.created_at,r.author_agent_id,r.bpmn_xml AS content,
                    r.bpmn_sources AS historical,d.revision AS current_revision,
                    d.bpmn_xml AS current_xml,c.bpmn_sources AS current
             FROM public.process_definition_revisions r
             JOIN public.process_definitions d ON d.id=r.process_id
             LEFT JOIN public.process_definition_revisions c
                ON c.process_id=d.id AND c.revision=d.revision
             WHERE r.process_id=$1 AND r.revision=$2::bigint",
        )
        .bind(self.id)
        .bind(revision)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Process revision not found"))
    }
}

// Python splitlines() ignores the line terminator, including the final one.
// The common comparator retains it, so give each logical line exactly one LF.
fn normalized(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                chars.next_if_eq(&'\n');
                out.push('\n');
            }
            '\x0b' | '\x0c' | '\x1c'..='\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}' => {
                out.push('\n')
            }
            _ => out.push(c),
        }
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

impl Comparison {
    fn response(self) -> Value {
        let (additions, deletions) = crate::app::document::line_changes(
            &normalized(&self.content),
            &normalized(&self.current_xml),
        );
        let mut diff = json!({"revision": self.metadata.revision, "current_revision": self.current_revision,
            "additions": additions, "deletions": deletions});
        let mut detail = self.metadata.metadata();
        detail["content"] = Value::String(self.content);
        if self.historical.is_some() || self.current.is_some() {
            let empty = BTreeMap::new();
            let old = self.historical.as_deref();
            let new = self.current.as_deref();
            let before = old.map_or(&empty, |s| &s.imports);
            let after = new.map_or(&empty, |s| &s.imports);
            diff["import_changes"] = json!({
                "added": after.keys().filter(|k| !before.contains_key(*k)).collect::<Vec<_>>(),
                "removed": before.keys().filter(|k| !after.contains_key(*k)).collect::<Vec<_>>(),
                "modified": before.keys().filter(|k| after.get(*k).is_some_and(|v| v != &before[*k])).collect::<Vec<_>>(),
                "location_changed": old.map(|s| &s.location) != new.map(|s| &s.location)
            });
            if let Some(source) = old {
                detail["location"] = json!(source.location);
                detail["imports"] = json!(source.imports);
            }
        }
        json!({"detail": detail, "diff": diff})
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use sqlx::PgPool;
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    use super::*;
    use crate::app::process::sharing_router::tests::{token, user};
    use crate::core::params::{self, crypto::Encryption};

    #[tokio::test]
    #[ignore = "requires the synchronized disposable Rust integration database"]
    async fn postgres_process_definition_history_pages_diffs_and_revocation() {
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
        let share = Uuid::new_v4();
        let code = format!("history-{share}");
        let owner = user(&pool, &format!("owner-{share}"), true).await;
        let reader = user(&pool, &format!("reader-{share}"), true).await;
        let old = json!({"location":"before.bpmn", "imports":{"a":"before", "b":"removed"}});
        let new = json!({"location":"after.bpmn", "imports":{"a":"after", "c":"added"}});
        sqlx::query(
            "WITH config AS (
                INSERT INTO public.share_configs(id,resource_kind,global_access)
                VALUES($1,'process',1) RETURNING id
             ), service AS (
                INSERT INTO public.services(code,label,description,connection_schema)
                VALUES($2,'Synthetic','','{}') RETURNING id
             ), definition AS (
                INSERT INTO public.process_definitions(service_id,engine_process_id,label,code,
                    bpmn_xml,owner_user_id,share_id,share_kind,revision,global_access)
                SELECT service.id,$2,'Synthetic',$2,$4,$3,config.id,'process',3,1 FROM service,config
                RETURNING id
             )
             INSERT INTO public.process_definition_revisions(id,process_id,revision,bpmn_xml,bpmn_sources)
             SELECT gen_random_uuid(),id,v.revision,v.xml,v.sources FROM definition
             CROSS JOIN (VALUES (1,'<first/>',NULL::jsonb),(2,$5,$6),(3,$4,$7)) v(revision,xml,sources)"
        ).bind(share).bind(&code).bind(owner.0)
            .bind("<root>\n<new/>\n<extra/>\n</root>\n").bind("<root>\r\n<old/>\r\n</root>")
            .bind(&old).bind(&new).execute(&pool).await.unwrap();
        let master = std::env::var("ENCRYPTION_MASTER_KEY")
            .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
        let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
        let key = params::auth_key(&pool, &encryption).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/api/processes/internal/definitions/{code}/history",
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
        let bearer = token(&reader, &key);
        let get = |suffix: &str| {
            client
                .get(format!("{url}{suffix}"))
                .bearer_auth(&bearer)
                .send()
        };
        let page: Value = get("?page_size=1&exclude_current=true")
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(page["total"], 2);
        assert_eq!(page["has_more"], true);
        assert_eq!(page["items"][0]["revision"], 2);
        assert!(page["items"][0].get("content").is_none());
        let last: Value = get("?page_size=1&page=3")
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(last["items"][0]["revision"], 1);
        assert_eq!(last["has_more"], false);
        assert_eq!(
            get("?page_size=500").await.unwrap().status(),
            StatusCode::OK
        );
        assert_eq!(
            get("?page_size=501").await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(get("/4").await.unwrap().status(), StatusCode::NOT_FOUND);
        let entry: Value = get("/2")
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(entry["detail"]["imports"], old["imports"]);
        assert_eq!(
            entry["diff"],
            json!({
                "revision": 2, "current_revision": 3, "additions": 2, "deletions": 1,
                "import_changes": {"added":["c"], "removed":["b"], "modified":["a"], "location_changed":true}
            })
        );
        sqlx::query("UPDATE public.share_configs SET global_access=0 WHERE id=$1")
            .bind(share)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(get("").await.unwrap().status(), StatusCode::FORBIDDEN);
        assert_eq!(get("/2").await.unwrap().status(), StatusCode::FORBIDDEN);
        super::super::definition_maintenance::verify(
            &pool,
            &client,
            &url,
            &bearer,
            &token(&owner, &key),
            share,
            reader.0,
        )
        .await;
        shutdown.cancel();
        server.await.unwrap().unwrap();
    }
}
