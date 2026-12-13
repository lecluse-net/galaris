//! Private graph layouts shared with Python graph pages during coexistence.
pub(super) mod contracts;
#[cfg(test)]
mod tests;

use axum::{
    Extension, Json, Router,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

use super::{browse, item_router::authorize_agent, privileges::READ, projection::strip};
use crate::{
    app::{document, documentation::Snapshots},
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};
use contracts::{Context, Preferences, Write};

type Db = Transaction<'static, Postgres>;
type Result<T> = std::result::Result<T, ApiError>;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/memory/graph/state/read", post(read))
        .route("/api/memory/graph/state", post(write))
}

fn invalid() -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid graph layout.")
}

fn conflict() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "Graph view changed; reload its revision before saving.",
    )
}

struct Request {
    state: AppState,
    actor: Actor,
    headers: HeaderMap,
    docs: Option<Extension<Snapshots>>,
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    docs: Option<Extension<Snapshots>>,
    input: std::result::Result<Json<Context>, JsonRejection>,
) -> Result<Json<Value>> {
    let Json(context) = input.map_err(|_| invalid())?;
    Request {
        state,
        actor,
        headers,
        docs,
    }
    .execute(&context, None)
    .await
}

async fn write(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    docs: Option<Extension<Snapshots>>,
    input: std::result::Result<Json<Write>, JsonRejection>,
) -> Result<Json<Value>> {
    let Json(mut change) = input.map_err(|_| invalid())?;
    if !change.valid() {
        return Err(invalid());
    }
    Request {
        state,
        actor,
        headers,
        docs,
    }
    .execute(&change.context, Some(&change))
    .await
}

async fn candidates(
    db: &mut PgConnection,
    context: &Context,
    keys: &[Uuid],
) -> Result<Vec<(Uuid, Uuid, i32)>> {
    let sql = include_str!("graph_state/candidates.sql")
        .replace(
            "/* graph filters */",
            concat!(include_str!("graph_state/filters.sql"), "\n", include_str!("process_visibility.sql")),
        )
        .replace(
            "/* document rights */",
            &document::agent_graph_references_sql(),
        );
    Ok(sqlx::query_as(&sql)
        .bind(context.agent_id)
        .bind(keys)
        .bind(context.topic_item_id)
        .bind(context.contact_item_id)
        .bind(strip(&context.query))
        .fetch_all(db)
        .await?)
}

impl Request {
    async fn admit(
        &self,
        mut db: Db,
        context: &Context,
        keys: HashSet<Uuid>,
    ) -> Result<(Db, HashSet<Uuid>)> {
        if keys.is_empty() {
            return Ok((db, keys));
        }
        sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
        let keys: Vec<_> = keys.into_iter().collect();
        let initial = candidates(&mut db, context, &keys).await?;
        let ids: HashSet<_> = initial.iter().map(|(_, item, _)| *item).collect();
        let ids: Vec<_> = ids.into_iter().collect();
        let (mut db, visible) = browse::graph_nodes(
            &self.state,
            &self.actor,
            &self.headers,
            self.docs.as_deref(),
            db,
            context.agent_id,
            &ids,
        )
        .await?;
        let allowed: HashSet<_> = visible.into_iter().collect();
        // A provider probe can reopen the transaction. Recheck that each
        // admitted item still witnesses the same direct node or context edge.
        let prior: HashSet<_> = initial.into_iter().collect();
        let current = candidates(&mut db, context, &keys).await?;
        let nodes = current
            .into_iter()
            .filter(|row| allowed.contains(&row.1) && prior.contains(row))
            .map(|row| row.0)
            .collect();
        Ok((db, nodes))
    }

    async fn execute(&self, context: &Context, change: Option<&Write>) -> Result<Json<Value>> {
        if context.agent_id <= 0 || context.query.chars().count() > 2_000 {
            return Err(invalid());
        }
        let mut db = self.state.pool.begin().await?;
        authorize_agent(&mut db, &self.actor, Some(context.agent_id), READ, false).await?;
        let key = context.key();
        let user = self.actor.user.id;
        let view = sqlx::query_as::<_, (Uuid, i32, Value)>(
            "SELECT id, revision, preferences FROM public.memory_graph_views
             WHERE user_id=$1 AND agent_id=$2 AND context_key=$3",
        )
        .bind(user)
        .bind(context.agent_id)
        .bind(&key)
        .fetch_optional(&mut *db)
        .await?;
        let exists = view.is_some();
        let (id, mut revision, saved) = view.unwrap_or_else(|| (Uuid::new_v4(), 0, json!({})));
        if change.is_some_and(|patch| patch.expected_revision != revision) {
            return Err(conflict());
        }
        let invalid_preferences = Preferences::parse(saved.clone()).is_none();
        let mut reset = invalid_preferences || change.is_some_and(|p| p.reset_layout);
        let mut merged = if reset { json!({}) } else { saved };
        if let Some(patch) = change {
            merged
                .as_object_mut()
                .ok_or_else(invalid)?
                .extend(patch.preferences.clone());
        }
        let mut preferences = Preferences::parse(merged.clone()).ok_or_else(invalid)?;
        let mut keys = preferences.keys();
        if let Some(patch) = change {
            keys.extend(patch.positions.keys().copied());
        }
        let (mut db, allowed) = self.admit(db, context, keys).await?;
        preferences.filter(&allowed);

        // Only acquire the view lock after all external checks. A concurrent
        // save may have won the race while its sources were being verified.
        if !exists && change.is_some() {
            let inserted = sqlx::query(
                "INSERT INTO public.memory_graph_views(id,user_id,agent_id,context_key)
                 VALUES($1,$2,$3,$4) ON CONFLICT(user_id,agent_id,context_key) DO NOTHING",
            )
            .bind(id)
            .bind(user)
            .bind(context.agent_id)
            .bind(&key)
            .execute(&mut *db)
            .await
            .map_err(write_error)?;
            if inserted.rows_affected() != 1 {
                return Err(conflict());
            }
        }
        if exists {
            let current = sqlx::query_scalar::<_, i32>(
                "SELECT revision FROM public.memory_graph_views WHERE id=$1 FOR UPDATE",
            )
            .bind(id)
            .fetch_optional(&mut *db)
            .await
            .map_err(write_error)?;
            if current != Some(revision) {
                return Err(conflict());
            }
        }
        let mut positions = BTreeMap::new();
        if exists
            && !reset
            && sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM public.memory_graph_positions WHERE view_id=$1
               AND (abs(x)>1e15 OR abs(y)>1e15))",
            )
            .bind(id)
            .fetch_one(&mut *db)
            .await?
        {
            reset = true;
            preferences = Preferences::default();
            if change.is_some() {
                revision += 1;
            }
        } else if let Some(patch) = change {
            for (node, point) in &patch.positions {
                if allowed.contains(node) {
                    positions.insert(*node, json!(point));
                }
            }
        }
        if reset {
            sqlx::query("DELETE FROM public.memory_graph_positions WHERE view_id=$1")
                .bind(id)
                .execute(&mut *db)
                .await?;
        }
        if change.is_some() || reset {
            revision += 1;
            // Read filtering is temporary. A camera-only patch must not erase
            // previously saved expansions while a source is unavailable.
            let filtered = json!(preferences);
            if reset {
                merged = filtered;
            } else if let Some(patch) = change {
                for field in patch.preferences.keys() {
                    merged[field] = filtered[field].clone();
                }
            }
            sqlx::query(
                "UPDATE public.memory_graph_views SET revision=$2, preferences=$3, updated_at=now() WHERE id=$1",
            ).bind(id).bind(revision).bind(merged).execute(&mut *db).await?;
        }
        if !positions.is_empty() {
            sqlx::query(
                "INSERT INTO public.memory_graph_positions(id,view_id,node_key,x,y)
                 SELECT gen_random_uuid(),$1,key::uuid,(value->>'x')::float8,(value->>'y')::float8
                 FROM jsonb_each($2) ON CONFLICT(view_id,node_key) DO NOTHING",
            )
            .bind(id)
            .bind(json!(positions))
            .execute(&mut *db)
            .await?;
            let anchors = sqlx::query_as::<_, (Uuid, f64, f64)>(
                "SELECT node_key,x,y FROM public.memory_graph_positions WHERE view_id=$1 AND node_key=ANY($2)",
            ).bind(id).bind(positions.keys().copied().collect::<Vec<_>>()).fetch_all(&mut *db).await?;
            for (node, x, y) in anchors {
                positions.insert(node, json!({"x":x, "y":y}));
            }
        }
        db.commit().await.map_err(write_error)?;
        Ok(Json(
            json!({"format_version":1, "revision":revision, "preferences":preferences, "positions":positions}),
        ))
    }
}

fn write_error(error: sqlx::Error) -> ApiError {
    if error.as_database_error().and_then(|e| e.code()).as_deref() == Some("40001") {
        conflict()
    } else {
        error.into()
    }
}
