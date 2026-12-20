use super::*;

pub(super) async fn record(
    db: &mut PgConnection,
    a: &Caller,
    id: i32,
    event: Uuid,
    action: &str,
    cause: Option<Uuid>,
    changes: Value,
    file_keys: Option<Vec<Uuid>>,
) -> Result<Option<access_events::Capture>> {
    let versioned = !matches!(action, "comment" | "time" | "work");
    // Only the returned version changes in this statement. The explicit
    // snapshot excludes descriptions, private shares and indirect references.
    let readers = sqlx::query_scalar(concat!(
        "WITH bumped AS (
            UPDATE project_tasks SET lock_version=lock_version+1,updated_at=clock_timestamp(),updated_by=$5
            WHERE id=$2 AND $3 AND $4::text<>'create' RETURNING lock_version
         )
         INSERT INTO project_task_events(id,task_id,version,snapshot,event_type,
                                         actor_user_id,actor_agent_id,cause_event_id,changes)
         SELECT $1,t.id,CASE WHEN $3 THEN coalesce((SELECT lock_version FROM bumped),t.lock_version) END,
                CASE WHEN $3 THEN ", include_str!("task_snapshot.sql"), " END,$4,$5,$6,$7,$8
         FROM project_tasks t JOIN project_task_status s ON s.id=t.status_id WHERE t.id=$2
         RETURNING CASE WHEN $9::uuid[] IS NOT NULL THEN project_file_readers(NULL,task_id,$9) END",
    ))
    .bind(event)
    .bind(id)
    .bind(versioned)
    .bind(action)
    .bind(a.user)
    .bind(a.agent)
    .bind(cause)
    .bind(changes)
    .bind(file_keys)
    .fetch_one(db)
    .await?;
    Ok(readers)
}

pub(super) fn progress_events(
    batch: &mut events::Batch,
    event: Uuid,
    status_changed: bool,
    before: i16,
    after: i16,
) {
    if status_changed {
        batch.fact(Fact::ProjectTaskStatusChanged, event);
    }
    if before != after {
        batch.fact(Fact::ProjectTaskProgressChanged, event);
        if after == 100 {
            batch.fact(Fact::ProjectTaskCompleted, event);
        } else if before == 100 {
            batch.fact(Fact::ProjectTaskReopened, event);
        }
    }
}

pub(super) async fn rollup(
    db: &mut PgConnection,
    a: &Caller,
    parents: &[i32],
    cause: Uuid,
    batch: &mut events::Batch,
) -> Result<()> {
    // At a shared ancestor both affected branches must already be current.
    let path:Vec<i32>=sqlx::query_scalar(
      "WITH RECURSIVE path AS (
         SELECT id,parent_id,1 AS depth FROM project_tasks WHERE id=ANY($1)
         UNION ALL SELECT t.id,t.parent_id,p.depth+1 FROM path p JOIN project_tasks t ON t.id=p.parent_id
       ) SELECT id FROM path GROUP BY id ORDER BY max(depth),id"
    ).bind(parents).fetch_all(&mut *db).await?;
    for id in path {
        let event = Uuid::new_v4();
        // Keep the child-before-parent order. A changed ancestor gets one
        // physical update and exactly one event with the resulting version.
        if let Some((status_changed, before, after)) = sqlx::query_as(concat!(
            "WITH changed AS (", include_str!("rollup.sql"), ",", include_str!("task_snapshot.sql"), " AS snapshot),
             logged AS (
                INSERT INTO project_task_events(id,task_id,version,snapshot,event_type,
                                                actor_user_id,actor_agent_id,cause_event_id)
                SELECT $3,id,lock_version,snapshot,'rollup',$2,$4,$5 FROM changed
                RETURNING task_id
             )
             SELECT t.status_changed,t.previous_progress,t.progress
             FROM changed t JOIN logged e ON e.task_id=t.id",
        ))
        .bind(id)
        .bind(a.user)
        .bind(event)
        .bind(a.agent)
        .bind(cause)
        .fetch_optional(&mut *db)
        .await?
        {
            progress_events(batch, event, status_changed, before, after);
        }
    }
    Ok(())
}
