//! Reconcile journaled metadata. Remote operations have already succeeded;
//! only read-only verification of the resulting resource is permitted here.
use super::{AppState, Facts, Scope, Uuid, Value, events, json, known, projection::invalid};
use sqlx::{Acquire, PgConnection};
use std::time::Duration;

#[cfg(test)]
mod tests;

#[derive(sqlx::FromRow)]
struct Repair {
    id: Uuid,
    connection_id: Option<i32>,
    agent_id: i32,
    stamp: String,
    runtime: String,
    started_at: chrono::DateTime<chrono::Utc>,
    payload: Value,
}

impl Repair {
    async fn scope(&self, state: &AppState) -> Result<Option<Scope>, sqlx::Error> {
        let Some(connection_id) = self.connection_id else {
            return Ok(None);
        };
        let scheme: Option<String> = sqlx::query_scalar(concat!(
            include_str!("../live_bindings.sql"),
            "
            SELECT service_code FROM live_bindings WHERE connection_id=$2 AND binding_stamp=$3"
        ))
        .bind(self.agent_id)
        .bind(connection_id)
        .bind(&self.stamp)
        .fetch_optional(&state.pool)
        .await?;
        Ok(scheme.map(|scheme| Scope {
            connection_id,
            agent_id: self.agent_id,
            stamp: self.stamp.clone(),
            runtime: self.runtime.clone(),
            started_at: self.started_at,
            scheme,
        }))
    }
}

pub(super) enum Action {
    Observe(Value),
    Listing { parent: String, entries: Vec<Value>, recursive: bool, complete: bool },
    Delete(String),
    MovedAway(String),
    Move(String, Value),
    Copy(Vec<Value>),
}

async fn read(state: &AppState, scope: &Scope, uri: &str) -> Result<Value, sqlx::Error> {
    let original = scope.canonical(uri)?;
    let value = Box::pin(known::metadata(state, scope, uri))
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    if scope.canonical(value["uri"].as_str().ok_or_else(invalid)?)? != original {
        return Err(invalid());
    }
    Ok(value)
}

async fn prepare(state: &AppState, scope: &Scope, payload: &Value) -> Result<Action, sqlx::Error> {
    let result = &payload["result"];
    let uri = result["uri"].as_str().ok_or_else(invalid)?;
    let recursive = payload["recursive"].as_bool().ok_or_else(invalid)?;
    let kind = payload["kind"].as_str().ok_or_else(invalid)?;
    if kind == "ResourceMutation"
        && (!result["state"].is_string()
            || !matches!(
                result["operation"].as_str(),
                Some("append" | "create" | "delete" | "edit" | "move" | "rename" | "write")
            ))
    {
        return Err(invalid());
    }
    if kind == "ResourceTransfer" && !result["source_uri"].is_string() {
        return Err(invalid());
    }
    match kind {
        "ResourceDescriptor" => Ok(Action::Observe(result.clone())),
        "ResourceListing" => Ok(Action::Listing {
            parent: scope.canonical(uri)?,
            entries: result["entries"].as_array().ok_or_else(invalid)?.clone(),
            recursive,
            complete: !recursive && result["truncated"] == false && result["next_cursor"].is_null(),
        }),
        "ResourceMutation" if result["operation"] == "delete" => {
            if result["state"] != "deleted" {
                return Err(invalid());
            }
            Ok(Action::Delete(scope.canonical(uri)?))
        }
        "ResourceMutation" | "ResourceTransfer" => {
            let transfer = kind == "ResourceTransfer";
            let moved = if transfer {
                result["moved"].as_bool().ok_or_else(invalid)?
            } else {
                matches!(result["operation"].as_str(), Some("rename" | "move"))
            };
            let current = uri.split_once("://").ok_or_else(invalid)?.0 == scope.scheme;
            let source = result["source_uri"].as_str().filter(|s| {
                s.split_once("://")
                    .is_some_and(|(scheme, _)| scheme == scope.scheme)
            });
            if moved && let Some(source) = source {
                if !current {
                    return Ok(Action::MovedAway(scope.canonical(source)?));
                }
                return Ok(Action::Move(
                    source.to_owned(),
                    read(state, scope, uri).await?,
                ));
            }
            let mut observed = Vec::new();
            if current {
                observed.push(read(state, scope, uri).await?);
            }
            if transfer
                && !moved
                && let Some(source) = source
            {
                observed.push(read(state, scope, source).await?);
            }
            if observed.is_empty() {
                return Err(invalid());
            }
            Ok(Action::Copy(observed))
        }
        _ => Err(invalid()),
    }
}

pub(super) async fn apply(db: &mut PgConnection, scope: &Scope, action: Action) -> Result<Facts, sqlx::Error> {
    let mut facts = Facts::default();
    match action {
        Action::Observe(value) => {
            scope.observe(db, &value, &mut facts).await?;
        }
        Action::Delete(uri) => scope.delete(db, &uri, &mut facts).await?,
        // The target belongs to another binding. Reserve the source only.
        Action::MovedAway(uri) => scope.delete(db, &uri, &mut Facts::default()).await?,
        Action::Move(source, destination) => {
            scope.rename(db, &source, &destination, &mut facts).await?;
            scope.observe(db, &destination, &mut facts).await?;
        }
        Action::Copy(items) => {
            for value in items {
                scope.observe(db, &value, &mut facts).await?;
            }
        }
        Action::Listing { parent, entries, recursive, mut complete } => {
            let raw = parent.split_once("://").ok_or_else(invalid)?.1;
            let path = crate::app::file_share::console_browser::uri::relative_path(raw)
                .ok_or_else(invalid)?;
            let name = if path == "." { "/" } else { &path };
            let directory = json!({"uri":parent,"name":name,"is_collection":true,"media_type":"inode/directory"});
            let folder = scope.observe(db, &directory, &mut facts).await?;
            let mut links = super::projection::Links::default();
            for value in entries {
                let uri = value["uri"].as_str().ok_or_else(invalid)?;
                if uri.split_once("://").ok_or_else(invalid)?.0 != scope.scheme {
                    complete = false;
                    continue;
                }
                scope.project(db, &value, &mut facts, &mut links).await?;
                if !recursive && value["is_collection"] == true {
                    links.add(&parent, &scope.canonical(uri)?);
                }
            }
            links.publish(db, scope).await?;
            if complete && let Some(id) = folder {
                facts.add(events::FOLDER_LISTED, id);
            }
        }
    }
    Ok(facts)
}

pub(super) async fn tick(
    state: &AppState, engine: &events::Engine, only: Option<Uuid>,
) -> Result<bool, sqlx::Error> {
    let Some(row)=sqlx::query_as::<_,Repair>("SELECT id,connection_id,agent_id,binding_stamp AS stamp,
        runtime,started_at,payload FROM file_observation_repairs WHERE status='pending'
        AND next_attempt_at<=now() AND ($1::uuid IS NULL OR id=$1) ORDER BY next_attempt_at,id LIMIT 1")
        .bind(only).fetch_optional(&state.pool).await? else{return Ok(false)};
    let scope = row.scope(state).await?;
    // No DB transaction spans metadata requests. Recheck both the journal
    // and binding after I/O. Concurrent probes can publish at most once.
    let action = if let Some(scope) = scope.as_ref() {
        Some(
            match tokio::time::timeout(Duration::from_secs(60), prepare(state, scope, &row.payload))
                .await
            {
                Ok(result) => result,
                Err(_) => Err(sqlx::Error::PoolTimedOut),
            },
        )
    } else {
        None
    };
    let mut tx = state.pool.begin().await?;
    let current = if let Some(scope) = scope.as_ref() {
        scope.lock(&mut tx).await?
    } else {
        false
    };
    let pending = sqlx::query(
        "SELECT id FROM file_observation_repairs WHERE id=$1 AND status='pending'
        AND next_attempt_at<=clock_timestamp() FOR UPDATE SKIP LOCKED",
    )
    .bind(row.id)
    .fetch_optional(&mut *tx)
    .await?;
    if pending.is_none() {
        return Ok(false);
    }
    let mut batch = events::Batch::new(Some(axum::Extension(engine.clone())));
    if let (true, Some(scope), Some(action)) = (current, scope, action) {
        let mut savepoint = tx.begin().await?;
        let result = match action {
            Ok(action) => Box::pin(apply(&mut savepoint, &scope, action)).await,
            Err(error) => Err(error),
        };
        match result {
            Ok(facts) => {
                savepoint.commit().await?;
                facts.record(&mut batch, row.id, &scope);
                sqlx::query("UPDATE file_observation_repairs SET status='success' WHERE id=$1")
                    .bind(row.id)
                    .execute(&mut *tx)
                    .await?;
            }
            Err(error) => {
                savepoint.rollback().await?;
                let kind = match error {
                    sqlx::Error::PoolTimedOut => "TimeoutError",
                    sqlx::Error::Protocol(_) => "ValidationError",
                    sqlx::Error::RowNotFound => "ResourceUnavailable",
                    _ => "ProjectionError",
                };
                let exhausted: bool = sqlx::query_scalar("UPDATE file_observation_repairs SET attempts=attempts+1,error_type=$2,
                    status=CASE WHEN attempts>=4 THEN 'error' ELSE 'pending' END,
                    next_attempt_at=clock_timestamp()+make_interval(secs=>least(3600,30*power(2,attempts+1)))
                    WHERE id=$1 RETURNING status='error'")
                    .bind(row.id).bind(kind).fetch_one(&mut *tx).await?;
                if exhausted {
                    batch.record_index(events::OBSERVATION_FAILED, row.id, row.id,
                        scope.agent_id, scope.connection_id, &scope.stamp);
                }
            }
        }
    } else {
        sqlx::query("UPDATE file_observation_repairs SET status='excluded' WHERE id=$1")
            .bind(row.id)
            .execute(&mut *tx)
            .await?;
    }
    batch.commit_worker(tx).await?;
    Ok(true)
}
