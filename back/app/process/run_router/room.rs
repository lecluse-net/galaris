//! Process results in the current Chat window. A room link never bypasses
//! the run policy and does not expose callbacks or engine snapshots.

use super::*;
use serde_json::json;

pub async fn room_runs(
    db: &mut PgConnection,
    actor: &Actor,
    headers: &HeaderMap,
    room: Uuid,
    anchor: Uuid,
    page: i64,
    size: i64,
) -> Result<Value, sqlx::Error> {
    let (global, admin) = super::super::run_access::Grants::read(&mut *db, actor).await?.management();
    // Keep the room tree and Process ACL on the caller's transaction snapshot.
    sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
    // The Process access expression binds its principals in positions 2..5.
    use crate::app::process::capabilities::{unavailable, work::ROOM_LINKS};
    let links = ROOM_LINKS.emit((&mut *db, room, anchor)).await.map_err(unavailable)??;
    let linked = crate::app::process::capabilities::LINKED_RUNS
        .emit((&mut *db, links.rounds.as_slice())).await.map_err(unavailable)??;
    let runs = visible_run_projection(
        "r.id, r.created_at",
        "",
        "r.id = ANY($1::uuid[])
         OR r.work_id = ANY($6::uuid[]) OR r.await_work_id = ANY($6::uuid[])",
    );
    let sql = format!(
        "WITH visible AS ({runs}), selected AS (
            SELECT id FROM visible ORDER BY created_at DESC,id DESC OFFSET $7 LIMIT $8
         ), summaries AS (
            SELECT {RUN_FIELDS} FROM selected s JOIN public.process_runs r ON r.id=s.id
            LEFT JOIN public.process_definitions d ON d.id=r.process_id {LAUNCHER}
         )
         SELECT (SELECT count(*) FROM visible),
                coalesce(jsonb_agg(to_jsonb(s) ORDER BY s.created_at DESC,s.id DESC),'[]'::jsonb)
         FROM summaries s"
    );
    let (total, mut items): (i64, Value) = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(linked)
        .bind(actor.user.id)
        .bind(global)
        .bind(None::<i32>)
        .bind(admin)
        .bind(links.works)
        .bind((page - 1).saturating_mul(size))
        .bind(size)
        .fetch_one(db)
        .await?;
    if let Some(rows) = items.as_array_mut() {
        for row in rows {
            // Only detail reads report refresh failures.
            row["fresh"] = json!(true);
            row["summary"] = json!(summary(row["status"].as_str().unwrap_or_default(), headers));
        }
    }
    Ok(json!({"items":items,"total":total,"page":page,"page_size":size}))
}
