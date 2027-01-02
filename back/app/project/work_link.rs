use sqlx::{PgConnection, Transaction, Postgres};
use galaris_core_websocket as websocket;
use serde_json::json;
type Tx<'a> = Transaction<'a, Postgres>;

pub async fn lock_graph(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(185211,1)")
        .execute(db)
        .await?;
    Ok(())
}

/// Work owns the draft and the surrounding commit. Project owns visibility,
/// the serialized graph mutation and the event for the linked task.
pub async fn attach_work(
    tx: &mut Tx<'_>,
    user: i32,
    task: i32,
) -> Result<bool, sqlx::Error> {
    lock_graph(tx).await?;
    let inserted = sqlx::query(concat!(
        include_str!("acl.sql"),
        " INSERT INTO project_task_events(task_id,event_type,actor_user_id)
          SELECT t.id,'work',$1 FROM visible v JOIN project_tasks t USING(id)
          WHERE t.id=$4 AND v.editable AND t.archived_at IS NULL AND t.deleted_at IS NULL"
    ))
    .bind(user)
    .bind(None::<i32>)
    .bind(false)
    .bind(task)
    .execute(&mut **tx)
    .await?;
    if inserted.rows_affected() != 1 {
        return Ok(false);
    }
    websocket::notify(tx, "project.invalidate", None, json!({})).await?;
    Ok(true)
}
