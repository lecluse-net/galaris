//! Search Process references without exposing diagrams, inputs or run data.

use axum::{
    Json, Router,
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    ProcessReference,
    run_access::{NATIVE_ACL, PRINCIPALS, SHARE_CONFIG, visible_run_projection},
};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

mod preview;
pub(super) use preview::routes as preview_routes;

const READ: &[&str] = &["PROCESS_READ", "PROCESS_EDIT", "PROCESS_ADMIN"];

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/internal/resource-options", get(search))
}

#[derive(Deserialize)]
struct Search {
    #[serde(default)]
    query: String,
    agent_id: Option<i32>,
}

#[derive(Serialize)]
struct OptionEntry {
    uri: String,
    title: String,
    context: &'static str,
}

fn entry(reference: ProcessReference, title: String) -> OptionEntry {
    OptionEntry {
        uri: reference.uri(),
        title,
        context: reference.kind(),
    }
}

async fn search(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    input: Result<Query<Search>, QueryRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    if !authorize::check_any_in(&mut *tx, &actor, READ).await? {
        return Err(authorize::missing_privileges(&headers, READ));
    }
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid Process search");
    let Query(Search { query, agent_id }) = input.map_err(|_| invalid())?;
    if query.chars().count() > 200 || query.contains('\0') || agent_id.is_some_and(|id| id <= 0) {
        return Err(invalid());
    }
    let (global, admin) = scope(&mut tx, &actor, agent_id).await?;
    let user = actor.user.id;
    let term = query
        .replace('/', "//")
        .replace('%', "/%")
        .replace('_', "/_");
    let pattern = format!("%{term}%");
    sqlx::query("SET LOCAL jit = off").execute(&mut *tx).await?;
    // Both lists are bounded independently, under one snapshot. A native run
    // can still be selected when a legacy definition has no inline diagram.
    let definitions: Vec<(String, String)> = sqlx::query_as(&format!(
        "{PRINCIPALS}
         SELECT d.code, d.label FROM public.process_definitions d
         {SHARE_CONFIG}
         WHERE d.deleted_at IS NULL AND d.code IS NOT NULL AND d.bpmn_xml IS NOT NULL
           AND d.label ILIKE $1 ESCAPE '/' AND {NATIVE_ACL}
         ORDER BY d.label, d.id LIMIT 25"
    ))
    .bind(&pattern)
    .bind(user)
    .bind(global)
    .bind(agent_id)
    .bind(admin)
    .fetch_all(&mut *tx)
    .await?;
    let runs_sql = visible_run_projection(
        "r.id, d.label",
        "",
        "r.engine_code='galaris' AND d.label ILIKE $1 ESCAPE '/'",
    );
    let runs: Vec<(Uuid, String)> = sqlx::query_as(&format!(
        "{runs_sql} ORDER BY r.created_at DESC, r.id LIMIT 25"
    ))
    .bind(&pattern)
    .bind(user)
    .bind(global)
    .bind(agent_id)
    .bind(admin)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;

    let mut entries = Vec::with_capacity(definitions.len() + runs.len());
    for (code, title) in definitions {
        entries.push(entry(ProcessReference::Definition(code), title));
    }
    for (id, label) in runs {
        let title = format!("{label} · {}", &id.to_string()[..8]);
        entries.push(entry(ProcessReference::Run(id), title));
    }
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(entries),
    ))
}

#[cfg(test)]
pub(super) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    base: &str,
    run: Uuid,
    agent: i32,
    [owner, reader, denied]: [String; 3],
) {
    use serde_json::{Value, json};

    let label = format!("Resource_{run}%");
    let code: String = sqlx::query_scalar(
        "UPDATE public.process_definitions SET label=$1, bpmn_xml='<definitions/>'
         WHERE id=(SELECT process_id FROM public.process_runs WHERE id=$2) RETURNING code",
    )
    .bind(&label)
    .bind(run)
    .fetch_one(pool)
    .await
    .unwrap();
    let expected = json!([
        {"uri":format!("galaris://processes/{code}"),"title":label,"context":"process"},
        {"uri":format!("galaris://processes/runs/{run}"),
         "title":format!("{label} · {}", &run.to_string()[..8]),"context":"process_run"}
    ]);
    let request = |root: &str, token: &str, query: &str, as_agent: bool| {
        let mut url = url::Url::parse(&format!("{root}/internal/resource-options")).unwrap();
        url.query_pairs_mut().append_pair("query", query);
        if as_agent {
            url.query_pairs_mut()
                .append_pair("agent_id", &agent.to_string());
        }
        client.get(url).bearer_auth(token).send()
    };
    let response = request(base, &owner, &label.to_lowercase(), true)
        .await
        .unwrap();
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    assert_eq!(response.json::<Value>().await.unwrap(), expected);
    let refused = request(base, &reader, &label, true).await.unwrap();
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let refused = request(base, &denied, &label, false).await.unwrap();
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let invalid = request(base, &owner, &"é".repeat(201), false)
        .await
        .unwrap();
    assert_eq!(invalid.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let literal = request(base, &owner, &format!("{label}_"), false)
        .await
        .unwrap();
    assert_eq!(literal.json::<Value>().await.unwrap(), json!([]));
    let xml = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" targetNamespace="urn:preview">
       <process id="example" isExecutable="true">
        <startEvent id="current"/><endEvent id="end"/>
        <sequenceFlow id="link" sourceRef="current" targetRef="end"/>
       </process></definitions>"#;
    sqlx::query("UPDATE public.process_definitions SET bpmn_xml=$2 WHERE code=$1")
        .bind(&code)
        .bind(xml)
        .execute(pool)
        .await
        .unwrap();
    let definition = format!("galaris://process/{code}");
    let execution = format!("galaris://processes/runs/{run}");
    let preview = |jwt: &str, uri: &str, thumbnail: bool, selected: bool| {
        let mut url = url::Url::parse(&format!("{base}/internal/resource-preview")).unwrap();
        url.query_pairs_mut()
            .append_pair("uri", uri)
            .append_pair("thumbnail", &thumbnail.to_string());
        if selected {
            url.query_pairs_mut()
                .append_pair("agent_id", &agent.to_string());
        }
        client.get(url).bearer_auth(jwt).send()
    };
    assert_eq!(
        preview(&owner, "file://source", false, false)
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        preview(&owner, &execution, false, true)
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let snapshot: Value =
        sqlx::query_scalar("SELECT launch_snapshot FROM process_runs WHERE id=$1")
            .bind(run)
            .fetch_one(pool)
            .await
            .unwrap();
    let frozen = json!({"process_label":"Original title","definition":{"revision":12,"graph":{"nodes":[{"id":"at_launch"}]}}});
    sqlx::query("UPDATE process_runs SET launch_snapshot=$2 WHERE id=$1")
        .bind(run)
        .bind(frozen)
        .execute(pool)
        .await
        .unwrap();
    for uri in [&definition, &execution] {
        assert_eq!(
            preview(&denied, uri, false, false).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            preview(&reader, uri, false, true).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            preview(&owner, uri, true, true).await.unwrap().status(),
            StatusCode::OK
        );
    }
    for access in [0, 1, 0] {
        sqlx::query(
            "UPDATE public.share_configs SET global_access=$1
             WHERE id=(SELECT share_id FROM public.process_definitions WHERE code=$2)",
        )
        .bind(access)
        .bind(&code)
        .execute(pool)
        .await
        .unwrap();
        let response = request(base, &reader, &label, false).await.unwrap();
        assert_eq!(
            response.json::<Value>().await.unwrap(),
            if access == 1 {
                expected.clone()
            } else {
                json!([])
            }
        );
        for (uri, thumbnail) in [
            (&definition, false),
            (&execution, false),
            (&execution, true),
        ] {
            let response = preview(&reader, uri, thumbnail, false).await.unwrap();
            if access == 0 {
                assert_eq!(response.status(), StatusCode::FORBIDDEN);
                continue;
            }
            assert_eq!(
                response.headers()[header::CACHE_CONTROL],
                "private, no-store"
            );
            let body = response.json::<Value>().await.unwrap();
            assert_eq!(body["process_uri"], expected[0]["uri"]);
            assert_eq!(
                body["graph"]["nodes"][0]["id"],
                if uri == &definition || thumbnail {
                    "current"
                } else {
                    "at_launch"
                }
            );
            if uri == &execution {
                assert_eq!(body["kind"], "process_run");
                assert_eq!(body["title"], "Original title");
                assert_eq!(body["revision"], 12);
            } else {
                assert_eq!(body["uri"], expected[0]["uri"]);
                assert_eq!(body["title"], label);
            }
            assert!(body.get("xml").is_none());
            assert!(body.get("launch_snapshot").is_none());
        }
    }
    sqlx::query("UPDATE process_runs SET launch_snapshot=$2 WHERE id=$1")
        .bind(run)
        .bind(snapshot)
        .execute(pool)
        .await
        .unwrap();
}

async fn scope(
    db: &mut sqlx::PgConnection,
    actor: &Actor,
    agent_id: Option<i32>,
) -> Result<(bool, bool), ApiError> {
    let user = actor.user.id;
    let global = authorize::check_any_in(&mut *db, actor, &["AGENT_MANAGE_ALL"]).await?;
    if let Some(id) = agent_id {
        let managed: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM public.agents
             WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3))",
        )
        .bind(id)
        .bind(user)
        .bind(global)
        .fetch_one(&mut *db)
        .await?;
        if !managed {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Agent not found in the current management scope.",
            ));
        }
    }
    let admin =
        agent_id.is_none() && authorize::check_any_in(&mut *db, actor, &["PROCESS_ADMIN"]).await?;
    Ok((global, admin))
}
