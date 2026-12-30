use super::*;
use crate::{
    app::{share, topic, work},
    core::editorial::fragment::{Profile, normalize_fragment},
};

fn html(input: &Value) -> Result<String> {
    normalize_fragment(input.as_str().ok_or_else(invalid)?, Profile::RichText)
        .map_err(|_| invalid())
}

#[derive(sqlx::FromRow)]
struct Task {
    project_id: Option<i32>,
    parent_id: Option<i32>,
    lock_version: i32,
    owned: bool,
    editable: bool,
    orphan: bool,
    progress: i16,
    status: String,
    archived: bool,
    owner_user_id: Option<i32>,
    owner_agent_id: Option<i32>,
    fields: Value,
    has_children: bool,
    description: String,
    readers: Option<access_events::Capture>,
}

async fn task(db: &mut PgConnection, a: &Caller, id: i32) -> Result<Task> {
    task_with_files(db, a, id, None, false).await
}

async fn task_with_files(
    db: &mut PgConnection, a: &Caller, id: i32, added: Option<Vec<Uuid>>, compare_description: bool,
) -> Result<Task> {
    sqlx::query_as(concat!(include_str!("acl.sql"),
      " SELECT t.project_id,t.parent_id,t.lock_version,v.owned,v.editable,t.progress,
       CASE WHEN $6 THEN t.description ELSE '' END AS description,
       s.code AS status,t.archived_at IS NOT NULL AS archived,t.owner_user_id,t.owner_agent_id,
       jsonb_build_object('title',t.title,'priority',t.priority,'tracker',t.tracker_id,
        'category',t.category_id,'start',t.start_date,'due',t.due_date) AS fields,
       CASE WHEN $5::uuid[] IS NOT NULL THEN project_file_readers(NULL,t.id,$5) END AS readers,
       NOT EXISTS(SELECT FROM users WHERE id=t.owner_user_id AND is_active)
       AND NOT EXISTS(SELECT FROM agents WHERE id=t.owner_agent_id AND deleted_at IS NULL) AS orphan,
       EXISTS(SELECT FROM project_tasks c WHERE c.parent_id=t.id AND c.archived_at IS NULL AND c.deleted_at IS NULL) AS has_children
       FROM visible v JOIN project_tasks t ON t.id=v.id JOIN project_task_status s ON s.id=t.status_id WHERE v.id=$4"))
    .bind(a.user).bind(a.agent).bind(a.admin).bind(id).bind(added).bind(compare_description).fetch_optional(db).await?.ok_or_else(missing)
}

fn parent_change(previous: Option<i32>, next: Option<i32>) -> &'static str {
    match (previous, next) {
        (_, None) => "detached",
        (None, Some(_)) => "attached",
        (Some(_), Some(_)) => "reparented",
    }
}

async fn destination(
    db: &mut PgConnection,
    a: &Caller,
    id: i32,
    old: Option<i32>,
    p: &Value,
) -> Result<Option<i32>> {
    if !a.edit || p.get("parent_id").is_none() {
        return Err(invalid());
    }
    let new: Option<i32> = required(&p["parent_id"])?;
    if new == old {
        return Err(ApiError::new(StatusCode::CONFLICT, "project.same_parent"));
    }
    let (previous, destination, cycle): (bool, bool, bool) = sqlx::query_as(concat!(
        include_str!("acl.sql"),
        ", path AS (
             SELECT t.id,t.parent_id FROM project_tasks t JOIN visible v USING(id)
             WHERE t.id=$5 AND v.editable
             UNION SELECT t.id,t.parent_id FROM project_tasks t JOIN path p ON p.parent_id=t.id
         )
         SELECT $4::integer IS NULL OR EXISTS(SELECT FROM visible WHERE id=$4 AND editable),
                $5::integer IS NULL OR EXISTS(SELECT FROM visible WHERE id=$5 AND editable),
                EXISTS(SELECT FROM path WHERE id=$6)",
    ))
    .bind(a.user)
    .bind(a.agent)
    .bind(false)
    .bind(old)
    .bind(new)
    .bind(id)
    .fetch_one(db)
    .await?;
    if !previous {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "project.previous_parent_access"));
    }
    if !destination {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "project.parent_access"));
    }
    if cycle {
        return Err(ApiError::new(StatusCode::CONFLICT, "project.parent_cycle"));
    }
    Ok(new)
}

async fn inheritance(
    db: &mut PgConnection,
    id: i32,
    task: &Task,
    new: Option<i32>,
) -> Result<(bool, String)> {
    Ok(sqlx::query_as(include_str!("inheritance.sql"))
        .bind(task.parent_id)
        .bind(new)
        .bind(id)
        .bind(task.lock_version)
        .fetch_one(db)
        .await?)
}

pub(super) async fn preview(db: &mut PgConnection, a: &Caller, p: &Value) -> Result<Value> {
    let id = required(&p["id"])?;
    let t = task(db, a, id).await?;
    if !t.editable {
        return Err(denied());
    }
    let new = destination(db, a, id, t.parent_id, p).await?;
    let (changed, token) = inheritance(db, id, &t, new).await?;
    Ok(json!({"old_parent_id":t.parent_id,"new_parent_id":new,"lock_version":t.lock_version,
        "inheritance_changes":t.project_id.is_none() && changed,"preview_token":token}))
}

async fn owner(db: &mut PgConnection, p: &Value) -> Result<(Option<i32>, Option<i32>)> {
    let user: Option<i32> = required(&p["owner_user_id"])?;
    let agent: Option<i32> = required(&p["owner_agent_id"])?;
    let exists = match (user, agent) {
        (Some(id), None) => crate::core::user::is_active(db, id).await?,
        (None, Some(id)) => crate::app::agent::manager(db, id).await?.is_some(),
        _ => false,
    };
    if !exists {
        return Err(invalid());
    }
    Ok((user, agent))
}

/// Preserve omitted versus cleared fields. Send the normalized HTML separately
/// so PostgreSQL never needs a second copy of the complete editorial payload.
fn task_fields(p: &Value) -> Value {
    Value::Object(
        ["title", "parent_id", "project_id", "priority", "tracker_id", "category_id", "start_date", "due_date"]
            .into_iter()
            .filter_map(|field| p.get(field).map(|value| (field.to_owned(), value.clone())))
            .collect(),
    )
}

async fn create(db: &mut PgConnection, a: &Caller, p: &Value) -> Result<(i32, bool)> {
    let parent: Option<i32> = required(&p["parent_id"])?;
    let inherited = if let Some(id) = parent {
        read::access(db, a, id).await?.filter(|task| task.editable).ok_or_else(missing)?.project_id
    } else {
        None
    };
    let project = required::<Option<i32>>(&p["project_id"])?.or(inherited).ok_or_else(invalid)?;
    projects::require_edit(db, a, project).await?;
    let (user, agent) = if p["owner_user_id"].is_null() && p["owner_agent_id"].is_null() {
        (a.user, a.agent)
    } else {
        owner(db, p).await?
    };
    if p["title"].as_str().is_none_or(|title| title.trim().is_empty()) {
        return Err(invalid());
    }
    let description = p.get("description").map(html).transpose()?.unwrap_or_default();
    let id = sqlx::query_scalar(
        "WITH config AS (
            INSERT INTO share_configs(id,resource_kind,created_by)
            VALUES(gen_random_uuid(),'project_task',$1) RETURNING id
         )
         INSERT INTO project_tasks(title,owner_user_id,owner_agent_id,share_id,parent_id,project_id,
                                   status_id,tracker_id,created_by,description,priority,category_id,start_date,due_date)
         SELECT btrim($2->>'title'),$3,$4,c.id,$5,$6,s.id,coalesce(($2->>'tracker_id')::integer,t.id),$1,
                $7,coalesce(($2->>'priority')::project_task_priority,'NORMAL'),
                ($2->>'category_id')::integer,($2->>'start_date')::date,($2->>'due_date')::date
         FROM config c CROSS JOIN project_task_status s CROSS JOIN project_trackers t
         WHERE s.is_default AND t.is_default
           AND ($2->>'tracker_id' IS NULL OR t.id=($2->>'tracker_id')::integer OR EXISTS(
               SELECT FROM project_trackers WHERE id=($2->>'tracker_id')::integer AND archived_at IS NULL))
           AND ($2->>'category_id' IS NULL OR EXISTS(
               SELECT FROM project_categories WHERE id=($2->>'category_id')::integer AND archived_at IS NULL))
         RETURNING id",
    )
    .bind(a.user)
    .bind(task_fields(p))
    .bind(user)
    .bind(agent)
    .bind(parent)
    .bind(project)
    .bind(&description)
    .fetch_optional(db)
    .await
    .map_err(input_error)?
    .ok_or_else(invalid)?;
    Ok((id, !description.is_empty()))
}

async fn edit(db: &mut PgConnection, id: i32, p: &Value) -> Result<(Option<String>, Value)> {
    let description = p.get("description").map(html).transpose()?;
    if let Some(title) = p.get("title")
        && !title.is_string()
    {
        return Err(invalid());
    }
    let updated=sqlx::query_scalar(
       "UPDATE project_tasks t SET title=coalesce(btrim($2->>'title'),title),description=coalesce($3,description),
        parent_id=CASE WHEN $2?'parent_id' THEN ($2->>'parent_id')::integer ELSE parent_id END,
        project_id=coalesce(($2->>'project_id')::integer,project_id),
        priority=coalesce(($2->>'priority')::project_task_priority,priority),
        tracker_id=coalesce(($2->>'tracker_id')::integer,tracker_id),
        category_id=CASE WHEN $2?'category_id' THEN ($2->>'category_id')::integer ELSE category_id END,
        start_date=CASE WHEN $2?'start_date' THEN ($2->>'start_date')::date ELSE start_date END,
        due_date=CASE WHEN $2?'due_date' THEN ($2->>'due_date')::date ELSE due_date END
        WHERE id=$1 AND ($2->>'tracker_id' IS NULL OR tracker_id=($2->>'tracker_id')::integer OR EXISTS(
           SELECT FROM project_trackers WHERE id=($2->>'tracker_id')::integer AND archived_at IS NULL))
        AND ($2->>'category_id' IS NULL OR category_id=($2->>'category_id')::integer OR EXISTS(
           SELECT FROM project_categories WHERE id=($2->>'category_id')::integer AND archived_at IS NULL))
        RETURNING jsonb_build_object('title',t.title,'priority',t.priority,'tracker',t.tracker_id,
        'category',t.category_id,'start',t.start_date,'due',t.due_date)")
    .bind(id).bind(task_fields(p)).bind(&description).fetch_optional(db).await.map_err(input_error)?
    .ok_or_else(invalid)?;
    Ok((description, updated))
}

async fn transition(db: &mut PgConnection, id: i32, t: &Task, p: &Value) -> Result<(bool, i16)> {
    if t.has_children {
        return Err(conflict());
    }
    let progress: Option<i16> = required(&p["progress"])?;
    let status = match p["status"].as_str() {
        Some("CLOSED") if !t.owned => return Err(denied()),
        Some("IN_PROGRESS") | None if progress == Some(100) => "DONE",
        Some(code) => code,
        None if progress.is_some() => "IN_PROGRESS",
        _ => return Err(invalid()),
    };
    let value = progress.unwrap_or(match status {
        "NEW" => 0,
        "DONE" | "CLOSED" => 100,
        _ => t.progress.min(99),
    });
    let result = sqlx::query(
        "UPDATE project_tasks t SET status_id=s.id,progress=$3,
         completed_at=CASE WHEN $3=100 THEN coalesce(t.completed_at,clock_timestamp()) END,
         closed_at=CASE WHEN s.code='CLOSED' THEN clock_timestamp() END
         FROM project_task_status s WHERE t.id=$1 AND s.code=$2 AND s.archived_at IS NULL
           AND $3 BETWEEN s.min_progress AND s.max_progress",
    )
    .bind(id)
    .bind(status)
    .bind(value)
    .execute(db)
    .await?;
    if result.rows_affected() != 1 {
        return Err(invalid());
    }
    Ok((status != t.status, value))
}

pub(super) async fn mutate(
    db: &mut Tx<'_>,
    a: &Caller,
    action: &str,
    p: &Value,
    receipt: &str,
    files: &mut [attachments::Upload],
    batch: &mut events::Batch,
) -> Result<Value> {
    let event: Uuid = required(&p["event_id"])?;
    let replay:Option<(i32,bool)>=sqlx::query_as(
        "SELECT task_id,event_type=$2 AND actor_user_id IS NOT DISTINCT FROM $3 AND actor_agent_id IS NOT DISTINCT FROM $4
            AND changes->>'_receipt' IS NOT DISTINCT FROM $5
         FROM project_task_events WHERE id=$1")
        .bind(event).bind(action).bind(a.user).bind(a.agent).bind(receipt).fetch_optional(&mut **db).await?;
    if let Some((id, same)) = replay {
        if !same || action != "create" && p["id"] != id {
            return Err(conflict());
        }
        let current = read::access(db, a, id).await?.ok_or_else(missing)?;
        if action != "comment" && !current.editable {
            return Err(denied());
        }
        return Ok(json!({"id":id}));
    }
    let mut changes = json!({"_receipt":receipt});
    let mut parents = vec![];
    let mut reciprocal = None;
    let mut before = None;
    let id = if action == "create" {
        let (id, has_description) = create(db, a, p).await?;
        if !p["status"].is_null() || !p["progress"].is_null() {
            let initial = task(db, a, id).await?;
            transition(db, id, &initial, p).await?;
        }
        if has_description {
            changes["description_changed"] = json!(true)
        }
        parents.extend(required::<Option<i32>>(&p["parent_id"])?);
        id
    } else {
        let id = required(&p["id"])?;
        let track = batch.tracks_access() && matches!(action, "attach" | "detach" | "comment" | "share" | "transfer" | "edit" | "archive" | "move");
        let mut t = task_with_files(db, a, id, track.then(|| match action {
            "attach" | "comment" => access_events::linked_files(p),
            _ => Vec::new(),
        }), action == "edit" && p.get("description").is_some()).await?;
        let exceptional = action == "transfer" && t.project_id.is_none() && a.admin && t.orphan;
        if !t.editable && action != "comment" && !exceptional {
            return Err(denied());
        }
        if t.lock_version != required::<i32>(&p["expected_lock_version"])? {
            return Err(conflict());
        }
        before = t.readers.take();
        match action {
            "edit" => {
                let changed_parent = p.get("parent_id").is_some_and(|parent| *parent != json!(t.parent_id));
                if changed_parent {
                    // Project-backed tasks keep their own project's access policy.
                    // Inherited access and agent moves still require the move command.
                    if a.user.is_none() || t.project_id.is_none() {
                        return Err(invalid());
                    }
                    let parent = destination(db, a, id, t.parent_id, p).await?;
                    changes["parent_change"] = json!(parent_change(t.parent_id, parent));
                    parents.extend(t.parent_id);
                    parents.extend(parent);
                }
                let mut changed_project = false;
                if let Some(destination) = p.get("project_id") {
                    let project: i32 = required(destination)?;
                    if t.project_id.is_none() {
                        // Do not silently drop inherited grants on historical branches.
                        return Err(conflict());
                    }
                    changed_project = t.project_id != Some(project);
                    if changed_project {
                        projects::require_edit(db, a, project).await?;
                    }
                }
                let (description, fields) = edit(db, id, p).await?;
                if changed_parent {
                    relations::check_generations(db).await?;
                    batch.fact(Fact::ProjectTaskParentChanged, event);
                }
                let changed_description = description.is_some_and(|s| s != t.description);
                if changed_description {
                    changes["description_changed"] = json!(true);
                    batch.fact(Fact::ProjectTaskDescriptionChanged, event);
                }
                if changed_project {
                    changes["project_changed"] = json!(true);
                    batch.fact(Fact::ProjectTaskProjectChanged, event);
                }
                if changed_description || changed_project || changed_parent || fields != t.fields {
                    batch.fact(Fact::ProjectTaskUpdated, event);
                }
                for (field, fact) in [
                    ("title", Fact::ProjectTaskTitleChanged),
                    ("due", Fact::ProjectTaskDueDateChanged),
                    ("priority", Fact::ProjectTaskPriorityChanged),
                    ("category", Fact::ProjectTaskCategoryChanged),
                    ("tracker", Fact::ProjectTaskTrackerChanged),
                ] {
                    if fields[field] != t.fields[field] {
                        batch.fact(fact, event);
                    }
                }
            }
            "transition" => {
                let (status_changed, progress) = transition(db, id, &t, p).await?;
                journal::progress_events(batch, event, status_changed, t.progress, progress);
                parents.extend(t.parent_id);
            }
            "archive" => {
                let archived: bool = required(&p["archived"])?;
                if archived != t.archived {
                    batch.fact(if archived { Fact::ProjectTaskArchived } else { Fact::ProjectTaskUnarchived }, event);
                }
                sqlx::query("UPDATE project_tasks SET archived_at=CASE WHEN $2 THEN clock_timestamp() END WHERE id=$1")
                .bind(id).bind(archived).execute(&mut **db).await?;
                parents.extend(t.parent_id);
            }
            "move" => {
                let parent = destination(db, a, id, t.parent_id, p).await?;
                changes["parent_change"] = json!(parent_change(t.parent_id, parent));
                if a.user.is_some() || !p["preview_token"].is_null() {
                    let (_, token) = inheritance(db, id, &t, parent).await?;
                    if p["preview_token"].as_str() != Some(token.as_str()) {
                        return Err(conflict());
                    }
                }
                sqlx::query("UPDATE project_tasks SET parent_id=$2 WHERE id=$1")
                    .bind(id)
                    .bind(parent)
                    .execute(&mut **db)
                    .await?;
                relations::check_generations(db).await?;
                if t.parent_id != parent {
                    batch.fact(Fact::ProjectTaskParentChanged, event);
                }
                parents.extend(t.parent_id);
                parents.extend(parent);
            }
            "transfer" => {
                if !t.owned && !exceptional {
                    return Err(denied());
                }
                let (user, agent) = owner(db, p).await?;
                sqlx::query(
                    "UPDATE project_tasks SET owner_user_id=$2,owner_agent_id=$3 WHERE id=$1",
                )
                .bind(id)
                .bind(user)
                .bind(agent)
                .execute(&mut **db)
                .await?;
                if (t.owner_user_id, t.owner_agent_id) != (user, agent) {
                    batch.fact(Fact::ProjectTaskOwnerChanged, event);
                }
                changes["administrative"] = json!(exceptional);
            }
            "share" => {
                if t.project_id.is_some() || !t.owned {
                    return Err(denied());
                }
                let (policy, state) = read::sharing(db, id, true).await?;
                policy
                    .replace(db, &state, &required(p)?)
                    .await
                    .map_err(|e| match e {
                        share::UpdateError::Conflict => conflict(),
                        share::UpdateError::Database(error) => error.into(),
                        _ => invalid(),
                    })?;
            }
            "time" => {
                sqlx::query("INSERT INTO project_time_entries(task_id,author_user_id,author_agent_id,spent_on,duration_minutes,comment,created_by)
                    VALUES($1,$2,$3,($4->>'spent_on')::date,($4->>'duration_minutes')::integer,$4->>'comment',$2)")
                .bind(id).bind(a.user).bind(a.agent).bind(p).execute(&mut **db).await.map_err(input_error)?;
            }
            "comment" => {
                let content = html(&p["content"])?;
                if content.trim().is_empty() {
                    return Err(invalid());
                }
                let comment:Uuid=sqlx::query_scalar("INSERT INTO project_task_comments(task_id,content,author_user_id,author_agent_id,created_by)
                    VALUES($1,$2,$3,$4,$3) RETURNING id")
                .bind(id).bind(content).bind(a.user).bind(a.agent).fetch_one(&mut **db).await?;
                if let Some(uris) = p.get("resource_uris") {
                    let uris = uris.as_array().ok_or_else(invalid)?;
                    let uris = uris.iter().map(|uri| uri.as_str().ok_or_else(invalid))
                        .collect::<Result<Vec<_>>>()?;
                    attachments::link(db, a, id, Some(comment), &uris, batch).await?;
                }
                attachments::register(db, a, id, Some(comment), files, batch).await?;
            }
            "attach" if !files.is_empty() => {
                attachments::register(db, a, id, None, files, batch).await?;
            }
            "detach" | "rename_attachment" => {
                if attachments::change(db, a, id, action, p, event, batch).await? {
                    batch.fact(if action == "detach" { Fact::ProjectTaskAttachmentRemoved } else { Fact::ProjectTaskAttachmentRenamed }, event);
                    let kind = if action == "detach" { events::DETACHED } else { events::FILE_RENAMED };
                    batch.record(kind, "project", event, Some(required(&p["attachment_id"])?), a.user);
                }
            }
            "attach" => {
                let uri = p["resource_uri"].as_str().ok_or_else(invalid)?;
                attachments::link(db, a, id, None, &[uri], batch).await?;
            }
            "link" | "unlink" => {
                reciprocal = Some(relations::change(db, a, id, p, action == "link").await?);
                changes["relation_type"] = p["relation_type"].clone();
            }
            "topic" | "untopic" => {
                let topic = required(&p["topic_id"])?;
                if !a.topics || !topic::lock_existing(db, topic).await? {
                    return Err(denied());
                }
                let sql = if action == "topic" {
                    // Replace the single selection displayed by the editor.
                    // Multiple links have no implicit target for removal.
                    sqlx::query(
                        "WITH linked AS (
                             SELECT l.id FROM project_task_topics l JOIN topics o ON o.id=l.topic_id
                             WHERE l.task_id=$1 AND o.deleted_at IS NULL
                         )
                         DELETE FROM project_task_topics l USING linked
                         WHERE l.id=linked.id AND (SELECT count(*) FROM linked)=1",
                    )
                    .bind(id)
                    .execute(&mut **db)
                    .await?;
                    "INSERT INTO project_task_topics(task_id,topic_id) VALUES($1,$2)"
                } else {
                    "DELETE FROM project_task_topics WHERE task_id=$1 AND topic_id=$2"
                };
                if sqlx::query(sql)
                    .bind(id)
                    .bind(topic)
                    .execute(&mut **db)
                    .await
                    .map_err(input_error)?
                    .rows_affected()
                    == 0
                {
                    return Err(missing());
                }
            }
            "work" => {
                work::attach_project(
                    db,
                    a.user,
                    a.agent,
                    id,
                    required(&p["work_id"])?,
                    a.work_edit,
                    a.global,
                )
                .await?
            }
            _ => return Err(invalid()),
        }
        id
    };
    let fact = match action {
        "create" => Some(Fact::ProjectTaskCreated),
        "comment" => Some(Fact::ProjectTaskCommentAdded),
        "time" => Some(Fact::ProjectTaskTimeLogged),
        "link" => Some(Fact::ProjectTaskRelationAdded),
        "unlink" => Some(Fact::ProjectTaskRelationRemoved),
        "topic" => Some(Fact::ProjectTaskTopicAdded),
        "untopic" => Some(Fact::ProjectTaskTopicRemoved),
        "work" => Some(Fact::ProjectTaskWorkLinked),
        _ => None,
    };
    if let Some(fact) = fact {
        batch.fact(fact, event);
    }
    let after = journal::record(db, a, id, event, action, None, changes, before.as_ref().map(|b| b.files())).await?;
    if let (Some(before), Some(after)) = (before, after) {
        before.compare(&after, event, batch);
    }
    if let Some((other, inverse)) = reciprocal {
        journal::record(
            db, a, other, Uuid::new_v4(), action, Some(event),
            json!({"relation_type": inverse}), None,
        ).await?;
    }
    if !parents.is_empty() {
        journal::rollup(db, a, &parents, event, batch).await?;
    }
    websocket::notify(db, "project.invalidate", None, json!({})).await?;
    Ok(json!({"id":id}))
}

fn catalog_table(p: &Value) -> Result<&'static str> {
    match p["catalog"].as_str() {
        Some("trackers") => Ok("project_trackers"),
        Some("categories") => Ok("project_categories"),
        Some("statuses") => Ok("project_task_status"),
        _ => Err(invalid()),
    }
}

pub(super) async fn reorder(db: &mut PgConnection, p: &Value) -> Result<(Value, bool)> {
    let table = catalog_table(p)?;
    let expected: Vec<i32> = required(&p["expected"])?;
    let from: usize = required(&p["from"])?;
    let to: usize = required(&p["to"])?;
    if from >= expected.len() || to >= expected.len() {
        return Err(invalid());
    }
    // The project write lock serializes this comparison with edits and insertions.
    let mut ids: Vec<i32> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT id FROM {table} ORDER BY position,id")))
        .fetch_all(&mut *db)
        .await?;
    if ids != expected {
        return Err(conflict());
    }
    if from == to {
        return Ok((json!({"id":ids[from]}), false));
    }
    let id = ids.remove(from);
    ids.insert(to, id);
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {table} AS item SET position = ordering.rank::integer
         FROM unnest($1::integer[]) WITH ORDINALITY AS ordering(id, rank)
         WHERE item.id = ordering.id AND item.position <> ordering.rank"
    )))
    .bind(ids)
    .execute(db)
    .await?;
    Ok((json!({"id": id}), true))
}

pub(super) async fn configure(db: &mut PgConnection, p: &Value, batch: &mut events::Batch) -> Result<(Value, bool)> {
    let table = catalog_table(p)?;
    let code = p["code"].as_str().ok_or_else(invalid)?.trim();
    let label = p["label"].as_str().ok_or_else(invalid)?.trim();
    let archived = p["archived"].as_bool().unwrap_or(false);
    let icon: Option<String> = required(&p["icon"])?;
    // The project write lock serializes both browser and service upserts.
    let edit_icon = table == "project_categories" && p.get("icon").is_some();
    let icon_column = if edit_icon { "icon" } else { "NULL::text" };
    let current: Option<(i32, i32, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT id, position, label IS DISTINCT FROM $2 OR (archived_at IS NOT NULL) <> $3
                OR {icon_column} IS DISTINCT FROM $4::text FROM {table} WHERE code=$1"
    )))
    .bind(code)
    .bind(label)
    .bind(archived)
    .bind(if edit_icon { icon.as_deref() } else { None })
    .fetch_optional(&mut *db)
    .await?;
    // Explicit positions remain supported for MCP. Browser edits keep the live order.
    let position: i32 = if let Some(value) = p.get("position") {
        required(value)?
    } else {
        match (current, p.get("id")) {
            (Some((id, position, _)), Some(expected)) if expected.as_i64() == Some(i64::from(id)) => position,
            (None, None) => sqlx::query_scalar::<_, i32>(sqlx::AssertSqlSafe(format!(
                "SELECT COALESCE(MAX(position), 0) FROM {table}"
            )))
            .fetch_one(&mut *db)
            .await?
            .checked_add(1)
            .ok_or_else(conflict)?,
            _ => return Err(conflict()),
        }
    };
    if table == "project_task_status" && archived && matches!(code, "NEW" | "IN_PROGRESS" | "DONE" | "CLOSED") {
        return Err(invalid());
    }
    if let Some((id, old_position, false)) = current && position == old_position {
        return Ok((json!({"id":id}), false));
    }
    let sql = if table == "project_task_status" {
        format!(
            "INSERT INTO {table}(code,label,position,archived_at,min_progress,max_progress)
             VALUES($1,$2,$3,CASE WHEN $4 THEN clock_timestamp() END,0,99)
             ON CONFLICT(code) DO UPDATE SET label=excluded.label,position=excluded.position,archived_at=excluded.archived_at
             RETURNING id"
        )
    } else if edit_icon {
        "INSERT INTO project_categories(code,label,position,archived_at,icon)
         VALUES($1,$2,$3,CASE WHEN $4 THEN clock_timestamp() END,$5)
         ON CONFLICT(code) DO UPDATE SET label=excluded.label,position=excluded.position,
            archived_at=excluded.archived_at,icon=excluded.icon RETURNING id".to_owned()
    } else {
        format!("INSERT INTO {table}(code,label,position,archived_at) VALUES($1,$2,$3,CASE WHEN $4 THEN clock_timestamp() END)
                 ON CONFLICT(code) DO UPDATE SET label=excluded.label,position=excluded.position,archived_at=excluded.archived_at RETURNING id")
    };
    let query = sqlx::query_scalar::<_, i32>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(code)
        .bind(label)
        .bind(position)
        .bind(archived);
    let query = if edit_icon { query.bind(icon) } else { query };
    let id = query.fetch_one(db).await.map_err(input_error)?;
    let fact = if current.is_some() {
        Fact::ProjectConfigUpdated
    } else {
        Fact::ProjectConfigCreated
    };
    batch.fact(fact, Uuid::new_v4());
    Ok((json!({"id":id}), true))
}
