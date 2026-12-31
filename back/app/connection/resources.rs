//! Connection-scoped resource identifiers. Providers supply canonical ancestors,
//! never a list of ancestors supplied by a caller.
use crate::core::authorize::ActorGrants as _;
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
use std::collections::BTreeMap;
use uuid::Uuid;

// An invalidation contains only a connection id. Resource grants never
// subscribe a delegate to activity across the underlying mailbox.
pub(crate) const MAIL_EVENTS: crate::core::websocket::EventPolicy = crate::core::websocket::EventPolicy {
    subject: "mail",
    privileges: &["MAIL_ACCESS", "MAIL_EDIT"],
    explicit_subscription: &["invalidate"],
    allow: |pool, actor, action, room, data| Box::pin(async move {
        let Some(id) = data.as_i64().and_then(|id| i32::try_from(id).ok()) else { return Ok(None) };
        if room.is_some() || action != "invalidate" { return Ok(None); }
        let grants = authorize::granted_codes_in(pool, actor, &["MAIL_ACCESS","MAIL_EDIT","AGENT_MANAGE_ALL"]).await?;
        if !grants.contains("MAIL_ACCESS") && !grants.contains("MAIL_EDIT") { return Ok(None); }
        let allowed: bool = sqlx::query_scalar("SELECT EXISTS (
            SELECT 1 FROM connections c LEFT JOIN agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
            WHERE c.active AND c.id=$1 AND (c.user_id=$2 OR (a.id IS NOT NULL AND ($3 OR a.user_id=$2))))")
            .bind(id).bind(actor.user.id).bind(grants.contains("AGENT_MANAGE_ALL")).fetch_one(pool).await?;
        Ok(allowed.then_some(Value::from(id)))
    }),
};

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
         WHEN $3 IN ('file','file_folder') THEN s.file_share_config->>'service' =ANY($5::text[])
         WHEN $3 IN ('mail_message','mail_folder') THEN jsonb_typeof(s.mail_config)='object'
         ELSE false END FOR UPDATE OF c")
        .bind(id)
        .bind(actor.user.id)
        .bind(&target.kind)
        .bind(&target.locator)
        .bind(crate::modules::SHARED_FILES)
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

/// The connection remains locked through this lookup. Opening a sharing
/// preview must never create a policy or confer a grant.
async fn sharing_policy(
    db: &mut PgConnection,
    id: i32,
    target: &Target,
    create_for: Option<i32>,
) -> Result<Option<(Uuid, Policy)>, ApiError> {
    let key = sqlx::query_scalar::<_, Uuid>(
        "SELECT share_id FROM public.connection_resource_shares
         WHERE connection_id=$1 AND resource_kind=$2 AND locator=$3",
    )
    .bind(id)
    .bind(&target.kind)
    .bind(&target.locator)
    .fetch_optional(&mut *db)
    .await?;
    if let Some(key) = key {
        let policy = Policy::read(db, key, &target.kind).await?.ok_or_else(unavailable)?;
        return Ok(Some((key, policy)));
    }
    let Some(user) = create_for else {
        return Ok(None);
    };
    let key = Uuid::new_v4();
    let policy = Policy::create(db, key, &target.kind, user).await?;
    sqlx::query(
        "INSERT INTO public.connection_resource_shares(share_id,connection_id,resource_kind,locator)
         VALUES($1,$2,$3,$4)",
    )
    .bind(key)
    .bind(id)
    .bind(&target.kind)
    .bind(&target.locator)
    .execute(db)
    .await?;
    Ok(Some((key, policy)))
}

async fn inspect(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(target): Query<Target>,
) -> Result<Json<Sharing>, ApiError> {
    let mut tx = owner(&state, &actor, &headers, id, &target).await?;
    let recipients = directory(&mut tx).await?;
    let owner = (Kind::User, actor.user.id);
    let view = match sharing_policy(&mut tx, id, &target, None).await? {
        Some((_, policy)) => policy.state(&recipients, Some(owner), true, policy.revision()),
        None => Sharing::preview(&recipients, owner),
    };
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
    let recipients = directory(&mut tx).await?;
    let owner = (Kind::User, actor.user.id);
    let (key, policy) = sharing_policy(&mut tx, id, &target, Some(actor.user.id))
        .await?
        .ok_or_else(unavailable)?;
    let view = policy.state(&recipients, Some(owner), true, policy.revision());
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
    let updated = Policy::read(&mut tx, key, &target.kind).await?.ok_or_else(unavailable)?;
    let view = updated.state(&recipients, Some(owner), true, updated.revision());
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
    if query.skip < 0 || limit < 1 {
        return Err(invalid("Invalid page"));
    }
    let grants = authorize::granted_codes_in(&state.pool, &actor, &[read, edit]).await?;
    let editable = grants.contains(edit);
    if !editable && !grants.contains(read) {
        return Err(authorize::missing_privileges(&headers, &[read, edit]));
    }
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
    .fetch_all(&state.pool)
    .await?;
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

/// Read access to every requested personal calendar is mandatory. Lock the
/// live owners first, then check only the non-owned calendars. Sharing one
/// event does not grant visibility of the calendar that contains it.
pub(crate) async fn require_calendars(
    db: &mut PgConnection,
    user: i32,
    calendars: &[(i32, i32)],
) -> Result<(), ApiError> {
    if calendars.is_empty() {
        return Ok(());
    }
    let ids = calendars.iter().map(|&(account, _)| account).collect::<Vec<_>>();
    let owners = sqlx::query_as::<_, (i32, i32)>(
        "SELECT c.id,c.user_id FROM public.connections c
         JOIN public.users u ON u.id=c.user_id AND u.is_active
         WHERE c.id=ANY($1) AND c.active ORDER BY c.id FOR SHARE OF c,u",
    )
    .bind(ids)
    .fetch_all(&mut *db)
    .await?
    .into_iter()
    .collect::<std::collections::BTreeMap<_, _>>();
    let mut shared = std::collections::BTreeSet::new();
    for &(account, calendar) in calendars {
        if *owners.get(&account).ok_or_else(unavailable)? != user {
            shared.insert((account, calendar.to_string()));
        }
    }
    if shared.is_empty() {
        return Ok(());
    }
    let (accounts, locators): (Vec<_>, Vec<_>) = shared.into_iter().unzip();
    let allowed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM unnest($1::int[],$2::text[]) t(account,locator)
         CROSS JOIN LATERAL (
            SELECT e.id FROM public.connection_resource_shares r
            JOIN public.share_effective_access e ON e.share_id=r.share_id
            WHERE r.connection_id=t.account AND r.resource_kind='calendar'
              AND r.locator=t.locator AND e.user_id=$3
            ORDER BY e.id LIMIT 1 FOR SHARE OF e,r
         ) access",
    )
    .bind(&accounts)
    .bind(locators)
    .bind(user)
    .fetch_one(db)
    .await?;
    if allowed != accounts.len() as i64 {
        return Err(unavailable());
    }
    Ok(())
}

/// An account selector can locate a potentially shared mailbox. The provider
/// must still check the requested resource or folder before returning data.
pub(crate) async fn has_mail_share(
    db: &mut PgConnection,
    id: i32,
    user: i32,
    write: bool,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.connection_resource_shares r
            JOIN public.share_effective_access e ON e.share_id=r.share_id
            WHERE r.connection_id=$1 AND e.user_id=$2 AND r.resource_kind IN ('mail_folder','mail_message')
              AND (NOT $3 OR e.can_write))",
    )
    .bind(id)
    .bind(user)
    .bind(write)
    .fetch_one(db)
    .await
}

/// Keep the folder grants stable after rechecking the loaded mailbox.
pub(crate) async fn mail_folder_grants(
    db: &mut PgConnection,
    id: i32,
    user: i32,
) -> Result<BTreeMap<String, bool>, sqlx::Error> {
    let rows = sqlx::query_as::<_, (String, bool)>(
        "SELECT r.locator,e.can_write FROM public.connection_resource_shares r
         JOIN public.share_effective_access e ON e.share_id=r.share_id
         WHERE r.connection_id=$1 AND r.resource_kind='mail_folder' AND e.user_id=$2
         ORDER BY r.locator FOR SHARE OF r,e",
    )
    .bind(id)
    .bind(user)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().collect())
}

/// Prefixes are only candidates. The Mail provider must confirm the remote
/// hierarchy delimiter before using an inherited folder grant.
pub(crate) async fn mail_folder_candidates(
    db: &mut PgConnection,
    reader: Reader,
    account: i32,
    folder: &str,
    write: bool,
) -> Result<Vec<String>, sqlx::Error> {
    let (user, agent) = match reader {
        Reader::User(id) => (Some(id), None),
        Reader::Agent(id) => (None, Some(id)),
    };
    sqlx::query_scalar(
        "SELECT r.locator FROM public.connection_resource_shares r
         JOIN public.share_effective_access e ON e.share_id=r.share_id
         JOIN public.connections c ON c.id=r.connection_id AND c.active
         JOIN public.users u ON u.id=c.user_id AND u.is_active
         WHERE r.connection_id=$1 AND (e.user_id=$2 OR e.agent_id=$3)
           AND r.resource_kind='mail_folder' AND starts_with($4,r.locator)
           AND (NOT $5 OR e.can_write) ORDER BY r.locator FOR SHARE OF r,e,c,u",
    )
    .bind(account)
    .bind(user)
    .bind(agent)
    .bind(folder)
    .bind(write)
    .fetch_all(db)
    .await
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
    require_personal(db, reader, id, targets, write, false).await
}

pub(crate) async fn require_address_book(
    db: &mut PgConnection,
    reader: Reader,
    book: i32,
    keys: &[(&str, String)],
    write: bool,
) -> Result<(), ApiError> {
    require_personal(db, reader, book, keys, write, true).await
}

/// A human can use a managed agent's active CardDAV connection directly.
/// A delegated operation must supply the exact Service selected by the tool.
/// Other readers need a grant from a live personal account.
pub(crate) async fn require_carddav(
    db: &mut PgConnection,
    reader: Reader,
    book: i32,
    keys: &[(&str, String)],
    write: bool,
    service_code: Option<&str>,
) -> Result<(), ApiError> {
    let managed = match (reader, service_code) {
        (Reader::User(user), None) => sqlx::query(
            "SELECT c.id FROM public.connections c JOIN public.agents a ON a.id=c.agent_id
             WHERE c.id=$1 AND c.active AND a.user_id=$2 AND a.deleted_at IS NULL FOR SHARE OF a,c",
        )
        .bind(book)
        .bind(user)
        .fetch_optional(&mut *db)
        .await?
        .is_some(),
        (Reader::Agent(agent), Some(code)) => sqlx::query_scalar::<_, bool>(
            "SELECT coalesce(c.agent_id=$2,false) FROM public.connections c
             JOIN public.services s ON s.id=c.service_id WHERE c.id=$1 AND c.active AND s.code=$3
             AND jsonb_typeof(s.carddav_config)='object' FOR SHARE OF c,s",
        )
        .bind(book)
        .bind(agent)
        .bind(code)
        .fetch_optional(&mut *db)
        .await?
        .ok_or_else(unavailable)?,
        _ => return Err(unavailable()),
    };
    if managed {
        return Ok(());
    }
    require(db, reader, book, keys, write).await
}

async fn require_personal(
    db: &mut PgConnection,
    reader: Reader,
    id: i32,
    targets: &[(&str, String)],
    write: bool,
    native_contacts: bool,
) -> Result<(), ApiError> {
    let (user, agent) = match reader {
        Reader::User(id) => (Some(id), None),
        Reader::Agent(id) => (None, Some(id)),
    };
    let owner: i32 = sqlx::query_scalar(
        "SELECT c.user_id FROM public.connections c
         JOIN public.users u ON u.id=c.user_id AND u.is_active
         WHERE c.id=$1 AND c.active AND (NOT $2 OR EXISTS (
            SELECT FROM public.services s WHERE s.id=c.service_id AND s.code='contact' AND NOT s.can_disable
         )) FOR SHARE OF c,u",
    )
    .bind(id)
    .bind(native_contacts)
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

/// The owner sees where a policy is configured, without loading recipient lists.
pub(crate) async fn shared_mail_folders(
    db: &mut PgConnection,
    id: i32,
) -> Result<std::collections::BTreeSet<String>, sqlx::Error> {
    let rows = sqlx::query_scalar(
        "SELECT r.locator FROM public.connection_resource_shares r
         JOIN public.share_configs s ON s.id=r.share_id
         WHERE r.connection_id=$1 AND r.resource_kind='mail_folder' AND s.deleted_at IS NULL
           AND (s.global_access>0 OR s.group_access>0 OR EXISTS
                (SELECT FROM public.share_grants g WHERE g.share_id=s.id))",
    )
    .bind(id)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().collect())
}

/// Serialize provider hierarchy changes with sharing edits. A competing writer must
/// restart from a fresh LIST, never replay a stale rename on a newly created folder.
pub(crate) async fn lock_mail_tree(db: &mut PgConnection, id: i32) -> Result<(), ApiError> {
    sqlx::query("SELECT id FROM public.connections WHERE id=$1 FOR UPDATE SKIP LOCKED")
        .bind(id)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "Mailbox busy"))?;
    Ok(())
}

/// Preserve policy ids and their effective user, agent and team grants across moves.
/// The provider adapter alone interprets opaque message references and delimiters.
pub(crate) async fn remap_mail_shares(
    db: &mut PgConnection,
    id: i32,
    map: impl Fn(&str, &str) -> Result<Option<String>, ApiError>,
) -> Result<(), ApiError> {
    let rows = sqlx::query_as::<_, (Uuid, String, String)>(
        "SELECT share_id,resource_kind,locator FROM public.connection_resource_shares
         WHERE connection_id=$1 AND resource_kind IN ('mail_folder','mail_message') FOR UPDATE",
    )
    .bind(id)
    .fetch_all(&mut *db)
    .await?;
    let mut removes = Vec::new();
    let mut updates = Vec::new();
    let mut paths = Vec::new();
    for (key, kind, path) in rows {
        match map(&kind, &path)? {
            None => removes.push(key),
            Some(new) if new.len() > 1800 => return Err(invalid("Mail reference too long")),
            Some(new) if new != path => {
                updates.push(key);
                paths.push(new);
            }
            _ => {}
        }
    }
    if !updates.is_empty() {
        sqlx::query(
            "UPDATE public.connection_resource_shares r SET locator=u.path
             FROM unnest($1::uuid[],$2::text[]) AS u(id,path) WHERE r.share_id=u.id",
        )
        .bind(updates)
        .bind(paths)
        .execute(&mut *db)
        .await?;
    }
    if !removes.is_empty() {
        sqlx::query("DELETE FROM public.share_configs WHERE id=ANY($1)")
            .bind(removes)
            .execute(db)
            .await?;
    }
    Ok(())
}
