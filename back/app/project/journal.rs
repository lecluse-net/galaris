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
    if versioned && action != "create" {
        sqlx::query("UPDATE project_tasks SET lock_version=lock_version+1,updated_at=clock_timestamp(),updated_by=$2 WHERE id=$1")
        .bind(id).bind(a.user).execute(&mut *db).await?;
    }
    // Explicit projection keeps descriptions and indirect references out of
    // history even if more editorial fields are introduced later.
    let readers = sqlx::query_scalar("INSERT INTO project_task_events(id,task_id,version,snapshot,event_type,actor_user_id,actor_agent_id,cause_event_id,changes)
        SELECT $1,t.id,CASE WHEN $3 THEN lock_version END,
          CASE WHEN $3 THEN jsonb_build_object('title',title,'priority',priority,'status',s.code,'progress',progress,
            'tracker_id',tracker_id,'category_id',category_id,'owner_user_id',owner_user_id,'owner_agent_id',owner_agent_id,
            'start_date',start_date,'due_date',due_date,'archived_at',t.archived_at,'completed_at',completed_at,'closed_at',closed_at) END,
          $4,$5,$6,$7,$8
        FROM project_tasks t JOIN project_task_status s ON s.id=t.status_id WHERE t.id=$2
        RETURNING CASE WHEN $9::uuid[] IS NOT NULL THEN project_file_readers(NULL,task_id,$9) END")
    .bind(event).bind(id).bind(versioned).bind(action).bind(a.user).bind(a.agent).bind(cause).bind(changes)
    .bind(file_keys).fetch_one(db).await?;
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
        if let Some((status_changed, before, after)) = sqlx::query_as(include_str!("rollup.sql"))
            .bind(id)
            .fetch_optional(&mut *db)
            .await?
        {
            let event = Uuid::new_v4();
            record(db, a, id, event, "rollup", Some(cause), json!({}), None).await?;
            progress_events(batch, event, status_changed, before, after);
        }
    }
    Ok(())
}
