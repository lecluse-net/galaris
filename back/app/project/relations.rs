use super::*;

pub(super) async fn change(
    db: &mut PgConnection,
    a: &Caller,
    id: i32,
    p: &Value,
    add: bool,
) -> Result<(i32, &'static str)> {
    let other: i32 = required(&p["target_id"])?;
    if other == id {
        return Err(invalid());
    }
    if !read::access(db, a, other).await?.is_some_and(|task| task.editable) {
        return Err(missing());
    }
    let (source, target, kind, inverse) = match p["relation_type"].as_str().ok_or_else(invalid)? {
        "RELATED" => (id.min(other), id.max(other), "RELATED", "RELATED"),
        "DUPLICATED_BY" => (other, id, "DUPLICATES", "DUPLICATES"),
        "BLOCKED_BY" => (other, id, "BLOCKS", "BLOCKS"),
        "FOLLOWS" => (other, id, "PRECEDES", "PRECEDES"),
        "COPIED_FROM" => (other, id, "COPIED_TO", "COPIED_TO"),
        "DUPLICATES" => (id, other, "DUPLICATES", "DUPLICATED_BY"),
        "BLOCKS" => (id, other, "BLOCKS", "BLOCKED_BY"),
        "COPIED_TO" => (id, other, "COPIED_TO", "COPIED_FROM"),
        "PRECEDES" => (id, other, "PRECEDES", "FOLLOWS"),
        _ => return Err(invalid()),
    };
    if add{
        sqlx::query("INSERT INTO project_task_relations(source_task_id,target_task_id,relation_type,created_by,created_by_agent_id)
            VALUES($1,$2,$3::text::project_task_relation_type,$4,$5)")
        .bind(source).bind(target).bind(kind).bind(a.user).bind(a.agent).execute(&mut *db).await.map_err(input_error)?;
        if kind=="PRECEDES"{
            let cycle:bool=sqlx::query_scalar(
                "WITH RECURSIVE successors(id) AS (SELECT $1::integer UNION
                 SELECT target_task_id FROM successors s JOIN project_task_relations r ON r.source_task_id=s.id
                 WHERE r.deleted_at IS NULL AND r.relation_type='PRECEDES')
                 SELECT EXISTS(SELECT FROM successors WHERE id=$2)"
            ).bind(target).bind(source).fetch_one(&mut *db).await?;
            if cycle {
                return Err(ApiError::new(StatusCode::CONFLICT, "project.dependency_cycle"));
            }
            check_generations(db).await?;
        }
    }else if sqlx::query(
        "UPDATE project_task_relations SET deleted_at=now(),deleted_by=$4
         WHERE source_task_id=$1 AND target_task_id=$2 AND relation_type::text=$3 AND deleted_at IS NULL"
    ).bind(source).bind(target).bind(kind).bind(a.user).execute(db).await?.rows_affected()==0{return Err(missing())}
    Ok((other, inverse))
}

pub(super) async fn check_generations(db: &mut PgConnection) -> Result<()> {
    let invalid:bool=sqlx::query_scalar(
      "WITH RECURSIVE lineage(id,parent) AS (
         SELECT id,parent_id FROM project_tasks WHERE parent_id IS NOT NULL AND deleted_at IS NULL
         UNION ALL SELECT l.id,t.parent_id FROM lineage l JOIN project_tasks t ON t.id=l.parent WHERE t.parent_id IS NOT NULL
       ) SELECT EXISTS(SELECT FROM lineage l JOIN project_task_relations r
         ON (r.source_task_id=l.id AND r.target_task_id=l.parent OR r.source_task_id=l.parent AND r.target_task_id=l.id)
         WHERE r.deleted_at IS NULL AND r.relation_type='PRECEDES')"
    ).fetch_one(db).await?;
    if invalid {
        return Err(ApiError::new(StatusCode::CONFLICT, "project.parent_dependency"));
    }
    Ok(())
}
