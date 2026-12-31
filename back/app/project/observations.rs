//! An authenticated page is historical. Check live access to its identities,
//! including references from other projects, without replaying the query.
use super::{Caller, Tx};
use crate::app::{inference::contracts::InferenceError, orchestration::work};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use uuid::Uuid;

type Result<T> = std::result::Result<T, InferenceError>;
const DENIED: InferenceError = InferenceError::Forbidden;

fn id(value: &Value) -> Result<i32> {
    value
        .as_i64()
        .and_then(|v| i32::try_from(v).ok())
        .filter(|v| *v > 0)
        .ok_or(DENIED)
}

fn uuid(value: &Value) -> Result<Uuid> {
    value.as_str().and_then(|s| s.parse().ok()).ok_or(DENIED)
}

fn items(value: &Value) -> Result<&[Value]> {
    value.as_array().map(Vec::as_slice).ok_or(DENIED)
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Observation {
    tasks: BTreeSet<i32>,
    projects: BTreeSet<i32>,
    manager: Option<i32>,
    topics: BTreeSet<Uuid>,
    #[serde(default)]
    topic_filter: bool,
    files: BTreeSet<Uuid>,
    report: Option<(i32, Vec<Uuid>)>,
}

impl Observation {
    pub(crate) fn resources(projects: bool, ids: &[i32]) -> Self {
        let mut scope = Self::default();
        let rows = if projects {
            &mut scope.projects
        } else {
            &mut scope.tasks
        };
        rows.extend(ids);
        scope
    }

    pub(crate) fn detail(row: &Value) -> Result<Self> {
        let mut scope = Self::default();
        scope.include_task(row)?;
        let task = id(&row["id"])?;
        if row["sharing"]["can_manage"] == true {
            scope.manager = Some(task);
        }
        for name in ["ancestors", "subtasks"] {
            if let Some(rows) = row.get(name) {
                for related in items(rows)? {
                    scope.tasks.insert(id(&related["id"])?);
                }
            }
        }
        for topic in items(&row["topics"])? {
            scope.topics.insert(uuid(&topic["id"])?);
        }
        for attachment in items(&row["attachments"])? {
            if !attachment["source_file_id"].is_null() {
                scope.files.insert(uuid(&attachment["source_file_id"])?);
                scope.tasks.insert(id(&attachment["source_task_id"])?);
            }
        }
        let works = items(&row["report"]["works"])?;
        if !works.is_empty() {
            scope.report = Some((
                task,
                works
                    .iter()
                    .map(|w| uuid(&w["id"]))
                    .collect::<Result<_>>()?,
            ));
        }
        Ok(scope)
    }

    fn include_task(&mut self, task: &Value) -> Result<()> {
        self.tasks.insert(id(&task["id"])?);
        if !task["project_id"].is_null() {
            self.projects.insert(id(&task["project_id"])?);
        }
        if !task["parent_id"].is_null() {
            self.tasks.insert(id(&task["parent_id"])?);
        }
        for related in items(&task["relations"])? {
            self.tasks.insert(id(&related["target_id"])?);
        }
        Ok(())
    }

    pub(crate) async fn authorize(
        &self,
        tx: &mut Tx<'_>,
        agent: i32,
        action: &str,
        connection: Option<i32>,
    ) -> Result<()> {
        let mut actor = Caller::agent(agent, connection);
        actor.authorize(tx, action, false).await.map_err(|error| {
            if error.status().is_client_error() {
                DENIED
            } else {
                InferenceError::Storage
            }
        })?;
        let preview = action == "preview";
        if (!actor.edit && (preview || self.manager.is_some()))
            || (!actor.topics && (self.topic_filter || !self.topics.is_empty()))
            || (!actor.work_read && self.report.is_some())
        {
            return Err(DENIED);
        }
        let allowed: bool = sqlx::query_scalar(concat!(
            include_str!("acl.sql"),
            include_str!("attachment_sources.sql"),
            ", task_grants AS (
                SELECT t.id FROM project_tasks t JOIN visible v USING(id)
                WHERE t.id=ANY($4) AND t.deleted_at IS NULL
                  AND (NOT $6 OR v.editable)
                  AND (t.id IS DISTINCT FROM $7 OR (v.owned AND v.editable AND t.project_id IS NULL))
                ORDER BY t.id FOR SHARE OF t
              ), project_grants AS (
                SELECT p.id FROM projects p JOIN accessible_projects v USING(id)
                WHERE p.id=ANY($5) AND v.level>0 AND p.deleted_at IS NULL
                ORDER BY p.id FOR SHARE OF p
              )
              SELECT (SELECT count(*) FROM task_grants)=cardinality($4)
                 AND (SELECT count(*) FROM project_grants)=cardinality($5)
                 AND (SELECT count(*) FROM attachment_sources WHERE id=ANY($8))=cardinality($8)
                 AND (SELECT count(*) FROM topics WHERE id=ANY($9) AND deleted_at IS NULL)=cardinality($9)"
        ))
        .bind(actor.user).bind(actor.agent).bind(actor.admin)
        .bind(self.tasks.iter().copied().collect::<Vec<_>>())
        .bind(self.projects.iter().copied().collect::<Vec<_>>())
        .bind(preview).bind(self.manager)
        .bind(self.files.iter().copied().collect::<Vec<_>>())
        .bind(self.topics.iter().copied().collect::<Vec<_>>())
        .fetch_one(&mut **tx).await.map_err(|_| InferenceError::Storage)?;
        if !allowed {
            return Err(DENIED);
        }
        if let Some((task, works)) = &self.report {
            work::authorize_project_report(tx, agent, *task, works).await?;
        }
        Ok(())
    }
}

pub(crate) async fn authorize_observation(
    tx: &mut Tx<'_>,
    agent: i32,
    name: &str,
    args: &Map<String, Value>,
    result: &Value,
    connection: Option<i32>,
) -> Result<()> {
    let action = name.strip_prefix("project_").ok_or(DENIED)?;
    let mut scope = Observation::default();
    match action {
        "list" => {
            for task in items(&result["items"])? {
                scope.include_task(task)?;
            }
            // An empty filtered page never asserted that its filter exists.
            // The caller must still have the right to filter by topic.
            scope.topic_filter = args.get("topic_id").is_some_and(|v| !v.is_null());
        }
        "get" if args.get("id") == Some(&result["id"]) => scope = Observation::detail(result)?,
        "catalog" => {
            for project in items(&result["projects"])? {
                scope.projects.insert(id(&project["id"])?);
            }
        }
        "preview" => {
            scope.tasks.insert(id(args.get("id").ok_or(DENIED)?)?);
            for field in ["old_parent_id", "new_parent_id"] {
                if !result[field].is_null() {
                    scope.tasks.insert(id(&result[field])?);
                }
            }
        }
        _ => return Err(DENIED),
    }
    scope.authorize(tx, agent, action, connection).await
}
