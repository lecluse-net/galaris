//! Connection-scoped resource identifiers. Providers supply canonical ancestors,
//! never a list of ancestors supplied by a caller.
use crate::{
    app::{
        agent::share_directory::directory,
        share::{Kind, Policy, State as Sharing, Update, UpdateError},
    },
    core::{
        authorize,
        http::{ApiError, AppState},
        user::Actor,
    },
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/connections/{id}/sharing", get(inspect).put(replace))
        .route("/api/connections/shared", get(shared))
}

#[derive(Deserialize)]
struct Target {
    kind: String,
    locator: String,
}

impl Target {
    fn rights(&self) -> Result<(&'static str, &'static str), ApiError> {
        if self.locator.trim().is_empty()
            || self.locator.len() > 1800
            || self.locator.chars().any(char::is_control)
        {
            return Err(invalid("Invalid resource locator"));
        }
        match self.kind.as_str() {
            "calendar" | "calendar_event" => Ok(("CALENDAR_ACCESS", "CALENDAR_EDIT")),
            "contact" | "address_book" => Ok(("CONTACT_ACCESS", "CONTACT_EDIT")),
            "file" | "file_folder" => Ok(("FILE_ACCESS", "FILE_EDIT")),
            "mail_message" | "mail_folder" => Ok(("MAIL_ACCESS", "MAIL_EDIT")),
            _ => Err(invalid("Unsupported resource kind")),
        }
    }
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}
pub(crate) fn unavailable() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Resource not found")
}

async fn owner<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
    target: &Target,
) -> Result<Transaction<'a, Postgres>, ApiError> {
    let (_, edit) = target.rights()?;
    authorize::require_any(&state.pool, actor, headers, &[edit]).await?;
    let mut tx = state.pool.begin().await?;
    actor.lock_grant(&mut tx, headers, &[edit]).await?;
    sqlx::query("SELECT c.id FROM connections c JOIN services s ON s.id=c.service_id
       WHERE c.id=$1 AND c.user_id=$2 AND CASE
         WHEN $3='calendar' THEN EXISTS (
            SELECT FROM calendar_feeds WHERE connection_id=c.id AND id::text=$4 AND deleted_at IS NULL FOR SHARE)
         WHEN $3='calendar_event' THEN EXISTS (
            SELECT FROM calendar_feeds f JOIN calendar_events ev ON ev.calendar_id=f.id
            WHERE f.connection_id=c.id AND ev.id::text=$4 AND ev.deleted_at IS NULL AND f.deleted_at IS NULL FOR SHARE OF f,ev)
         WHEN $3='address_book' THEN (s.code='contact' OR jsonb_typeof(s.carddav_config)='object') AND $4=c.id::text
         WHEN $3='contact' THEN (jsonb_typeof(s.carddav_config)='object' AND position('/' in $4)=0)
            OR EXISTS (SELECT FROM address_book_contacts WHERE connection_id=c.id AND id::text=$4 FOR SHARE)
         WHEN $3 IN ('file','file_folder') THEN s.file_share_config->>'service' IN ('nextcloud','samba')
         WHEN $3 IN ('mail_message','mail_folder') THEN jsonb_typeof(s.mail_config)='object'
         ELSE false END FOR UPDATE OF c")
        .bind(id)
        .bind(actor.user.id)
        .bind(&target.kind)
        .bind(&target.locator)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(unavailable)?;
    Ok(tx)
}

/// Calendar events are soft-deleted. Drop their policies in the same transaction
/// so a later resynchronization cannot restore a revoked delegation.
pub(crate) async fn forget_calendar(
    db: &mut PgConnection,
    feed: i32,
    event: Option<Uuid>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM share_configs sc USING connection_resource_shares r, calendar_feeds f
         WHERE f.id=$1 AND f.connection_id=r.connection_id AND r.share_id=sc.id
           AND (($2::uuid IS NULL AND r.resource_kind='calendar' AND r.locator=f.id::text)
             OR (r.resource_kind='calendar_event' AND
                 (r.locator=$2::uuid::text OR ($2 IS NULL AND EXISTS (
                      SELECT FROM calendar_events ev WHERE ev.calendar_id=f.id AND ev.id::text=r.locator)))))",
    )
    .bind(feed)
    .bind(event)
    .execute(db)
    .await?;
    Ok(())
}

pub(crate) async fn forget(
    db: &mut PgConnection,
    id: i32,
    kind: &str,
    locator: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM share_configs sc USING connection_resource_shares r
        WHERE sc.id=r.share_id AND r.connection_id=$1 AND r.resource_kind=$2 AND r.locator=$3",
    )
    .bind(id)
    .bind(kind)
    .bind(locator)
    .execute(db)
    .await?;
    Ok(())
}

async fn current(
    db: &mut PgConnection,
    id: i32,
    target: &Target,
    user: i32,
) -> Result<(Option<Policy>, Sharing), ApiError> {
    let recipients = directory(db).await?;
    let owner = (Kind::User, user);
    let key = sqlx::query_scalar::<_, Uuid>(
        "SELECT share_id FROM connection_resource_shares
        WHERE connection_id=$1 AND resource_kind=$2 AND locator=$3",
    )
    .bind(id)
    .bind(&target.kind)
    .bind(&target.locator)
    .fetch_optional(&mut *db)
    .await?;
    let Some(key) = key else {
        return Ok((None, Sharing::preview(&recipients, owner)));
    };
    let policy = Policy::read(db, key, &target.kind)
        .await?
        .ok_or_else(unavailable)?;
    let view = policy.state(&recipients, Some(owner), true, policy.revision());
    Ok((Some(policy), view))
}

async fn inspect(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(target): Query<Target>,
) -> Result<Json<Sharing>, ApiError> {
    let mut tx = owner(&state, &actor, &headers, id, &target).await?;
    let (_, view) = current(&mut tx, id, &target, actor.user.id).await?;
    tx.commit().await?;
    Ok(Json(view))
}

async fn replace(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(target): Query<Target>,
    Json(update): Json<Update>,
) -> Result<Json<Sharing>, ApiError> {
    let mut tx = owner(&state, &actor, &headers, id, &target).await?;
    let (policy, view) = current(&mut tx, id, &target, actor.user.id).await?;
    let policy = if let Some(policy) = policy {
        policy
    } else {
        let key = Uuid::new_v4();
        sqlx::query("INSERT INTO share_configs(id,resource_kind,created_by) VALUES($1,$2,$3)")
            .bind(key)
            .bind(&target.kind)
            .bind(actor.user.id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO connection_resource_shares(share_id,connection_id,resource_kind,locator)
                    VALUES($1,$2,$3,$4)",
        )
        .bind(key)
        .bind(id)
        .bind(&target.kind)
        .bind(&target.locator)
        .execute(&mut *tx)
        .await?;
        Policy::read(&mut tx, key, &target.kind)
            .await?
            .ok_or_else(unavailable)?
    };
    policy
        .replace(&mut tx, &view, &update)
        .await
        .map_err(|e| match e {
            UpdateError::NotManager => unavailable(),
            UpdateError::Conflict => ApiError::new(StatusCode::CONFLICT, "Sharing changed"),
            UpdateError::Invalid(message) => invalid(message),
            UpdateError::UnknownRecipient => invalid("Unknown recipient"),
            UpdateError::Database(e) => e.into(),
        })?;
    let (_, view) = current(&mut tx, id, &target, actor.user.id).await?;
    tx.commit().await?;
    Ok(Json(view))
}

#[derive(Deserialize)]
struct Filter {
    kind: String,
    #[serde(default)]
    skip: i64,
    limit: Option<i64>,
}

async fn shared(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<Filter>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let target = Target {
        kind: query.kind,
        locator: "/".into(),
    };
    let (read, edit) = target.rights()?;
    let limit = query.limit.unwrap_or(50);
    if query.skip < 0 || !(1..=500).contains(&limit) {
        return Err(invalid("Invalid page"));
    }
    authorize::require_any(&state.pool, &actor, &headers, &[read, edit]).await?;
    let mut tx = state.pool.begin().await?;
    let editable = authorize::check_any_in(&mut *tx, &actor, &[edit]).await?;
    let entries = sqlx::query_as::<_, (i32, String, String, bool, Option<i32>)>(
        "SELECT c.id,s.code,r.locator,e.can_write,ev.calendar_id FROM connection_resource_shares r
         JOIN share_effective_access e ON e.share_id=r.share_id
         JOIN connections c ON c.id=r.connection_id JOIN services s ON s.id=c.service_id
         JOIN users u ON u.id=c.user_id AND u.is_active
         LEFT JOIN calendar_events ev ON r.resource_kind='calendar_event' AND ev.id::text=r.locator
            AND ev.deleted_at IS NULL AND EXISTS (SELECT FROM calendar_feeds f WHERE f.id=ev.calendar_id
                AND f.connection_id=c.id AND f.active AND f.deleted_at IS NULL)
         WHERE (r.resource_kind<>'calendar_event' OR ev.id IS NOT NULL)
         AND e.user_id=$1 AND c.user_id<>$1 AND c.active AND r.resource_kind=$2
         ORDER BY c.id,r.locator OFFSET $3 LIMIT $4",
    )
    .bind(actor.user.id)
    .bind(&target.kind)
    .bind(query.skip)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(entries.into_iter().map(|(id,code,locator,write,calendar)|json!({
        "calendar_id":calendar,
        "connection_id":id,"service_code":code,"locator":locator,"can_write":editable && write
    })).collect()))
}

#[derive(Clone, Copy)]
pub(crate) enum Reader {
    User(i32),
    Agent(i32),
}

/// Lock both the source and a sufficient effective grant through a mutation.
/// For external reads, call again before returning the provider response.
pub(crate) async fn require(
    db: &mut PgConnection,
    reader: Reader,
    id: i32,
    targets: &[(&str, String)],
    write: bool,
) -> Result<(), ApiError> {
    let (user, agent) = match reader {
        Reader::User(id) => (Some(id), None),
        Reader::Agent(id) => (None, Some(id)),
    };
    let owner: i32 = sqlx::query_scalar(
        "SELECT c.user_id FROM connections c
        JOIN users u ON u.id=c.user_id AND u.is_active
        WHERE c.id=$1 AND c.active FOR SHARE OF c,u",
    )
    .bind(id)
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(unavailable)?;
    if user == Some(owner) {
        return Ok(());
    }
    let (kinds, keys): (Vec<_>, Vec<_>) = targets.iter().map(|(k, v)| (*k, v.as_str())).unzip();
    sqlx::query(
        "SELECT e.id FROM connection_resource_shares r
        JOIN share_effective_access e ON e.share_id=r.share_id
        JOIN unnest($2::text[],$3::text[]) t(kind,locator)
            ON t.kind=r.resource_kind AND t.locator=r.locator
        WHERE r.connection_id=$1 AND (e.user_id=$4 OR e.agent_id=$5)
          AND (NOT $6 OR e.can_write) ORDER BY e.id LIMIT 1 FOR SHARE OF e,r",
    )
    .bind(id)
    .bind(kinds)
    .bind(keys)
    .bind(user)
    .bind(agent)
    .bind(write)
    .fetch_optional(db)
    .await?
    .ok_or_else(unavailable)?;
    Ok(())
}
