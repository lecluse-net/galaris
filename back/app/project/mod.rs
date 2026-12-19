//! Project tasks use a single transaction boundary for users and service callers.
use crate::core::{
    authorize,
    events::Fact,
    http::{ApiError, AppState},
    websocket,
};
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;
use crate::app::dream::events;

mod access_events;
mod attachments;
mod dbadmin;
mod journal;
pub(crate) mod mcp;
mod models;
mod privileges;
mod projects;
mod read;
mod relations;
mod relay;
pub(crate) mod resources;
mod router;
#[cfg(test)]
mod tests;
mod write;

pub(crate) use read::{can_edit, chat_readers};
pub(crate) use router::{EVENTS, routes};
pub(crate) const MODULE: crate::modules::Module = crate::modules::Module {
    models: models::MODELS,
    objects: access_events::OBJECTS,
    enums: models::ENUMS,
    privileges: privileges::DEFINITIONS,
    dataset: Some(|context| Box::pin(dbadmin::seed(context.connection))),
    ..crate::modules::Module::new("app.project")
};

const ACCESS: &[&str] = &["PROJECT_ACCESS", "PROJECT_EDIT"];
type Tx<'a> = Transaction<'a, Postgres>;
type Result<T, E = ApiError> = std::result::Result<T, E>;

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid project task request",
    )
}
fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Project task unavailable")
}
fn denied() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Project access denied")
}
fn conflict() -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "Conflict with current task state")
}
fn required<T: serde::de::DeserializeOwned>(v: &Value) -> Result<T> {
    serde_json::from_value(v.clone()).map_err(|_| invalid())
}

#[derive(Default)]
struct Caller {
    user: Option<i32>,
    role: Option<i32>,
    agent: Option<i32>,
    approved_connection: Option<i32>,
    edit: bool,
    comment: bool,
    admin: bool,
    topics: bool,
    work_read: bool,
    work_edit: bool,
    global: bool,
}

impl Caller {
    fn agent(id: i32, approved_connection: Option<i32>) -> Self {
        Self {
            agent: Some(id),
            approved_connection,
            ..Default::default()
        }
    }
    async fn authorize(&mut self, db: &mut Tx<'_>, action: &str, writing: bool) -> Result<()> {
        let user = match self.user {
            Some(user) => user,
            None => {
                mcp::authorize(
                    db,
                    self.agent.ok_or_else(denied)?,
                    action,
                    self.approved_connection,
                )
                .await?
            }
        };
        {
            if !authorize::lock_any(db, user, self.role, ACCESS).await? {
                return Err(denied());
            }
            self.edit = authorize::lock_any(db, user, self.role, &["PROJECT_EDIT"]).await?;
            self.comment = authorize::lock_any(db, user, self.role, &["PROJECT_COMMENT"]).await?;
            self.admin = self.user.is_some()
                && authorize::lock_any(db, user, self.role, &["PROJECT_ADMIN"]).await?;
            self.topics =
                authorize::lock_any(db, user, self.role, &["TOPIC_ACCESS", "TOPIC_EDIT"]).await?;
            self.work_edit = authorize::lock_any(db, user, self.role, &["WORK_EDIT"]).await?;
            self.work_read = self.work_edit
                || authorize::lock_any(db, user, self.role, &["WORK_ACCESS"]).await?;
            self.global = self.user.is_some()
                && authorize::lock_any(db, user, self.role, &["AGENT_MANAGE_ALL"]).await?;
            if matches!(action, "configure" | "reorder") {
                if !authorize::lock_any(db, user, self.role, &["PROJECT_CONFIG_EDIT"]).await? {
                    return Err(denied());
                }
            } else if action == "comment" {
                if !self.comment {
                    return Err(denied());
                }
            } else if writing
                && action != "select_project"
                && !self.edit
                && !(action == "transfer" && self.admin)
            {
                return Err(denied());
            }
        }
        Ok(())
    }
}

async fn read_snapshot(pool: &sqlx::PgPool) -> Result<Tx<'static>> {
    let mut db = pool.begin().await?;
    let isolation = "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ";
    if let Err(error) = sqlx::query(isolation).execute(&mut *db).await {
        if error.as_database_error().and_then(|e| e.code()).as_deref() != Some("25001") {
            return Err(error.into());
        }
        // PostgreSQL reported an already-used transaction on checkout. Discard
        // it and establish a fresh snapshot once, before running any action.
        db.rollback().await?;
        db = pool.begin().await?;
        sqlx::query(isolation).execute(&mut *db).await?;
    }
    Ok(db)
}

async fn execute(state: &AppState, actor: Caller, action: &str, payload: Value, context: events::Context) -> Result<Value> {
    let mut db = if is_read(action) {
        read_snapshot(&state.pool).await?
    } else {
        state.pool.begin().await?
    };
    let mut batch = events::Batch::new(context);
    let response = run_with_files(&mut db, state.encryption.as_deref(), actor, action, payload, &mut [], &mut batch).await?;
    batch.commit(db).await?;
    Ok(response)
}

fn is_read(action: &str) -> bool {
    matches!(
        action,
        "list" | "get" | "catalog" | "preview" | "projects" | "project"
    )
}

async fn run(
    db: &mut Tx<'_>,
    encryption: Option<&crate::core::params::crypto::Encryption>,
    actor: Caller,
    action: &str,
    payload: Value,
) -> Result<Value> {
    // The calling MCP transport owns the outer commit, not this savepoint.
    run_with_files(db, encryption, actor, action, payload, &mut [], &mut events::Batch::new(None)).await
}

async fn run_with_files(
    db: &mut Tx<'_>,
    encryption: Option<&crate::core::params::crypto::Encryption>,
    mut actor: Caller,
    action: &str,
    payload: Value,
    files: &mut [attachments::Upload],
    batch: &mut events::Batch,
) -> Result<Value> {
    if !payload.is_object() {
        return Err(invalid());
    }
    let writing = !is_read(action);
    if writing {
        // Cross-branch dependencies, inherited grants and replay keys must be
        // evaluated against the last committed graph, including concurrent moves.
        sqlx::query("SELECT pg_advisory_xact_lock(185211,1)")
            .execute(&mut **db)
            .await?;
    }
    actor.authorize(db, action, writing).await?;
    let response = match action {
        "list" | "get" => read::tasks(db, &actor, &payload, action == "get").await?,
        "catalog" => {
            let mut catalog = read::catalog(db).await?;
            catalog["projects"] = projects::options(db, &actor).await?;
            catalog
        }
        "projects" | "project" | "save_project" | "delete_project" | "select_project"
        | "share_project" => projects::handle(db, &actor, action, &payload, batch).await?,
        "preview" => write::preview(db, &actor, &payload).await?,
        "configure" | "reorder" => {
            let result = if action == "reorder" {
                let result = write::reorder(db, &payload).await?;
                if payload["from"] != payload["to"] {
                    batch.fact(Fact::ProjectConfigReordered, Uuid::new_v4());
                }
                result
            } else {
                write::configure(db, &payload, batch).await?
            };
            websocket::notify(db, "project.invalidate", None, json!({})).await?;
            result
        }
        _ => {
            // Bind retries to the command as a whole. Never persist the request
            // or return its authentication tag in a task history.
            let mut command = payload.clone();
            if let Some(fields) = command.as_object_mut() {
                fields.remove("expected_lock_version");
            }
            if !files.is_empty() {
                command = json!([command, files.iter().map(attachments::Upload::signature).collect::<Vec<_>>()]);
            }
            let bytes = serde_json::to_vec(&command).map_err(|_| invalid())?;
            let receipt = match encryption {
                Some(key) => hex::encode(key.authenticate(b"project-event-v1\0", &bytes)),
                None => {
                    use sha2::Digest;
                    hex::encode(sha2::Sha256::digest(&bytes))
                }
            };
            write::mutate(db, &actor, action, &payload, &receipt, files, batch).await?
        }
    };
    // PostgreSQL delivers transactional NOTIFY only after successful COMMIT.
    Ok(response)
}

fn input_error(error: sqlx::Error) -> ApiError {
    if let Some(e) = error.as_database_error() {
        if e.is_unique_violation() {
            return conflict();
        }
        if e.is_check_violation()
            || e.is_foreign_key_violation()
            || e.code().as_deref() == Some("23502")
            || e.code().is_some_and(|c| c.starts_with("22"))
        {
            return invalid();
        }
    }
    error.into()
}

/// File browser uses the human viewer's ordinary task permissions, including
/// the per-task sharing policy and topic visibility.
pub(crate) async fn browse_tasks(
    db: &mut Tx<'_>,
    actor: &crate::core::user::Actor,
    id: Option<i32>,
    query: &str,
    offset: usize,
    limit: usize,
) -> Result<Vec<Value>> {
    let caller = Caller {
        user: Some(actor.user.id),
        role: actor.role_id,
        ..Default::default()
    };
    resource_tasks(db, caller, id, query, offset, limit).await
}

async fn resource_tasks(
    db: &mut Tx<'_>,
    mut caller: Caller,
    id: Option<i32>,
    query: &str,
    offset: usize,
    limit: usize,
) -> Result<Vec<Value>> {
    caller.authorize(db, if id.is_some() { "get" } else { "list" }, false).await?;
    if let Some(id) = id {
        return Ok(vec![read::tasks(db, &caller, &json!({"id":id}), true).await?]);
    }
    let size = limit.clamp(1, 500);
    let mut items = Vec::new();
    while items.len() < limit {
        let start = offset + items.len();
        let params = json!({"page":start/size+1,"page_size":size,"search":query});
        let page = read::tasks(db, &caller, &params, false).await?;
        let rows = page["items"].as_array().ok_or_else(missing)?;
        items.extend(rows.iter().skip(start % size).take(limit - items.len()).cloned());
        if rows.len() < size || offset + items.len() >= page["total"].as_u64().unwrap_or(0) as usize {
            break;
        }
    }
    Ok(items)
}
