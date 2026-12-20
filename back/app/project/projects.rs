use super::*;
use crate::app::{agent::share_directory::directory, share};

pub(super) async fn require_edit(db: &mut PgConnection, a: &Caller, id: i32) -> Result<()> {
    let allowed: bool = sqlx::query_scalar(concat!(
        include_str!("acl.sql"),
        " SELECT EXISTS(SELECT FROM accessible_projects WHERE id=$4 AND level=2)"
    ))
    .bind(a.user)
    .bind(a.agent)
    .bind(a.admin)
    .bind(id)
    .fetch_one(db)
    .await?;
    if !allowed {
        return Err(missing());
    }
    Ok(())
}

async fn select(db: &mut PgConnection, a: &Caller, id: i32) -> Result<bool> {
    sqlx::query_scalar(concat!(
        include_str!("acl.sql"),
        ", chosen AS (SELECT id FROM accessible_projects WHERE id=$4 AND level>0),
           selected AS (", include_str!("set_preference.sql"), ")
         SELECT EXISTS(SELECT FROM selected) FROM chosen",
    ))
    .bind(a.user)
    .bind(a.agent)
    .bind(a.admin)
    .bind(id)
    .fetch_optional(db)
    .await?
    .ok_or_else(missing)
}

fn fields(p: &Value) -> Result<(&str, Option<&str>, &str)> {
    fn optional(value: &Value) -> Result<Option<&str>> {
        match value {
            Value::Null => Ok(None),
            Value::String(text) => Ok(Some(text)),
            _ => Err(invalid()),
        }
    }
    let label = p["label"].as_str().ok_or_else(invalid)?.trim();
    let icon = optional(&p["icon"])?;
    if label.is_empty() || icon.is_some_and(|s| s.len() > 262144) {
        return Err(invalid());
    }
    Ok((label, icon, optional(&p["description"])?.unwrap_or_default()))
}

pub(super) async fn handle(db: &mut Tx<'_>, a: &Caller, action: &str, p: &Value, batch: &mut events::Batch) -> Result<Value> {
    let user = a.user.ok_or_else(denied)?;
    if action == "projects" {
        let rows: Vec<(Uuid, i32, i32, Value)> = sqlx::query_as(concat!(
            include_str!("acl.sql"),
            " SELECT p.share_id,p.owner_user_id,p.lock_version,
                jsonb_build_object('id',p.id,'label',p.label,'icon',p.icon,
                'resource_uri','galaris://project/'||p.id,'description',p.description,'can_manage',v.managed AND $4,
                'count',(SELECT count(*) FROM project_tasks t WHERE t.project_id=p.id
                    AND t.deleted_at IS NULL AND t.archived_at IS NULL)
            ) FROM accessible_projects v
            JOIN projects p USING(id) WHERE v.level>0 ORDER BY lower(p.label),p.id"
        ))
        .bind(user)
        .bind(a.agent)
        .bind(a.admin)
        .bind(a.edit)
        .fetch_all(&mut **db)
        .await?;
        if rows.is_empty() {
            return Ok(json!([]));
        }
        let keys: Vec<_> = rows.iter().map(|row| row.0).collect();
        let policies = share::Policy::read_many(db, &keys, "project").await?;
        let people = directory(db).await?;
        let mut projects = Vec::with_capacity(rows.len());
        for (key, owner, version, mut row) in rows {
            let policy = policies.get(&key).ok_or_else(missing)?;
            let state = policy.state(&people, Some((share::Kind::User, owner)), false, version);
            row["sharing"] = json!({
                "level": state.level, "can_write": state.can_write, "grants": state.grants
            });
            projects.push(row);
        }
        return Ok(Value::Array(projects));
    }
    let id: Option<i32> = required(&p["id"])?;
    if action == "select_project" {
        if let Some(id) = id {
            if select(db, a, id).await? {
                batch.fact(Fact::ProjectSelected, Uuid::new_v4());
            }
        } else {
            sqlx::query("DELETE FROM user_project_preferences WHERE user_id=$1")
                .bind(user)
                .execute(&mut **db)
                .await?;
        }
        return Ok(json!({}));
    }
    let id = if let Some(id) = id {
        let track = action == "share_project" && batch.tracks_access();
        let (mut data, key, owner, version, before): (Value, Uuid, i32, i32, Option<access_events::Capture>) = sqlx::query_as(concat!(
            include_str!("acl.sql"),
            " SELECT CASE WHEN $6 THEN jsonb_build_object('id',p.id,'label',p.label,'icon',p.icon,
                'description',p.description,'lock_version',p.lock_version) ELSE '{}'::jsonb END,
                p.share_id,p.owner_user_id,p.lock_version,
                CASE WHEN $5 AND p.owner_user_id=$1 THEN project_file_readers(p.id,NULL,'{}') END
              FROM accessible_projects v JOIN projects p USING(id) WHERE v.id=$4 AND v.level>0",
        ))
        .bind(user)
        .bind(a.agent)
        .bind(a.admin)
        .bind(id)
        .bind(track)
        .bind(action == "project")
        .fetch_optional(&mut **db)
        .await?
        .ok_or_else(missing)?;
        let manage = owner == user && a.edit;
        if action == "project" || action == "share_project" {
            let policy = share::Policy::read(db, key, "project")
                .await?
                .ok_or_else(missing)?;
            let state = policy.state(
                &directory(db).await?,
                Some((share::Kind::User, owner)),
                manage,
                version,
            );
            if action == "project" {
                data["resource_uri"] = json!(format!("galaris://project/{id}"));
                data["sharing"] = json!(state);
                data["can_manage"] = json!(manage);
                return Ok(data);
            }
            if !manage {
                return Err(denied());
            }
            let update: share::Update = required(p)?;
            policy
                .replace(db, &state, &update)
                .await
                .map_err(|e| match e {
                    share::UpdateError::Conflict => conflict(),
                    share::UpdateError::Database(error) => error.into(),
                    _ => invalid(),
                })?;
            let operation = Uuid::new_v5(&key, &version.to_be_bytes());
            if state.level != update.level || state.can_write != update.can_write {
                batch.fact(Fact::SharePolicyChanged, operation);
            }
            let mut previous: std::collections::BTreeMap<_,_> = state.grants.iter()
                .filter(|g| g.kind == share::Kind::User).map(|g| (g.id, g.can_write)).collect();
            for grant in update.grants.iter().filter(|g| g.kind == share::Kind::User) {
                let kind = match previous.remove(&grant.id) {
                    None => events::GRANTED,
                    Some(write) if write != grant.can_write => events::GRANT_CHANGED,
                    _ => continue,
                };
                batch.record(kind, "project", operation, Some(key), Some(grant.id));
            }
            for user in previous.keys() {
                batch.record(events::REVOKED, "project", operation, Some(key), Some(*user));
            }
        }
        if !manage {
            return Err(denied());
        }
        if version != required::<i32>(&p["expected_lock_version"])? {
            return Err(conflict());
        }
        if action == "delete_project" {
            let result = sqlx::query("UPDATE projects SET deleted_at=now(),deleted_by=$2 WHERE id=$1
                AND NOT EXISTS(SELECT FROM project_tasks WHERE project_id=$1 AND deleted_at IS NULL)")
                .bind(id).bind(user).execute(&mut **db).await?;
            if result.rows_affected() == 0 {
                return Err(conflict());
            }
            batch.fact(Fact::ProjectDeleted, key);
        } else if action == "save_project" {
            let (label, icon, description) = fields(p)?;
            let updated = sqlx::query(
                "UPDATE projects SET label=$2,icon=$3,description=$4,updated_at=now(),
                 updated_by=$5,lock_version=lock_version+1 WHERE id=$1
                   AND (label,icon,description) IS DISTINCT FROM ($2,$3,$4)",
            )
            .bind(id)
            .bind(label)
            .bind(icon)
            .bind(description)
            .bind(user)
            .execute(&mut **db)
            .await
            .map_err(input_error)?;
            if updated.rows_affected() == 0 {
                return Ok(json!({"id":id}));
            }
            batch.fact(Fact::ProjectUpdated, Uuid::new_v5(&key, &version.to_be_bytes()));
        } else {
            let after: Option<access_events::Capture> = sqlx::query_scalar(
                "UPDATE projects SET updated_at=now(),updated_by=$2,lock_version=lock_version+1 WHERE id=$1
                 RETURNING CASE WHEN $3::uuid[] IS NOT NULL THEN project_file_readers(NULL,NULL,$3) END")
                .bind(id).bind(user).bind(before.as_ref().map(|b| b.files())).fetch_one(&mut **db).await?;
            if let (Some(before), Some(after)) = (before, after) {
                before.compare(&after, Uuid::new_v5(&key, &version.to_be_bytes()), batch);
            }
        }
        id
    } else if action == "save_project" {
        let (label, icon, description) = fields(p)?;
        let id = sqlx::query_scalar(concat!(
            "WITH config AS (INSERT INTO share_configs(id,resource_kind,created_by)
                VALUES(gen_random_uuid(),'project',$1) RETURNING id),
             chosen AS (
                INSERT INTO projects(label,owner_user_id,created_by,share_id,icon,description)
                SELECT $2,$1,$1,id,$3,$4 FROM config RETURNING id
             ) ", include_str!("set_preference.sql"),
        ))
        .bind(user)
        .bind(label)
        .bind(icon)
        .bind(description)
        .fetch_one(&mut **db)
        .await
        .map_err(input_error)?;
        batch.fact(Fact::ProjectCreated, Uuid::new_v4());
        id
    } else {
        return Err(invalid());
    };
    websocket::notify(db, "project.invalidate", None, json!({})).await?;
    Ok(json!({"id":id}))
}
