//! A shared parent does not grant access to the child definitions. Count
//! only readable direct children, including runs created by the Python engine.
use axum::{
    Json, Router,
    extract::{
        Path, Query, State,
        rejection::{PathRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::run_access::{NATIVE_ACL, PRINCIPALS, SHARE_CONFIG};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/internal/runs/{id}/children", get(children))
}

#[derive(Deserialize)]
struct Filters {
    agent_id: Option<i32>,
    page: Option<i64>,
    page_size: Option<i64>,
}

async fn children(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    filters: Result<Query<Filters>, QueryRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid child run query");
    let Path(id) = path.map_err(|_| invalid())?;
    let Query(filters) = filters.map_err(|_| invalid())?;
    let page = filters.page.unwrap_or(1);
    let limit = filters.page_size.unwrap_or(50);
    if page < 1 || !(1..=500).contains(&limit) {
        return Err(invalid());
    }
    let offset = (page - 1).checked_mul(limit).ok_or_else(invalid)?;
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let agent = filters.agent_id;
    super::variable_history::read_graph(&mut tx, &actor, &headers, id, agent).await?;
    let global = authorize::check_any_in(&mut *tx, &actor, &["AGENT_MANAGE_ALL"]).await?;
    let admin =
        agent.is_none() && authorize::check_any_in(&mut *tx, &actor, &["PROCESS_ADMIN"]).await?;
    let delegated = crate::app::services::process_administration_sql().replace("$1", "$4");
    let (total, items): (i64, Value) = sqlx::query_as(&format!(
        "{PRINCIPALS}, visible AS (
            SELECT r.id,r.created_at
            FROM public.process_runs r
            LEFT JOIN public.process_definitions d ON d.id=r.process_id
            {SHARE_CONFIG}
            CROSS JOIN LATERAL ({delegated}) permission
            WHERE r.parent_run_id=$1 AND r.deleted_at IS NULL
              AND ((d.deleted_at IS NULL AND d.code IS NOT NULL AND {NATIVE_ACL})
                   OR ($4 IS NOT NULL AND permission.unambiguous AND permission.delegated))
         ), selected AS (
            SELECT id FROM visible ORDER BY created_at,id LIMIT $6 OFFSET $7
         )
         SELECT (SELECT count(*) FROM visible),
                coalesce(jsonb_agg(jsonb_build_object(
                    'id',r.id,'status',r.status,'engine_code',r.engine_code,
                    'process_label',coalesce(r.launch_snapshot->'process_label','\"\"'::jsonb)
                ) ORDER BY r.created_at,r.id),'[]'::jsonb)
         FROM selected JOIN public.process_runs r ON r.id=selected.id"
    ))
    .bind(id)
    .bind(actor.user.id)
    .bind(global)
    .bind(agent)
    .bind(admin)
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

#[cfg(test)]
pub(super) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    base: &str,
    parent: Uuid,
    agent: i32,
    [owner, reader, denied]: [String; 3],
) {
    let get = |token: &str, query: &str| {
        client
            .get(format!("{base}/internal/runs/{parent}/children?{query}"))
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
    assert_eq!(
        get(&owner, "page_size=501").await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );

    // A private child predates both visible children. Pagination must not
    // leak either its presence or its launch data to the shared reader.
    let private = Uuid::new_v4();
    let first = Uuid::new_v4();
    let last = Uuid::new_v4();
    sqlx::query(
        "WITH parent AS (
            SELECT r.process_id,r.launcher_agent_id,d.service_id
            FROM public.process_runs r JOIN public.process_definitions d ON d.id=r.process_id
            WHERE r.id=$1
         ), sharing AS (
            INSERT INTO public.share_configs(id,resource_kind) VALUES($2,'process') RETURNING id
         ), private_definition AS (
            INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,
                label,code,share_id,share_kind)
            SELECT launcher_agent_id,service_id,$2::uuid::text,'Private',$2::uuid::text,sharing.id,'process'
            FROM parent CROSS JOIN sharing RETURNING id
         )
         INSERT INTO public.process_runs(id,process_id,parent_run_id,launcher_agent_id,engine_code,
            correlation_id,callback_token,status,launch_snapshot,created_at)
         SELECT child.id, CASE WHEN child.id=$2 THEN private_definition.id ELSE parent.process_id END,
            $1,parent.launcher_agent_id,'galaris',child.id::text,'synthetic','success',
            jsonb_build_object('process_label',child.label,'private','hidden'),
            now()+child.position*interval '1 second'
         FROM parent CROSS JOIN private_definition
         CROSS JOIN (VALUES ($2::uuid,'Private',1),($3::uuid,'First',2),($4::uuid,'Last',3))
             AS child(id,label,position)",
    )
    .bind(parent).bind(private).bind(first).bind(last)
    .execute(pool).await.unwrap();
    let visible = get(&reader, "page_size=1")
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        visible,
        json!({"page":1,"page_size":1,"total":2,"items":[{
            "id":first,"status":"success","engine_code":"galaris","process_label":"First"
        }]})
    );
    let end = get(&reader, "page_size=1&page=3")
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(end, json!({"page":3,"page_size":1,"total":2,"items":[]}));
    let all = get(&owner, &format!("agent_id={agent}&page_size=500"))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(all["total"], 3);
    assert_eq!(all["items"][0]["id"], json!(private));
    assert_eq!(all["items"][2]["id"], json!(last));
    super::internal_nodes::verify(
        pool,
        client,
        base,
        [parent, private, first],
        agent,
        [&owner, &reader, &denied],
    )
    .await;
    sqlx::query("DELETE FROM public.process_runs WHERE id=ANY($1)")
        .bind(vec![private, first, last])
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM public.process_definitions WHERE share_id=$1")
        .bind(private)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM public.share_configs WHERE id=$1")
        .bind(private)
        .execute(pool)
        .await
        .unwrap();
}
