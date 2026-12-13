use super::*;
use crate::app::{agent::share_directory::directory, share, work};

pub(crate) async fn conversation_access(
    db: &mut Tx<'_>,
    user: i32,
    role: Option<i32>,
    agent: i32,
    task: i32,
) -> Result<bool, sqlx::Error> {
    if !authorize::lock_any(db, user, role, ACCESS).await? {
        return Ok(false);
    }
    // Check each reader separately. Combining their grants would allow either
    // participant to disclose a private task to the other.
    for (user_id, agent_id) in [(Some(user), None), (None, Some(agent))] {
        let visible: bool = sqlx::query_scalar(concat!(
            include_str!("acl.sql"),
            " SELECT EXISTS(SELECT FROM visible WHERE id=$4)"
        ))
        .bind(user_id)
        .bind(agent_id)
        .bind(false)
        .bind(task)
        .fetch_one(&mut **db)
        .await?;
        if !visible {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(crate) async fn can_edit(
    db: &mut PgConnection,
    user: Option<i32>,
    agent: Option<i32>,
    id: i32,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(concat!(
        include_str!("acl.sql"),
        " SELECT EXISTS(SELECT FROM visible WHERE id=$4 AND editable)"
    ))
    .bind(user)
    .bind(agent)
    .bind(false)
    .bind(id)
    .fetch_one(db)
    .await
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
    let mut result: Value =
        sqlx::query_scalar(concat!(include_str!("acl.sql"), include_str!("tasks.sql")))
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
        sqlx::query_scalar(concat!(include_str!("acl.sql"), include_str!("detail.sql")))
            .bind(a.user)
            .bind(a.agent)
            .bind(a.admin)
            .bind(id)
            .bind(a.topics)
            .fetch_one(&mut *db)
            .await?;
    target.extend(required::<serde_json::Map<String, Value>>(&extra)?);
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

pub(super) async fn catalog(db: &mut PgConnection) -> Result<Value> {
    let mut data:Value=sqlx::query_scalar(
      "SELECT jsonb_build_object(
       'statuses',(SELECT jsonb_agg(s ORDER BY position,id) FROM project_task_status s),
       'trackers',(SELECT jsonb_agg(t ORDER BY position,id) FROM project_trackers t),
       'categories',coalesce((SELECT jsonb_agg(c ORDER BY position,id) FROM project_categories c),'[]'))"
    ).fetch_one(&mut *db).await?;
    data["principals"] = json!(directory(db).await?);
    Ok(data)
}
