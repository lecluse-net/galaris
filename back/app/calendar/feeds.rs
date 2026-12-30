//! Credential-free calendar projections and idempotent provisioning of the default feed.

use axum::http::StatusCode;
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use sqlx::{FromRow, PgConnection};
use url::{Position, Url};
use uuid::Uuid;

use crate::{
    app::services::{calendar, management_read::is_sealed_connection_value},
    bridge::calendar::transport::parse_https,
    core::{events::Fact, http::ApiError, params::crypto::Encryption},
};

#[derive(FromRow)]
pub(super) struct Feed {
    pub(super) id: i32,
    connection_id: i32,
    agent_id: Option<i32>,
    label: String,
    service_code: String,
    service_label: String,
    owner_label: Option<String>,
    source_kind: String,
    timezone: String,
    is_default: bool,
    active: bool,
    writable: bool,
    initialized: bool,
    actions_enabled: bool,
    url_encrypted: Option<String>,
    username_configured: bool,
    password_configured: bool,
    last_synced_at: Option<DateTime<Utc>>,
    last_checked_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
    sync_interval_hours: i32,
    next_sync_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
pub(super) struct View {
    id: i32,
    resource_uri: String,
    connection_id: i32,
    agent_id: Option<i32>,
    label: String,
    service_code: String,
    service_label: String,
    owner_label: Option<String>,
    source_kind: String,
    timezone: String,
    is_default: bool,
    active: bool,
    writable: bool,
    initialized: bool,
    actions_enabled: bool,
    origin: String,
    url_configured: bool,
    username_configured: bool,
    password_configured: bool,
    last_synced_at: Option<DateTime<Utc>>,
    last_checked_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
    sync_interval_hours: i32,
    next_sync_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: Option<DateTime<Utc>>,
}

impl Feed {
    pub(super) fn project(
        self,
        encryption: Option<&Encryption>,
        include_service: bool,
    ) -> Result<View, ApiError> {
        let mut origin = String::new();
        if let Some(raw) = &self.url_encrypted {
            let plaintext = if is_sealed_connection_value(raw) {
                encryption
                    .ok_or_else(ApiError::internal)?
                    .decrypt(raw)
                    .map_err(|_| ApiError::internal())?
            } else {
                raw.clone()
            };
            if let Ok(url) = Url::parse(&plaintext) {
                // Never put userinfo, path, query or fragment into the public projection.
                origin = url[Position::BeforeHost..Position::AfterPort].to_owned();
            }
        }
        let interval = TimeDelta::hours(i64::from(self.sync_interval_hours));
        let anchor = self.last_checked_at.or(self.last_synced_at);
        Ok(View {
            id: self.id,
            resource_uri: format!("galaris://calendar/{}", self.id),
            connection_id: self.connection_id,
            agent_id: self.agent_id,
            label: self.label,
            service_code: if include_service {
                self.service_code
            } else {
                String::new()
            },
            service_label: if include_service {
                self.service_label
            } else {
                String::new()
            },
            owner_label: self.owner_label,
            is_default: self.is_default && self.source_kind == "internal",
            source_kind: self.source_kind,
            timezone: self.timezone,
            active: self.active,
            writable: self.writable,
            initialized: self.initialized,
            actions_enabled: self.agent_id.is_some() && self.actions_enabled,
            origin,
            url_configured: self.url_encrypted.is_some_and(|url| !url.is_empty()),
            username_configured: self.username_configured,
            password_configured: self.password_configured,
            last_synced_at: self.last_synced_at,
            last_checked_at: self.last_checked_at,
            last_error: self.last_error,
            sync_interval_hours: self.sync_interval_hours,
            next_sync_at: self.next_sync_at.map(|next| {
                anchor
                    .and_then(|anchor| anchor.checked_add_signed(interval))
                    .map_or(next, |scheduled| next.max(scheduled))
            }),
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

/// Service admission already pinned the primary account. The Calendar
/// connection's management scope can include other agents' provider feeds.
pub(super) async fn delegated_connections(
    db: &mut PgConnection,
    connection: i32,
    agent: i32,
    delegated: Option<&[i32]>,
) -> Result<Vec<i32>, sqlx::Error> {
    sqlx::query_scalar("SELECT c.id FROM public.connections c
        JOIN public.agents a ON c.agent_id=a.id AND a.deleted_at IS NULL
        JOIN public.services s ON s.id=c.service_id
        WHERE c.active AND (s.code='calendar' AND NOT s.can_disable OR jsonb_typeof(s.calendar_config)='object')
        AND (c.id=$1 OR c.agent_id<>$2 AND ($3::integer[] IS NULL OR c.agent_id=ANY($3)))
        ORDER BY c.id FOR SHARE OF c,a,s")
        .bind(connection).bind(agent).bind(delegated)
        .fetch_all(db).await
}

/// The caller already holds shared locks on the authorized connections.
/// Concurrent native readers must not upgrade those locks. The unique
/// live default per connection arbitrates creation in connection order.
pub(super) async fn ensure_delegated(
    db: &mut PgConnection,
    ids: &[i32],
    service: i32,
    native: bool,
    key: &Encryption,
) -> Result<(), ApiError> {
    if native {
        sqlx::query(
            "INSERT INTO public.calendar_feeds
                (connection_id,label,source_kind,is_default,writable,initialized,sync_requested,actions_enabled)
             SELECT c.id,'Personal agenda','internal',true,true,true,false,true
             FROM public.connections c
             JOIN public.agents a ON c.agent_id=a.id AND a.deleted_at IS NULL
             WHERE c.id=ANY($1) AND c.service_id=$2 AND c.active AND NOT EXISTS (
                 SELECT FROM public.calendar_feeds f WHERE f.connection_id=c.id AND f.deleted_at IS NULL)
             ORDER BY c.id
             ON CONFLICT (connection_id) WHERE is_default AND deleted_at IS NULL DO NOTHING",
        ).bind(ids).bind(service).execute(db).await?;
    } else {
        let missing: Vec<i32> = sqlx::query_scalar(
            "SELECT c.id FROM public.connections c
             WHERE c.id=ANY($1) AND c.service_id=$2 AND c.active AND NOT EXISTS
               (SELECT FROM public.calendar_feeds f WHERE f.connection_id=c.id AND f.deleted_at IS NULL)
             ORDER BY c.id FOR UPDATE OF c NOWAIT",
        ).bind(ids).bind(service).fetch_all(&mut *db).await?;
        for id in missing {
            let held = lock_account(db, id, 0, true).await?
                .ok_or_else(|| super::router::missing("Calendar connection not found"))?;
            ensure(db, id, &held, Some(key)).await?;
        }
    }
    Ok(())
}

pub(super) async fn list(
    db: &mut PgConnection,
    user: i32,
    global: bool,
    connection: Option<i32>,
    agent: Option<i32>,
    id: Option<i32>,
) -> Result<Vec<Feed>, sqlx::Error> {
    scoped(db, user, global, connection, agent, id, None).await
}

const FEED_SELECT: &str =
        "SELECT f.id, f.connection_id, c.agent_id, f.label, s.code AS service_code,
                s.label AS service_label, f.owner_label, f.source_kind, f.timezone,
                f.is_default, f.active, f.writable, f.initialized, f.actions_enabled, f.url_encrypted,
                COALESCE(f.username_encrypted <> '', false) AS username_configured,
                COALESCE(f.password_encrypted <> '', false) AS password_configured,
                f.last_synced_at, f.last_checked_at, f.last_error, f.sync_interval_hours, f.next_sync_at,
                f.created_at, f.updated_at
         FROM public.calendar_feeds f JOIN public.connections c ON c.id=f.connection_id
         JOIN public.services s ON s.id=c.service_id";

pub(super) async fn scoped(
    db: &mut PgConnection,
    user: i32,
    global: bool,
    connection: Option<i32>,
    agent: Option<i32>,
    id: Option<i32>,
    delegated: Option<&[i32]>,
) -> Result<Vec<Feed>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{FEED_SELECT}
         LEFT JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE f.deleted_at IS NULL AND ((a.id IS NOT NULL AND (a.user_id=$1 OR $2)) OR c.user_id=$1)
           AND ($3::integer IS NULL OR c.id=$3)
           AND ($4::integer IS NULL OR a.id=$4)
           AND ($5::integer IS NULL OR f.id=$5)
           AND ($6::integer[] IS NULL OR (c.active AND c.id=ANY($6)))
         ORDER BY f.label, f.id",
    )))
    .bind(user).bind(global).bind(connection).bind(agent).bind(id).bind(delegated)
    .fetch_all(db).await
}

fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    Ok(Some(Option::deserialize(d)?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Changes {
    pub(super) label: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub(super) owner_label: Option<Option<String>>,
    active: Option<bool>,
    actions_enabled: Option<bool>,
}

/// Serialize feed changes with provisioning and scheduling. Unchanged settings
/// do not replace trigger snapshots or emit a change notification.
pub(super) async fn update(
    db: &mut PgConnection,
    id: i32,
    user: i32,
    global: bool,
    data: Changes,
    key: Option<&Encryption>,
) -> Result<Vec<Fact>, ApiError> {
    let before = super::event_store::feed(db, id, user, global, true).await?;
    if !before.connection_active {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Calendar connection is inactive"));
    }
    if data.active == Some(false) && before.personal_default() {
        return Err(super::router::invalid("The default personal agenda cannot be disabled"));
    }
    if before.agent_id.is_none() && data.actions_enabled == Some(true) {
        return Err(invalid("Calendar actions require an agent"));
    }
    let mut facts = Vec::new();
    if let Some(active) = data.active && active != before.active {
        facts.push(if active { Fact::CalendarEnabled } else { Fact::CalendarDisabled });
    }
    if facts.is_empty()
        && data.label.as_ref().is_none_or(|label| label == &before.label)
        && data.owner_label.as_ref().is_none_or(|owner| owner == &before.owner_label)
        && data.actions_enabled.is_none_or(|enabled| enabled == before.configured_actions)
    {
        return Ok(facts);
    }
    facts.push(Fact::CalendarUpdated);
    sqlx::query(
        "UPDATE public.calendar_feeds SET label=COALESCE($2,label),
             owner_label=CASE WHEN $3 THEN $4 ELSE owner_label END, active=COALESCE($5,active),
             actions_enabled=COALESCE($6,actions_enabled),updated_at=clock_timestamp(),updated_by=$7
         WHERE id=$1",
    )
    .bind(id).bind(data.label).bind(data.owner_label.is_some()).bind(data.owner_label.flatten())
    .bind(data.active).bind(data.actions_enabled).bind(user).execute(&mut *db).await?;
    if data.active == Some(true) && !before.active {
        super::dispatch::wake(db).await?;
        if before.source_kind != "internal" {
            super::sync::wake(db).await?;
        }
    }
    if data.actions_enabled.is_some() {
        let feed = super::event_store::feed(db, id, user, global, false).await?;
        super::event_store::replan_feed(db, &feed, key.ok_or_else(ApiError::internal)?).await?;
    }
    Ok(facts)
}

pub(super) async fn delete(db: &mut PgConnection, id: i32, user: i32) -> Result<(), ApiError> {
    sqlx::query(
        "UPDATE public.calendar_feeds SET deleted_at=clock_timestamp(),deleted_by=$2,
          lease_token=NULL,lease_expires_at=NULL WHERE id=$1",
    )
    .bind(id).bind(user).execute(&mut *db).await?;
    crate::app::connection::resources::forget_calendar(db, id, None).await?;
    Ok(())
}

pub(super) async fn request_sync(
    db: &mut PgConnection,
    feed: &super::event_store::Feed,
) -> Result<Option<Uuid>, sqlx::Error> {
    let run = sqlx::query_scalar(
        "WITH pending AS (
            SELECT id FROM public.calendar_sync_runs
            WHERE calendar_id=$1 AND state IN ('queued','running') ORDER BY started_at DESC LIMIT 1
         ), queued AS (
            INSERT INTO public.calendar_sync_runs(id,calendar_id,source_revision,stage,state)
            SELECT gen_random_uuid(),id,source_revision,'queued','queued' FROM public.calendar_feeds
            WHERE id=$1 AND source_kind<>'internal' AND NOT EXISTS (SELECT FROM pending)
            RETURNING id
         ) SELECT id FROM pending UNION ALL SELECT id FROM queued",
    )
    .bind(feed.id).fetch_optional(&mut *db).await?;
    sqlx::query(
        "UPDATE public.calendar_feeds SET sync_requested=true,next_sync_at=NULL
         WHERE id=$1 AND (NOT sync_requested OR next_sync_at IS NOT NULL)",
    ).bind(feed.id).execute(&mut *db).await?;
    if run.is_some() {
        super::sync::wake(db).await?;
    }
    Ok(run)
}

#[derive(FromRow)]
pub(super) struct Account {
    pub(super) agent_id: Option<i32>,
    user_id: Option<i32>,
    pub(super) service_label: String,
    pub(super) native: bool,
    pub(super) external: bool,
    pub(super) active: bool,
}

pub(super) async fn lock_account(
    db: &mut PgConnection,
    id: i32,
    user: i32,
    global: bool,
) -> Result<Option<Account>, sqlx::Error> {
    sqlx::query_as(
        "SELECT c.user_id, c.agent_id, c.active, s.label AS service_label, (s.code='calendar') AS native,
                (s.calendar_config IS NOT NULL AND s.calendar_config <> 'null'::jsonb) AS external
         FROM public.connections c LEFT JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         JOIN public.services s ON s.id=c.service_id WHERE c.id=$1 AND (c.user_id=$2 OR EXISTS (
             SELECT 1 FROM agents owner WHERE owner.id=a.id AND (owner.user_id=$2 OR $3) AND owner.deleted_at IS NULL FOR SHARE))
         FOR UPDATE OF c",
    )
    .bind(id)
    .bind(user)
    .bind(global)
    .fetch_optional(db)
    .await
}

fn invalid(detail: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, detail)
}

pub(super) fn provider_root(kind: &str) -> Option<&'static str> {
    match kind {
        "google" => Some("https://www.googleapis.com/calendar/v3/users/me/calendarList"),
        "microsoft" => Some("https://graph.microsoft.com/v1.0/me/calendars"),
        "icloud" => Some("https://caldav.icloud.com/"),
        _ => None,
    }
}

fn provider_error(error: calendar::CalendarConnectionError) -> ApiError {
    match error {
        calendar::CalendarConnectionError::Database(cause) => cause.into(),
        calendar::CalendarConnectionError::InvalidSecret => ApiError::internal(),
        other => invalid(other.to_string()),
    }
}

/// Caller holds the connection row lock so GETs and configuration writes cannot
/// create competing defaults. Provisioning never contacts a remote provider.
async fn insert_default(
    db: &mut PgConnection,
    connection: i32,
    actions: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.calendar_feeds
            (connection_id,label,source_kind,is_default,writable,initialized,sync_requested,actions_enabled)
         VALUES ($1,'Personal agenda','internal',true,true,true,false,$2)",
    )
    .bind(connection).bind(actions).execute(db).await?;
    Ok(())
}

async fn personal_feeds(
    db: &mut PgConnection,
    user: i32,
    native: i32,
) -> Result<Vec<Feed>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{FEED_SELECT}
         WHERE f.deleted_at IS NULL AND c.active AND c.user_id=$1
           AND (c.id=$2 OR jsonb_typeof(s.calendar_config)='object')
         ORDER BY (c.id=$2 AND f.is_default) DESC, f.label, f.id"
    )))
    .bind(user)
    .bind(native)
    .fetch_all(db)
    .await
}

/// The connection facade serializes first opens. Connected calendars may
/// already exist before the user's built-in calendar is provisioned.
pub(super) async fn personal(
    db: &mut PgConnection,
    user: i32,
) -> Result<(Vec<Feed>, bool), sqlx::Error> {
    let (connection, changed) =
        crate::app::connection::ensure_personal(db, user, "calendar").await?;
    let mut feeds = personal_feeds(db, user, connection).await?;
    if !feeds.iter().any(|feed| feed.connection_id == connection && feed.is_default) {
        insert_default(db, connection, false).await?;
        feeds = personal_feeds(db, user, connection).await?;
    }
    Ok((feeds, changed))
}

pub(super) async fn ensure(
    db: &mut PgConnection,
    connection: i32,
    account: &Account,
    encryption: Option<&Encryption>,
) -> Result<(), ApiError> {
    let has_feed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.calendar_feeds
                       WHERE connection_id=$1 AND deleted_at IS NULL)",
    )
    .bind(connection)
    .fetch_one(&mut *db)
    .await?;
    if has_feed {
        return Ok(());
    }
    if account.native {
        return insert_default(db, connection, account.agent_id.is_some()).await.map_err(Into::into);
    }
    if !account.external {
        return Err(invalid("Connection is not a Calendar connection"));
    }
    // An inactive account still exposes its existing feeds, but does not
    // admit credential resolution or queue new work.
    if !account.active {
        return Ok(());
    }
    let binding = calendar::resolve_owner(
        db,
        account.agent_id,
        account.user_id,
        Some(connection),
        None,
        false,
    )
    .await
    .map_err(provider_error)?;
    let kind = binding.setting("source_kind").unwrap_or("caldav");
    let credentials = binding
        .parameters(
            db,
            &[
                "url",
                "label",
                "owner_label",
                "username",
                "password",
                "sync_interval_hours",
            ],
            encryption,
        )
        .await
        .map_err(provider_error)?;
    let root = match provider_root(kind) {
        Some(root) => root,
        None if matches!(kind, "ical" | "caldav") => {
            let Some(url) = credentials.get("url") else {
                return if binding.maps("url") {
                    Err(invalid("Invalid Calendar connection parameters"))
                } else {
                    Ok(())
                };
            };
            url
        }
        _ => return Err(invalid("Unknown calendar source kind")),
    };
    let root = parse_https(root).map_err(|_| invalid("Invalid Calendar connection parameters"))?;
    let timezone = binding.setting("timezone").unwrap_or("Europe/Paris");
    // Provisioning historically accepts aliases from the current database.
    // This check runs only on first creation of an external feed.
    let known: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT FROM pg_timezone_names WHERE name=$1)")
            .bind(timezone)
            .fetch_one(&mut *db)
            .await?;
    if !known || timezone.chars().count() > 80 {
        return Err(invalid("Unknown IANA timezone"));
    }
    let interval: i32 = credentials.get("sync_interval_hours")
        .map_or("2", String::as_str).trim().parse().ok()
        .filter(|value| (1..=8760).contains(value))
        .ok_or_else(|| invalid("Calendar synchronization interval must be a whole number of hours between 1 and 8760"))?;
    let get_label = |key| {
        credentials
            .get(key)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
    };
    let label = get_label("label").unwrap_or(&account.service_label);
    let owner = get_label("owner_label");
    if label.chars().count() > 200 || owner.is_some_and(|s| s.chars().count() > 200) {
        return Err(invalid("Invalid Calendar label length"));
    }
    let encryption = encryption.ok_or_else(ApiError::internal)?;
    let secret = |key| {
        credentials
            .get(key)
            .filter(|value| !value.is_empty())
            .map(|value| encryption.encrypt(value))
    };
    sqlx::query(
        "INSERT INTO public.calendar_feeds
          (connection_id,label,owner_label,source_kind,timezone,is_default,url_encrypted,
           source_root_encrypted,username_encrypted,password_encrypted,sync_interval_hours,actions_enabled)
         VALUES ($1,$2,$3,$4,$5,true,$6,$6,$7,$8,$9,$10)",
    )
    .bind(connection)
    .bind(label)
    .bind(owner)
    .bind(kind)
    .bind(timezone)
    .bind(encryption.encrypt(root.as_str()))
    .bind(secret("username"))
    .bind(secret("password"))
    .bind(interval)
    .bind(account.agent_id.is_some())
    .execute(&mut *db)
    .await?;
    super::sync::wake(db).await?;
    Ok(())
}
