use super::*;
use crate::app::{agent::share_directory::directory, share, work};

/// A visible task can still be read-only. Determine both the write right
/// and inherited project from one current graph, without loading the task.
#[derive(sqlx::FromRow)]
pub(super) struct TaskAccess {
    pub editable: bool,
    pub project_id: Option<i32>,
}

pub(super) async fn access(
    db: &mut PgConnection,
    a: &Caller,
    id: i32,
) -> Result<Option<TaskAccess>, sqlx::Error> {
    sqlx::query_as(concat!(
        include_str!("acl.sql"),
        " SELECT v.editable,t.project_id FROM visible v JOIN project_tasks t USING(id) WHERE v.id=$4",
    ))
    .bind(a.user)
    .bind(a.agent)
    .bind(a.admin)
    .bind(id)
    .fetch_optional(db)
    .await
}

pub(super) async fn attachment_source(
    db: &mut Tx<'_>,
    mut actor: Caller,
    file: Uuid,
) -> Result<Option<Value>> {
    actor.authorize(db, "get", false).await?;
    Ok(sqlx::query_scalar(concat!(
        include_str!("acl.sql"), include_str!("attachment_sources.sql"),
        " SELECT to_jsonb(s) FROM attachment_sources s WHERE s.id=$4",
    ))
    .bind(actor.user)
    .bind(actor.agent)
    .bind(actor.admin)
    .bind(file)
    .fetch_optional(&mut **db)
    .await?)
}

/// Rebuild the six current priorities at every inference admission. A manager's
/// own task shares never confer visibility to the acting agent.
pub(super) async fn work_context(
    tx: &mut Tx<'_>,
    agent: i32,
    work: Uuid,
) -> Result<Option<Value>> {
    let mut actor = Caller::agent(agent, None);
    actor.authorize(tx, "list", false).await?;
    let tasks: Option<Value> = sqlx::query_scalar(concat!(
        include_str!("acl.sql"),
        ", current_task AS (SELECT project_task_id AS id FROM work WHERE id=$4 AND agent_id=$2)
         SELECT jsonb_agg(card) FROM (
            SELECT 'galaris://task/'||t.id AS uri, t.title, s.code AS status,t.due_date,
                c.id IS NOT NULL AS current
            FROM visible v JOIN project_tasks t USING(id)
            JOIN project_task_status s ON s.id=t.status_id
            LEFT JOIN current_task c ON c.id=t.id
            WHERE c.id IS NOT NULL OR (v.owned AND s.code <> 'CLOSED' AND t.archived_at IS NULL)
            ORDER BY c.id NULLS LAST,t.due_date,t.id LIMIT 6
         ) card",
    ))
    .bind(actor.user)
    .bind(actor.agent)
    .bind(actor.admin)
    .bind(work)
    .fetch_one(&mut **tx)
    .await?;
    Ok(tasks)
}

/// Recheck the task after taking its lock. An archive or change of project
/// may have committed while a launch was waiting for this row.
pub(crate) async fn lock_editable_task(
    db: &mut PgConnection,
    user: i32,
    task: i32,
) -> Result<bool, sqlx::Error> {
    let open = sqlx::query_scalar::<_, i32>(
        "SELECT id FROM project_tasks WHERE id=$1 AND deleted_at IS NULL AND archived_at IS NULL FOR SHARE",
    )
    .bind(task)
    .fetch_optional(&mut *db)
    .await?;
    let actor = Caller { user: Some(user), ..Default::default() };
    Ok(open.is_some() && access(db, &actor, task).await?.is_some_and(|row| row.editable))
}

/// Work owns the draft and the surrounding commit. Project owns visibility,
/// the serialized graph mutation and the event for the linked task.
pub(crate) async fn attach_work(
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

pub(super) async fn tasks(
    db: &mut PgConnection,
    a: &Caller,
    p: &Value,
    detail: bool,
) -> Result<Value> {
    let id: Option<i32> = if detail {
        Some(required(&p["id"])?)
    } else {
        None
    };
    if !a.topics && !p["topic_id"].is_null() {
        return Err(denied());
    }
    let page = p["page"].as_i64().unwrap_or(1);
    let size = p["page_size"].as_i64().unwrap_or(50);
    if page < 1 || !(1..=500).contains(&size) {
        return Err(invalid());
    }
    let offset = (page - 1).checked_mul(size).ok_or_else(invalid)?;
    let mut result: Value = sqlx::query_scalar(concat!(include_str!("acl.sql"), include_str!("tasks.sql")))
        .bind(a.user)
        .bind(a.agent)
        .bind(a.admin)
        .bind(p)
        .bind(id)
        .bind(size)
        .bind(offset)
        .bind(a.edit)
        .bind(a.admin)
        .bind(a.comment)
        .fetch_one(&mut *db)
        .await
        .map_err(input_error)?;
    let Some(id) = id else { return Ok(result) };
    let mut task = result["items"]
        .as_array_mut()
        .and_then(Vec::pop)
        .ok_or_else(missing)?;
    let target = task.as_object_mut().ok_or_else(missing)?;
    let extra: Value =
        sqlx::query_scalar(concat!(include_str!("acl.sql"), include_str!("attachment_sources.sql"), include_str!("detail.sql")))
            .bind(a.user)
            .bind(a.agent)
            .bind(a.admin)
            .bind(id)
            .bind(a.topics)
            .bind(p["include_subtasks"] == true)
            .bind(a.edit)
            .fetch_one(&mut *db)
            .await?;
    let Value::Object(extra) = extra else { return Err(invalid()) };
    target.extend(extra);
    let sharing = if target["project_id"].is_null() {
        json!(sharing(db, id, target["can_manage"] == true).await?.1)
    } else {
        Value::Null
    };
    target.insert("sharing".into(), sharing);
    let report = work::project_report(db, a.user, a.agent, id, a.work_read, a.global).await?;
    target.insert("report".into(), report);
    Ok(task)
}

/// File browsing takes an arbitrary offset, including a possible lookahead
/// row. Read exactly that window and skip the full count used by the UI.
pub(super) async fn matching(
    db: &mut PgConnection,
    a: &Caller,
    query: &str,
    offset: usize,
    limit: usize,
) -> Result<Vec<Value>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    // File descriptors need labels, status and timestamps. Descriptions,
    // relationships, history and files are loaded only for a scoped read.
    Ok(sqlx::query_scalar(concat!(
        include_str!("acl.sql"),
        " SELECT jsonb_build_object('id',t.id,'title',t.title,'project_label',p.label,
                    'status',s.code,'updated_at',t.updated_at,'created_at',t.created_at)
          FROM visible v JOIN project_tasks t ON t.id=v.id
          JOIN project_task_status s ON s.id=t.status_id
          LEFT JOIN projects p ON p.id=t.project_id
          WHERE t.archived_at IS NULL AND (strpos(lower(t.title),lower($4))>0 OR t.id::text=$4)
          ORDER BY t.due_date,t.id OFFSET $5 LIMIT $6",
    ))
    .bind(a.user)
    .bind(a.agent)
    .bind(a.admin)
    .bind(query)
    .bind(i64::try_from(offset).map_err(|_| invalid())?)
    .bind(i64::try_from(limit).map_err(|_| invalid())?)
    .fetch_all(db)
    .await?)
}

pub(super) async fn sharing(
    db: &mut PgConnection,
    id: i32,
    manage: bool,
) -> Result<(share::Policy, share::State)> {
    let (key, user, agent, version): (Uuid, Option<i32>, Option<i32>, i32) = sqlx::query_as(
        "SELECT share_id,owner_user_id,owner_agent_id,lock_version FROM project_tasks WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&mut *db)
    .await?;
    let owner = user
        .map(|id| (share::Kind::User, id))
        .or_else(|| agent.map(|id| (share::Kind::Agent, id)));
    let policy = share::Policy::read(db, key, "project_task")
        .await?
        .ok_or_else(missing)?;
    let state = policy.state(&directory(db).await?, owner, manage, version);
    Ok((policy, state))
}

pub(super) async fn catalog(db: &mut PgConnection, a: &Caller) -> Result<Value> {
    let mut data: Value = sqlx::query_scalar(concat!(
        include_str!("acl.sql"),
        " SELECT jsonb_build_object(
            'statuses',(SELECT jsonb_agg(s ORDER BY position,id) FROM project_task_status s),
            'trackers',(SELECT jsonb_agg(t ORDER BY position,id) FROM project_trackers t),
            'categories',coalesce((SELECT jsonb_agg(c ORDER BY position,id) FROM project_categories c),'[]'),
            'projects',coalesce(jsonb_agg(jsonb_build_object(
                'id',p.id,'label',p.label,'icon',p.icon,'can_write',v.level=2 AND $4,
                'current',pref.current_project_id IS NOT DISTINCT FROM p.id
            ) ORDER BY lower(p.label),p.id),'[]')
        )
        FROM accessible_projects v JOIN projects p USING(id)
        LEFT JOIN user_project_preferences pref ON pref.user_id=$1 WHERE v.level>0",
    ))
    .bind(a.user)
    .bind(a.agent)
    .bind(a.admin)
    .bind(a.edit)
    .fetch_one(&mut *db)
    .await?;
    data["principals"] = json!(directory(db).await?);
    Ok(data)
}

pub(crate) async fn chat_readers(
    db: &mut Tx<'_>,
    actor: &crate::core::user::Actor,
    object: i32,
    is_project: bool,
) -> Result<Vec<i32>> {
    if !authorize::lock_any(db, actor.user.id, actor.role_id, ACCESS).await? {
        return Err(denied());
    }
    let share: Uuid = sqlx::query_scalar(
        if is_project {
            "SELECT p.share_id FROM projects p JOIN share_effective_access e ON e.share_id=p.share_id
             WHERE p.id=$1 AND e.user_id=$2 AND p.deleted_at IS NULL"
        } else {
        "SELECT p.share_id FROM project_tasks t JOIN projects p ON p.id=t.project_id
         JOIN share_effective_access e ON e.share_id=p.share_id AND e.user_id=$2
         WHERE t.id=$1 AND t.deleted_at IS NULL AND p.deleted_at IS NULL"
        },
    ).bind(object).bind(actor.user.id).fetch_optional(&mut **db).await?.ok_or_else(missing)?;
    Ok(share::agent_readers(db, share).await?)
}
