//! Scope costs before requesting usage. Recheck visibility in the final
//! projection, including the path of every child attributed to a caller.
use super::super::{
    capabilities::{CONSUMPTION, Consumption, unavailable},
    run_access::{NATIVE_ACL, PRINCIPALS, SHARE_CONFIG},
};
use sqlx::PgConnection;
use uuid::Uuid;

const USAGE: &str = "jsonb_to_recordset(/* usage */) AS l(
    run_id uuid, work_id uuid, correlation_ref text, calls bigint, estimated_calls bigint,
    cost float8, inference_cost float8, duration float8, total_tokens bigint)";

pub(crate) fn projection(agent_view: bool) -> String {
    let (source, principals, usage) = if agent_view {
        (include_str!("agent_metrics.sql"), PRINCIPALS.replacen("WITH principals", "WITH RECURSIVE principals", 1), "$8")
    } else {
        (include_str!("accounting.sql"), PRINCIPALS.to_owned(), "$7")
    };
    source.replace("/* principals */", &principals)
        .replace("/* sharing */", SHARE_CONFIG)
        .replace("/* native acl */", NATIVE_ACL)
        .replace("/* consumption */", &USAGE.replace("/* usage */", usage))
}

pub(crate) async fn consumption(
    db: &mut PgConnection,
    run: Uuid,
    user: Option<i32>,
    global: bool,
    agent: Option<i32>,
    admin: bool,
    launchers: Option<&[i32]>,
    agent_view: bool,
) -> Result<sqlx::types::Json<Vec<Consumption>>, sqlx::Error> {
    let sql = projection(agent_view);
    let (scope, _) = sql.split_once("/* end scope */").expect("metrics scope");
    let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("{scope} SELECT id FROM visible")))
        .bind(run).bind(user).bind(global).bind(agent).bind(admin).bind(launchers)
        .fetch_all(&mut *db).await?;
    if ids.is_empty() {
        return Ok(sqlx::types::Json(Vec::new()));
    }
    let costs = CONSUMPTION.emit((db, ids.as_slice(), !agent_view)).await.map_err(unavailable)??;
    Ok(sqlx::types::Json(costs))
}

pub(crate) async fn run_metrics(
    db: &mut PgConnection,
    id: Uuid,
    user: i32,
    global: bool,
    agent: Option<i32>,
    admin: bool,
    launchers: Option<&[i32]>,
) -> Result<serde_json::Value, sqlx::Error> {
    let usage = consumption(db, id, Some(user), global, agent, admin, launchers, false).await?;
    sqlx::query_scalar(sqlx::AssertSqlSafe(projection(false)))
        .bind(id)
        .bind(user)
        .bind(global)
        .bind(agent)
        .bind(admin)
        .bind(launchers)
        .bind(usage)
        .fetch_one(db)
        .await
}
