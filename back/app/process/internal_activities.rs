//! Paginate occurrences independently of the run's first page. The same
//! node key can occur at the root and inside multiple nested subprocesses.
use axum::{
    Json, Router,
    extract::{Path, RawQuery, State, rejection::PathRejection},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/processes/internal/runs/{id}/activities/{node}",
        get(occurrences),
    )
}

async fn occurrences(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<(Uuid, String)>, PathRejection>,
    RawQuery(query): RawQuery,
) -> Result<impl IntoResponse, ApiError> {
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid activity pagination",
        )
    };
    let Path((id, node)) = path.map_err(|_| invalid())?;
    let (mut page, mut limit) = (1_i64, 50_i64);
    let mut agent = None;
    let mut body = Vec::new();
    // The editor sends one body_path field per enclosing activity, in order.
    for (name, value) in url::form_urlencoded::parse(query.as_deref().unwrap_or("").as_bytes()) {
        match name.as_ref() {
            "body_path" => body.push(value.into_owned()),
            "agent_id" => agent = Some(value.parse().map_err(|_| invalid())?),
            "page" => page = value.parse().map_err(|_| invalid())?,
            "page_size" => limit = value.parse().map_err(|_| invalid())?,
            _ => {}
        }
    }
    if page < 1
        || limit < 1
        || node.contains('\0')
        || body.iter().any(|key| key.contains('\0'))
    {
        return Err(invalid());
    }
    let offset = (page - 1).checked_mul(limit).ok_or_else(invalid)?;
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    super::run_access::require_run(
        &mut tx, &actor, &headers, id, agent, super::run_access::Access::Read,
    )
    .await?;
    let (total, items): (i64, Value) = sqlx::query_as(
        "WITH matching AS (
             SELECT id, admission_order FROM public.process_node_runs
             WHERE run_id=$1 AND node_key=$2 AND coalesce(context->'body_path','[]'::jsonb)=$3
         ), selected AS (
             SELECT id FROM matching ORDER BY admission_order DESC,id DESC LIMIT $4 OFFSET $5
         )
         SELECT (SELECT count(*) FROM matching),
                coalesce(jsonb_agg(jsonb_build_object(
                    'id',n.id,'node_key',n.node_key,'status',n.status,
                    -- Match the node detail's UTC isoformat, including all six
                    -- fractional digits whenever the timestamp has a fraction.
                    'started_at',regexp_replace(to_char(n.started_at AT TIME ZONE 'UTC',
                        'YYYY-MM-DD\"T\"HH24:MI:SS.US'),'[.]000000$','') || '+00:00',
                    'finished_at',regexp_replace(to_char(n.finished_at AT TIME ZONE 'UTC',
                        'YYYY-MM-DD\"T\"HH24:MI:SS.US'),'[.]000000$','') || '+00:00',
                    'output',n.output,
                    'body_path',coalesce(n.context->'body_path','[]'::jsonb),
                    'iteration',coalesce(n.context#>'{loop,index}',n.context->'foreach_index')
                ) ORDER BY n.admission_order DESC,n.id DESC),'[]'::jsonb)
         FROM selected JOIN public.process_node_runs n ON n.id=selected.id",
    )
    .bind(id)
    .bind(node)
    .bind(json!(body))
    .bind(limit)
    .bind(offset)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(json!({"items":items,"total":total,"page":page,"page_size":limit})),
    ))
}

#[cfg(all(test, galaris_server))]
pub(super) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    base: &str,
    run: Uuid,
    agent: i32,
    [owner, reader, denied]: [String; 3],
) {
    // Older runs can have hundreds of attempts in a loop and the same key
    // outside it. A reader with a shared definition may inspect both.
    sqlx::query(
        "INSERT INTO public.process_node_runs(id,run_id,node_key,occurrence,admission_order,
             status,context,output,started_at,finished_at)
         SELECT gen_random_uuid(),$1,'review','review-'||i,i,'success',
                CASE WHEN i=0 THEN '{\"foreach_index\":4}'::jsonb
                     ELSE jsonb_build_object('body_path',jsonb_build_array('batch','inner loop'),
                         'loop',jsonb_build_object('index',i),'foreach_index',0,'private','hidden')
                END, jsonb_build_object('result',i),
                '2026-03-10T01:02:03.123Z'::timestamptz,'2026-03-10T01:02:04Z'::timestamptz
         FROM generate_series(0,503) AS i",
    )
    .bind(run)
    .execute(pool)
    .await
    .unwrap();
    let get = |token: &str, query: &str| {
        client
            .get(format!(
                "{base}/internal/runs/{run}/activities/review?{query}"
            ))
            .bearer_auth(token)
            .send()
    };
    assert_eq!(
        get(&denied, "").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&reader, &format!("agent_id={agent}"))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    for query in ["page=0", "page_size=0", "page_size=bad"] {
        assert_eq!(
            get(&owner, query).await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let root = get(&reader, "")
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(root["total"], 1);
    assert_eq!(root["page_size"], 50);
    assert_eq!(root["items"][0]["body_path"], json!([]));
    assert_eq!(root["items"][0]["iteration"], 4);
    assert_eq!(
        root["items"][0]["started_at"],
        "2026-03-10T01:02:03.123000+00:00"
    );
    assert_eq!(root["items"][0]["finished_at"], "2026-03-10T01:02:04+00:00");
    let path = "body_path=batch&body_path=inner%20loop&page_size=500";
    let first = get(&owner, &format!("agent_id={agent}&{path}"))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(first["total"], 503);
    assert_eq!(first["items"].as_array().unwrap().len(), 500);
    assert_eq!(first["items"][0]["iteration"], 503);
    assert_eq!(
        first["items"][0]["body_path"],
        json!(["batch", "inner loop"])
    );
    assert!(!first.to_string().contains("hidden"));
    let last = get(&reader, &format!("{path}&page=2"))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(last["items"].as_array().unwrap().len(), 3);
    assert_eq!(last["items"][0]["output"], json!({"result":3}));
    let other = get(&reader, "body_path=inner+loop&body_path=batch")
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(other["total"], 0);
    sqlx::query("DELETE FROM public.process_node_runs WHERE run_id=$1 AND node_key='review'")
        .bind(run)
        .execute(pool)
        .await
        .unwrap();
}
