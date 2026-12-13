//! Human catalogue. Native runs inherit their definition's current ACL,
//! external runs remain scoped to the launching agent.
use axum::{
    Json, Router,
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::run_access::{NATIVE_ACL, PRINCIPALS, SHARE_CONFIG};
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized, query_flag},
    user::Actor,
};

const READ: &[&str] = &["PROCESS_READ", "PROCESS_EDIT", "PROCESS_ADMIN"];

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/catalogue", get(list))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Filters {
    page: Option<i64>,
    page_size: Option<i64>,
    search: String,
    kind: Option<String>,
    archive: Option<String>,
    agent_id: Option<i32>,
    sort_by: Option<String>,
    descending: Option<String>,
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Filters>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid process catalogue filter",
        )
    };
    let Query(filters) = query.map_err(|_| invalid())?;
    let requested = filters.page.unwrap_or(1);
    let limit = filters.page_size.unwrap_or(50);
    if requested < 1
        || !(1..=500).contains(&limit)
        || filters.search.chars().count() > 200
        || filters.agent_id.is_some_and(|id| id <= 0)
    {
        return Err(invalid());
    }
    let native = match filters.kind.as_deref().unwrap_or("all") {
        "all" => None,
        "native" => Some(true),
        "external" => Some(false),
        _ => return Err(invalid()),
    };
    let archived = match filters.archive.as_deref().unwrap_or("active") {
        "all" => None,
        "active" => Some(false),
        "archived" => Some(true),
        _ => return Err(invalid()),
    };
    let sort = match filters.sort_by.as_deref().unwrap_or("label") {
        "label" => "label",
        "tool" => "tool",
        "agent" => "agent",
        "description" => "description",
        _ => return Err(invalid()),
    };
    let direction = if query_flag(filters.descending.as_deref())?.unwrap_or(false) {
        "DESC"
    } else {
        "ASC"
    };

    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    if !authorize::check_any_in(&mut *tx, &actor, READ).await? {
        return Err(authorize::missing_privileges(&headers, READ));
    }
    let global = authorize::check_any_in(&mut *tx, &actor, &["AGENT_MANAGE_ALL"]).await?;
    let admin = authorize::check_any_in(&mut *tx, &actor, &["PROCESS_ADMIN"]).await?;
    if let Some(id) = filters.agent_id
        && !global
        && !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.agents
         WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL)",
        )
        .bind(id)
        .bind(actor.user.id)
        .fetch_one(&mut *tx)
        .await?
    {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                &headers,
                ["Agent not found.", "Agent introuvable.", "未找到智能体。"],
            ),
        ));
    }

    sqlx::query("SET LOCAL jit = off").execute(&mut *tx).await?;
    let sql = catalogue_sql(sort, direction);
    let (total, page, items): (i64, i64, Value) = sqlx::query_as(&sql)
        .bind(filters.search.trim())
        .bind(actor.user.id)
        .bind(global)
        .bind(None::<i32>)
        .bind(admin)
        .bind(native)
        .bind(archived)
        .bind(filters.agent_id)
        .bind(limit)
        .bind(requested)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(
        json!({"items":items, "total":total, "page":page, "page_size":limit}),
    ))
}

// Only validated sort columns and directions are interpolated. The search
// term is a literal substring, including any percent signs or underscores.
fn catalogue_sql(sort: &'static str, direction: &'static str) -> String {
    format!(
        "{PRINCIPALS}, candidates AS (
             SELECT d.id,d.code,d.label,d.description,d.archived,
                    CASE WHEN d.code IS NOT NULL THEN 'Galaris' ELSE s.label END AS tool,
                    nullif(concat_ws(' ',a.first_name,a.last_name),'') AS agent
             FROM public.process_definitions d
             {SHARE_CONFIG}
             JOIN public.services s ON s.id=d.service_id
             LEFT JOIN public.agents a ON a.id=d.agent_id AND a.deleted_at IS NULL
             WHERE d.deleted_at IS NULL AND ($6::bool IS NULL OR (d.code IS NOT NULL)=$6)
               AND ($7::bool IS NULL OR d.archived=$7)
               AND ((d.code IS NOT NULL AND d.bpmn_xml IS NOT NULL AND {NATIVE_ACL})
                 OR (d.code IS NULL AND ($3 OR d.agent_id IS NULL OR d.agent_id IN (SELECT id FROM principals))
                     AND ($8::int IS NULL OR d.agent_id=$8)))
         ), filtered AS (
             SELECT * FROM candidates WHERE $1::text=''
                OR strpos(lower(label),lower($1))>0 OR strpos(lower(description),lower($1))>0
                OR strpos(lower(tool),lower($1))>0 OR strpos(lower(agent),lower($1))>0
         ), bounds AS (
             SELECT count(*) AS total,
                    least($10::bigint,greatest(1,(count(*)+$9::bigint-1)/$9)) AS page
             FROM filtered
         ), selected AS (
             SELECT * FROM filtered ORDER BY {sort} {direction} NULLS LAST,id
             LIMIT $9 OFFSET (SELECT (page-1)*$9 FROM bounds)
         ), runs AS (
             SELECT r.process_id,r.id,r.status,r.created_at,
                    r.status NOT IN ('success','error','cancelled') AS active
             FROM public.process_runs r JOIN selected d ON d.id=r.process_id
             WHERE r.deleted_at IS NULL AND
                ($3 OR r.engine_code='galaris' OR r.launcher_agent_id IN (SELECT id FROM principals))
         ), counts AS (
             SELECT r.process_id, count(*) FILTER (WHERE r.active) AS active_runs,
                    count(*) FILTER (WHERE r.active AND EXISTS (
                        SELECT FROM public.process_node_runs n
                        WHERE n.run_id=r.id AND n.status='waiting' AND
                         (n.context#>>'{{activity_question,status}}'='pending' OR
                          (SELECT a.status FROM public.process_node_attempts a
                           WHERE a.node_run_id=n.id ORDER BY a.number DESC LIMIT 1)='human_waiting')
                    )) AS human_waiting_runs
             FROM runs r GROUP BY r.process_id
         ), latest AS (
             SELECT DISTINCT ON (process_id) process_id,
                    jsonb_build_object('id',id,'status',status,'created_at',created_at) AS latest_run
             FROM runs ORDER BY process_id,created_at DESC,id DESC
         ), summaries AS (
             SELECT d.*,coalesce(c.active_runs,0) AS active_runs,
                    coalesce(c.human_waiting_runs,0) AS human_waiting_runs,l.latest_run
             FROM selected d LEFT JOIN counts c ON c.process_id=d.id
             LEFT JOIN latest l ON l.process_id=d.id
         )
         SELECT total,page,coalesce((SELECT jsonb_agg(summaries ORDER BY {sort} {direction} NULLS LAST,id)
                                      FROM summaries),'[]'::jsonb) FROM bounds"
    )
}

#[cfg(test)]
pub(super) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    base: &str,
    agent: i32,
    [owner, reader, denied, admin]: [&str; 4],
) {
    use uuid::Uuid;
    let marker = Uuid::new_v4().simple().to_string();
    let other: i32 = sqlx::query_scalar(
        "WITH usr AS (INSERT INTO public.users(email,hashed_password,is_active)
             VALUES($1,'synthetic',true) RETURNING id)
         INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
         SELECT $2,usr.id,a.title_id,'Other','Launcher' FROM usr,public.agents a
         WHERE a.id=$3 RETURNING id",
    )
    .bind(format!("{marker}@example.invalid"))
    .bind(&marker)
    .bind(agent)
    .fetch_one(pool)
    .await
    .unwrap();
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema)
         VALUES($1,'Synthetic engine','','{}') RETURNING id",
    )
    .bind(&marker)
    .fetch_one(pool)
    .await
    .unwrap();
    let mut ids = Vec::new();
    for (name, principal, native) in [
        ("A", agent, true),
        ("B", agent, false),
        ("C", other, true),
        ("D", other, false),
    ] {
        let id: i32 = sqlx::query_scalar(
            "WITH cfg AS (INSERT INTO public.share_configs(id,resource_kind)
                 VALUES(gen_random_uuid(),'process') RETURNING id)
             INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,
                     code,bpmn_xml,description,share_id,share_kind)
             SELECT $1,$2,$3,$3,CASE WHEN $4 THEN $3 END,
                    CASE WHEN $4 THEN '<private/>' END,
                    CASE WHEN $4 THEN $5 END,id,'process' FROM cfg RETURNING id",
        )
        .bind(principal)
        .bind(service)
        .bind(format!("{name}-{marker}"))
        .bind(native)
        .bind(format!("%_{marker}"))
        .fetch_one(pool)
        .await
        .unwrap();
        ids.push(id);
    }
    let waiting = Uuid::new_v4();
    let external = Uuid::new_v4();
    for (id, definition, launcher, engine, status, minutes) in [
        (waiting, ids[0], other, "galaris", "waiting", 1_i32),
        (external, ids[1], agent, "fixture", "error", 0),
        (Uuid::new_v4(), ids[1], other, "fixture", "running", 3),
    ] {
        sqlx::query(
            "INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,
                                             callback_token,status,created_at)
             VALUES($1,$2,$3,$4,$1::uuid::text,'private',$5,now()+make_interval(mins=>$6))"
        ).bind(id).bind(definition).bind(launcher).bind(engine).bind(status).bind(minutes)
            .execute(pool).await.unwrap();
    }
    let node = Uuid::new_v4();
    sqlx::query(
        "WITH n AS (
            INSERT INTO public.process_node_runs(id,run_id,node_key,occurrence,status)
            VALUES($1,$2,'ask','ask','waiting') RETURNING id)
         INSERT INTO public.process_node_attempts(id,node_run_id,number,status)
         SELECT gen_random_uuid(),id,1,'human_waiting' FROM n",
    )
    .bind(node)
    .bind(waiting)
    .execute(pool)
    .await
    .unwrap();
    let get = |token: &str, query: &str| {
        client
            .get(format!("{base}/catalogue?{query}"))
            .bearer_auth(token)
            .send()
    };
    let read = |token: &str, suffix: &str| {
        let response = get(token, &format!("search={marker}{suffix}"));
        async move {
            response
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    assert_eq!(
        get(denied, "").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(reader, &format!("agent_id={agent}"))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    for invalid in [
        "page=0",
        "page_size=501",
        "agent_id=0",
        "sort_by=input",
        "kind=unknown",
        "archive=no",
        "descending=2",
    ] {
        assert_eq!(
            get(owner, invalid).await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    assert_eq!(read(reader, "").await["total"], 0);
    assert_eq!(read(admin, "").await["total"], 2);
    let response = read(owner, "").await;
    assert_eq!(response["total"], 2);
    assert_eq!(response["page_size"], 50);
    assert!(!response.to_string().contains("private"));
    let items = &response["items"];
    assert_eq!(items[0]["tool"], "Galaris");
    assert_eq!(items[0]["latest_run"]["id"], json!(waiting));
    assert_eq!(items[0]["active_runs"], 1);
    assert_eq!(items[0]["human_waiting_runs"], 1);
    assert_eq!(items[1]["tool"], "Synthetic engine");
    assert_eq!(items[1]["latest_run"]["id"], json!(external));
    assert_eq!(items[1]["active_runs"], 0);
    let clamped = read(owner, "&sort_by=label&descending=true&page=500&page_size=1").await;
    assert_eq!(clamped["page"], 2);
    assert_eq!(clamped["items"], json!([items[0]]));
    let literal = get(owner, &format!("search=%25_{marker}"))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(literal["total"], 1);

    sqlx::query(
        "INSERT INTO public.process_node_attempts(id,node_run_id,number,status)
                 VALUES(gen_random_uuid(),$1,2,'started')",
    )
    .bind(node)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        read(owner, "&kind=native").await["items"][0]["human_waiting_runs"],
        0
    );
    sqlx::query(
        "UPDATE public.process_node_runs
                 SET context='{\"activity_question\":{\"status\":\"pending\"}}' WHERE id=$1",
    )
    .bind(node)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE public.share_configs SET global_access=1
                 WHERE id=(SELECT share_id FROM public.process_definitions WHERE id=$1)",
    )
    .bind(ids[0])
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        read(reader, "&kind=native").await["items"][0]["human_waiting_runs"],
        1
    );
    sqlx::query("UPDATE public.process_runs SET status='success' WHERE id=$1")
        .bind(waiting)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE public.process_definitions SET archived=true WHERE id=$1")
        .bind(ids[0])
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(read(reader, "").await["total"], 0);
    let archived = read(reader, "&archive=archived&page_size=500").await;
    assert_eq!(archived["total"], 1);
    assert_eq!(archived["items"][0]["human_waiting_runs"], 0);
    sqlx::query(
        "UPDATE public.share_configs SET global_access=0
                 WHERE id=(SELECT share_id FROM public.process_definitions WHERE id=$1)",
    )
    .bind(ids[0])
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(read(reader, "&archive=all").await["total"], 0);

    // The catalogue has no implicit 500-definition cap.
    sqlx::query(
        "WITH cfg AS (
             INSERT INTO public.share_configs(id,resource_kind)
             SELECT gen_random_uuid(),'process' FROM generate_series(1,505) RETURNING id
         ), batch AS (
             SELECT id,$3::text || '-' || lpad(row_number() OVER ()::text,3,'0') AS name FROM cfg
         )
         INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,share_id,share_kind)
         SELECT $1,$2,name,name,id,'process' FROM batch",
    )
    .bind(agent)
    .bind(service)
    .bind(format!("batch-{marker}"))
    .execute(pool)
    .await
    .unwrap();
    let tail = get(
        owner,
        &format!("search=batch-{marker}&kind=external&agent_id={agent}&page=2&page_size=500"),
    )
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json::<Value>()
    .await
    .unwrap();
    assert_eq!(tail["total"], 505);
    assert_eq!(tail["items"].as_array().unwrap().len(), 5);
    assert_eq!(tail["items"][4]["label"], format!("batch-{marker}-505"));

    // Preserve the launcher fixture used by the operations and run list checks.
    sqlx::query("DELETE FROM public.process_runs WHERE process_id=ANY($1)")
        .bind(&ids)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "WITH removed AS (
                   DELETE FROM public.process_definitions WHERE service_id=$1 RETURNING share_id
                 ) DELETE FROM public.share_configs WHERE id IN (SELECT share_id FROM removed)",
    )
    .bind(service)
    .execute(pool)
    .await
    .unwrap();
}
