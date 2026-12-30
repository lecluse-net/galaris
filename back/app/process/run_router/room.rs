//! Process results in the current Chat window. A room link never bypasses
//! the run policy and does not expose callbacks or engine snapshots.

use super::*;
use serde_json::json;

pub(crate) async fn room_runs(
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
    let tree = crate::app::work::room_tree_sql().replace("$2", "$6");
    let runs = visible_run_projection(
        "r.id, r.created_at",
        "",
        "r.id IN (SELECT l.process_run_id FROM public.conversation_process_links l JOIN rounds ON rounds.id=l.round_id)
         OR r.work_id IN (SELECT id FROM tree) OR r.await_work_id IN (SELECT id FROM tree)",
    );
    let sql = format!(
        "{tree}, visible AS ({runs}), selected AS (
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
        .bind(room)
        .bind(actor.user.id)
        .bind(global)
        .bind(None::<i32>)
        .bind(admin)
        .bind(anchor)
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
