//! Reconcile the external replica beneath a fenced lease. Only a completely
//! validated snapshot can imply deletion; an incremental response never does.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

mod progress;
use reqwest::{
    Method, StatusCode,
    header::{self, HeaderMap, HeaderValue},
};
use serde::Serialize;
use sqlx::{FromRow, PgConnection, PgPool};
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

use super::{
    event_store::{self as store, Feed, Save},
    ical::{self, Component},
    journal::decrypt,
};
use crate::{
    app::{connection::calendar_oauth, services::calendar as calendar_service},
    bridge::calendar::{
        Provider,
        caldav::{self, Changes},
        transport::{self, Authorization, Request},
    },
    core::{http::ApiError, params::crypto::Encryption},
};

#[derive(FromRow)]
struct Source {
    id: i32,
    connection_id: i32,
    agent_id: Option<i32>,
    user_id: Option<i32>,
    source_kind: String,
    source_revision: i32,
    is_default: bool,
    initialized: bool,
    timezone: String,
    sync_interval_hours: i32,
    url_encrypted: Option<String>,
    source_root_encrypted: Option<String>,
    username_encrypted: Option<String>,
    password_encrypted: Option<String>,
    sync_token_encrypted: Option<String>,
    remote_etag: Option<String>,
    credential_mode: Option<String>,
}

#[derive(Default, Serialize)]
struct Progress {
    #[serde(skip)]
    live: progress::Live,
    http_requests: usize,
    calendar_changed: bool,
    server_reached: bool,
    last_http_status: Option<u16>,
    calendars: usize,
    downloaded: usize,
    download_total: Option<usize>,
    applied: usize,
    apply_total: Option<usize>,
    uploaded: usize,
    upload_total: Option<usize>,
    upload_succeeded: usize,
    conflicts: i64,
    deleted: usize,
    bytes_received: usize,
    bytes_sent: usize,
}

struct Job {
    source: Source,
    lease: Uuid,
    run: Uuid,
}

#[derive(Debug)]
enum SyncError {
    Stale,
    Configuration,
    Credential,
    Provider,
    Document,
    Storage(sqlx::Error),
    Domain(ApiError),
}

impl From<sqlx::Error> for SyncError {
    fn from(value: sqlx::Error) -> Self {
        Self::Storage(value)
    }
}
impl From<ApiError> for SyncError {
    fn from(value: ApiError) -> Self {
        Self::Domain(value)
    }
}

impl SyncError {
    fn category(&self) -> &'static str {
        match self {
            Self::Stale => "StaleSyncError",
            Self::Configuration => "InvalidCalendarConfiguration",
            Self::Credential => "CalendarAuthorizationUnavailable",
            Self::Provider => "CalendarProviderError",
            Self::Document => "InvalidCalendarResource",
            Self::Storage(_) => "CalendarDatabaseError",
            Self::Domain(_) => "CalendarApplyError",
        }
    }
}

async fn claim(pool: &PgPool, id: i32) -> Result<Option<Job>, SyncError> {
    let mut tx = pool.begin().await?;
    let lease = Uuid::new_v4();
    let source=sqlx::query_as::<_,Source>(
        "UPDATE public.calendar_feeds f SET lease_token=$2,lease_expires_at=clock_timestamp()+interval '5 minutes',
            last_checked_at=clock_timestamp(),next_sync_at=clock_timestamp()+make_interval(hours=>f.sync_interval_hours)
         FROM public.connections c LEFT JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         JOIN public.services s ON s.id=c.service_id
         WHERE (a.id IS NOT NULL OR EXISTS (SELECT FROM users WHERE id=c.user_id AND is_active)) AND f.id=$1 AND f.connection_id=c.id AND c.active AND f.deleted_at IS NULL AND f.active
           AND f.source_kind<>'internal'
           AND (f.lease_expires_at IS NULL OR f.lease_expires_at<=clock_timestamp())
           AND (f.next_sync_at IS NULL OR (f.next_sync_at<=clock_timestamp() AND
                COALESCE(f.last_checked_at,f.last_synced_at,'-infinity')+make_interval(hours=>f.sync_interval_hours)<=clock_timestamp()))
         RETURNING f.id,f.connection_id,c.agent_id,c.user_id,f.source_kind,f.source_revision,f.is_default,f.initialized,
                   f.timezone,f.sync_interval_hours,f.url_encrypted,f.source_root_encrypted,f.username_encrypted,
                   f.password_encrypted,f.sync_token_encrypted,f.remote_etag,
                   s.calendar_config#>>'{settings,auth_type}' AS credential_mode",
    ).bind(id).bind(lease).fetch_optional(&mut *tx).await?;
    let Some(source) = source else {
        return Ok(None);
    };
    sqlx::query("UPDATE public.calendar_sync_runs SET state='interrupted',error_category='LeaseExpired',
          finished_at=clock_timestamp(),progress=progress-ARRAY['steps','network_phase','transfer_completed','transfer_total']
          WHERE calendar_id=$1 AND state='running'").bind(id).execute(&mut *tx).await?;
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM public.calendar_sync_runs WHERE calendar_id=$1
        AND state='queued' ORDER BY started_at,id LIMIT 1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let run = existing.unwrap_or_else(Uuid::new_v4);
    sqlx::query("INSERT INTO public.calendar_sync_runs(id,calendar_id,source_revision,stage,state)
         VALUES($1,$2,$3,'connecting','running')
         ON CONFLICT(id) DO UPDATE SET stage='connecting',state='running',source_revision=EXCLUDED.source_revision")
        .bind(run).bind(id).bind(source.source_revision).execute(&mut *tx).await?;
    crate::core::events::Fact::CalendarSyncStarted.commit(tx).await?;
    Ok(Some(Job { source, run, lease }))
}

/// Lock the live account and owner before renewing the lease. A stale
/// worker cannot extend a replacement lease or publish network progress.
async fn renew(db: &mut PgConnection, job: &Job) -> Result<i32, SyncError> {
    let owner = sqlx::query_scalar(
        "WITH owner AS MATERIALIZED (
           SELECT c.id,coalesce(a.user_id,c.user_id) AS manager FROM public.connections c
           LEFT JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
           WHERE c.id=$1 AND c.active AND c.agent_id IS NOT DISTINCT FROM $2
             AND c.user_id IS NOT DISTINCT FROM $3
             AND (EXISTS (SELECT FROM users WHERE id=c.user_id AND is_active FOR SHARE)
               OR EXISTS (SELECT FROM agents WHERE id=a.id AND deleted_at IS NULL FOR SHARE))
           FOR SHARE OF c
         )
         UPDATE public.calendar_feeds f SET lease_expires_at=clock_timestamp()+interval '5 minutes'
         FROM owner WHERE f.id=$4 AND f.connection_id=owner.id AND f.lease_token=$5
           AND f.source_revision=$6 AND f.lease_expires_at>clock_timestamp()
           AND f.active AND f.deleted_at IS NULL RETURNING owner.manager",
    )
    .bind(job.source.connection_id).bind(job.source.agent_id).bind(job.source.user_id)
    .bind(job.source.id).bind(job.lease).bind(job.source.source_revision)
    .fetch_optional(db).await?;
    owner.ok_or(SyncError::Stale)
}

async fn fence(db: &mut PgConnection, job: &Job) -> Result<Feed, SyncError> {
    let owner = renew(db, job).await?;
    Ok(store::feed(db, job.source.id, owner, false, false).await?)
}

fn secret(value: Option<String>, key: &Encryption) -> Result<Option<String>, SyncError> {
    value
        .map(|value| decrypt(value, Some(key)))
        .transpose()
        .map_err(|_| SyncError::Credential)
        .map(|value| value.filter(|s| !s.is_empty()))
}

async fn discover(
    pool: &PgPool,
    job: &Job,
    key: &Encryption,
    provider: &Provider<'_>,
    url: &Url,
    progress: &mut Progress,
) -> Result<Url, SyncError> {
    let root = if job.source.is_default {
        secret(job.source.source_root_encrypted.clone(), key)?
            .map(|value| transport::parse_https(&value))
            .transpose()
            .map_err(|_| SyncError::Configuration)?
            .unwrap_or_else(|| url.clone())
    } else {
        url.clone()
    };
    let calendars = progress
        .observe(pool, job, provider.discover(&root))
        .await?
        .map_err(|_| SyncError::Provider)?;
    progress.server_reached = true;
    progress.calendars = calendars.len();
    let selected = calendars
        .iter()
        .find(|calendar| {
            calendar.href.as_str().trim_end_matches('/') == url.as_str().trim_end_matches('/')
        })
        .or_else(|| {
            if job.source.initialized {
                None
            } else {
                calendars.first()
            }
        })
        .ok_or(SyncError::Provider)?;
    let mut tx = pool.begin().await?;
    let feed = fence(&mut tx, job).await?;
    progress.calendar_changed |=
        feed.writable != selected.writable || (!feed.initialized && feed.label != selected.label);
    sqlx::query(
        "UPDATE public.calendar_feeds SET writable=$2,url_encrypted=$3,
          label=CASE WHEN initialized THEN label ELSE $4 END WHERE id=$1",
    )
    .bind(feed.id)
    .bind(selected.writable)
    .bind(key.encrypt(selected.href.as_str()))
    .bind(selected.label.chars().take(200).collect::<String>())
    .execute(&mut *tx)
    .await?;
    let mut created = Vec::new();
    // The default owns discovery and serializes sibling creation.
    if job.source.is_default {
        let rows: Vec<Option<String>> = sqlx::query_scalar(
            "SELECT url_encrypted FROM public.calendar_feeds
           WHERE connection_id=$1 AND deleted_at IS NULL",
        )
        .bind(job.source.connection_id)
        .fetch_all(&mut *tx)
        .await?;
        let mut known = BTreeSet::new();
        for row in rows {
            if let Some(href) = secret(row, key)? {
                known.insert(ical::digest(href.trim_end_matches('/')));
            }
        }
        for page in calendars.chunks(100) {
            let mut labels = Vec::new();
            let mut hrefs = Vec::new();
            let mut writable = Vec::new();
            for calendar in page {
                let href = calendar.href.as_str();
                if !known.insert(ical::digest(href.trim_end_matches('/'))) {
                    continue;
                }
                labels.push(calendar.label.chars().take(200).collect::<String>());
                hrefs.push(key.encrypt(href));
                writable.push(calendar.writable);
            }
            if labels.is_empty() {
                continue;
            }
            let inserted = sqlx::query(
                "INSERT INTO public.calendar_feeds
                    (connection_id,label,source_kind,source_root_encrypted,url_encrypted,
                     username_encrypted,password_encrypted,timezone,sync_interval_hours,writable,actions_enabled)
                 SELECT $1,s.label,$2,$3,s.href,$4,$5,$6,$7,s.writable,$11
                 FROM unnest($8::text[],$9::text[],$10::boolean[]) s(label,href,writable)",
            )
            .bind(job.source.connection_id).bind(&job.source.source_kind)
            .bind(&job.source.source_root_encrypted).bind(&job.source.username_encrypted)
            .bind(&job.source.password_encrypted).bind(&job.source.timezone)
            .bind(job.source.sync_interval_hours).bind(labels).bind(hrefs).bind(writable)
            .bind(job.source.agent_id.is_some())
            .execute(&mut *tx).await?.rows_affected();
            created.extend(std::iter::repeat_n(crate::core::events::Fact::CalendarCreated, inserted as usize));
            progress.calendar_changed |= inserted > 0;
        }
    }
    if !created.is_empty() {
        wake(&mut tx).await?;
    }
    crate::core::events::commit(tx, created).await?;
    Ok(selected.href.clone())
}

struct Remote {
    href: Url,
    etag: Option<String>,
    document: Component,
}
struct Prepared {
    present: BTreeMap<String, Remote>,
    deleted: BTreeSet<String>,
    token: Option<String>,
    full: bool,
    etag: Option<String>,
}

fn prepare(batch: Changes, zone: chrono_tz::Tz, ical_feed: bool) -> Result<Prepared, SyncError> {
    let mut result = Prepared {
        present: BTreeMap::new(),
        deleted: BTreeSet::new(),
        token: batch.token,
        full: batch.full,
        etag: None,
    };
    for change in batch.changes {
        if change.deleted {
            result.deleted.insert(ical::digest(change.href.as_str()));
            continue;
        }
        let raw = change.content.ok_or(SyncError::Document)?;
        let text = std::str::from_utf8(&raw).map_err(|_| SyncError::Document)?;
        let resources = ical::resources(text, zone).map_err(|_| SyncError::Document)?;
        if !ical_feed && resources.len() != 1 {
            return Err(SyncError::Document);
        }
        if ical_feed {
            result.etag = change.etag.clone();
        }
        for (uid, document) in resources {
            if result
                .present
                .insert(
                    uid,
                    Remote {
                        href: change.href.clone(),
                        etag: change.etag.clone(),
                        document,
                    },
                )
                .is_some()
            {
                return Err(SyncError::Document);
            }
        }
    }
    Ok(result)
}

async fn set_conflict(
    db: &mut PgConnection,
    event: Uuid,
    content: Option<String>,
    etag: Option<&str>,
) -> Result<(), SyncError> {
    sqlx::query("UPDATE public.calendar_events SET conflict=true,remote_content_encrypted=$2,remote_etag=$3 WHERE id=$1")
        .bind(event).bind(content).bind(etag).execute(&mut *db).await?;
    sqlx::query("UPDATE public.calendar_sync_operations SET state='conflict',error_message='RemoteConflictError'
       WHERE event_id=$1 AND state IN ('pending','error')").bind(event).execute(db).await?;
    Ok(())
}

async fn apply_remote(
    db: &mut PgConnection,
    feed: &Feed,
    key: &Encryption,
    remote: Remote,
    previous: Option<&store::Replica>,
    progress: &mut Progress,
    facts: &mut Vec<crate::core::events::Fact>,
) -> Result<(), SyncError> {
    use crate::core::events::Fact;
    let old = previous.map(|row| &row.event);
    let content = remote.document.encode();
    let hash = ical::content_hash(&remote.document);
    let mut saved = None;
    if let Some(previous) = previous {
        let event = &previous.event;
        let pending = event.revision > event.synced_revision;
        let same = event.content_hash == hash
            || ical::content_hash(&store::document(db, event, key).await?) == hash;
        if same && !event.deleted {
            if event.conflict { facts.push(Fact::CalendarSyncConflictResolved); }
            if event.conflict || event.revision != event.synced_revision {
                sqlx::query("UPDATE public.calendar_events SET synced_revision=revision,conflict=false WHERE id=$1")
                    .bind(event.id).execute(&mut *db).await?;
            }
            if pending {
                sqlx::query("UPDATE public.calendar_sync_operations SET state='success',completed_at=clock_timestamp()
                    WHERE event_id=$1 AND revision<=$2 AND state IN ('pending','error')")
                    .bind(event.id).bind(event.revision).execute(&mut *db).await?;
                progress.calendar_changed = true;
            }
            // The provider may replay a page. A changed ETag, a different
            // href or any change to the original wire document still wins.
            if previous.remote_etag == remote.etag && (!feed.remote() || (
                previous.remote_href_hash.as_deref() == Some(ical::digest(remote.href.as_str()).as_str())
                && previous.remote_href_encrypted.as_deref().is_some_and(|value|
                    key.decrypt(value).is_ok_and(|value| value == remote.href.as_str()))
                && event.remote_content_encrypted.as_deref().is_some_and(|value|
                    key.decrypt(value).is_ok_and(|value| value == content))
            )) {
                progress.applied += 1;
                return Ok(());
            }
            saved = Some(event.id);
        } else if pending {
            let unchanged_remote = secret(event.remote_content_encrypted.clone(), key)?
                .and_then(|value| ical::parse(&value).ok())
                .is_some_and(|root| ical::content_hash(&root) == hash);
            if unchanged_remote {
                if previous.remote_etag != remote.etag {
                    sqlx::query("UPDATE public.calendar_events SET remote_etag=$2 WHERE id=$1")
                        .bind(event.id).bind(&remote.etag).execute(&mut *db).await?;
                }
                return Ok(());
            }
            if !event.conflict { facts.push(Fact::CalendarSyncConflictDetected); }
            set_conflict(
                db,
                event.id,
                Some(key.encrypt(&content)),
                remote.etag.as_deref(),
            )
            .await?;
            progress.calendar_changed = true;
            return Ok(());
        }
    }
    let id = if let Some(id) = saved {
        id
    } else {
        let saved = store::save(
            db,
            feed,
            key,
            Save {
                document: &remote.document,
                existing: old,
                contact: old.and_then(|event| event.contact_id),
                process: old.and_then(|event| event.process_definition_id),
                parent: None,
                actor: None,
                local: false,
                scheduled_by_agent: old
                    .is_some_and(|event| event.process_scheduled_by_agent),
            },
        )
        .await?;
        if old.is_some_and(|event| event.conflict) {
            facts.push(Fact::CalendarSyncConflictResolved);
        }
        facts.push(if old.is_some() { Fact::CalendarEventUpdated } else { Fact::CalendarEventCreated });
        progress.calendar_changed = true;
        saved.id
    };
    if feed.remote() {
        sqlx::query(
            "UPDATE public.calendar_events SET remote_href_encrypted=$2,remote_href_hash=$3,
            remote_etag=$4,remote_content_encrypted=$5 WHERE id=$1",
        )
        .bind(id)
        .bind(key.encrypt(remote.href.as_str()))
        .bind(ical::digest(remote.href.as_str()))
        .bind(remote.etag)
        .bind(key.encrypt(&content))
        .execute(&mut *db)
        .await?;
    } else {
        sqlx::query("UPDATE public.calendar_events SET remote_etag=$2 WHERE id=$1")
            .bind(id)
            .bind(remote.etag)
            .execute(&mut *db)
            .await?;
    }
    progress.applied += 1;
    Ok(())
}

async fn apply(
    pool: &PgPool,
    job: &Job,
    key: &Encryption,
    mut batch: Prepared,
    progress: &mut Progress,
) -> Result<(), SyncError> {
    let mut tx = pool.begin().await?;
    let feed = fence(&mut tx, job).await?;
    use crate::core::events::Fact;
    let mut facts = Vec::new();
    let seen: Vec<_> = batch.present.keys().cloned().collect();
    for page in seen.chunks(store::SERIES_PAGE as usize) {
        let previous = store::lock_replicas(&mut tx, feed.id, page).await?;
        for uid in page {
            let remote = batch.present.remove(uid).ok_or(SyncError::Provider)?;
            apply_remote(&mut tx, &feed, key, remote, previous.get(uid), progress, &mut facts).await?;
        }
    }
    let deleted: Vec<_> = batch.deleted.into_iter().collect();
    if batch.full || !deleted.is_empty() {
        // Only a fully validated snapshot, or an explicit provider tombstone,
        // identifies deletions. Hold IDs until their document page is needed.
        let missing: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM public.calendar_events
             WHERE calendar_id=$1 AND deleted_at IS NULL AND
                (($2 AND synced_revision>0 AND NOT(uid=ANY($3))) OR remote_href_hash=ANY($4))
             ORDER BY id FOR UPDATE",
        )
        .bind(feed.id).bind(batch.full).bind(seen).bind(deleted)
        .fetch_all(&mut *tx).await?;
        for page in missing.chunks(store::SERIES_PAGE as usize) {
            for event in store::missing_replicas(&mut tx, feed.id, page).await? {
                if event.revision > event.synced_revision {
                    set_conflict(&mut tx, event.id, None, None).await?;
                    if !event.conflict { facts.push(Fact::CalendarSyncConflictDetected); }
                } else {
                    store::delete(&mut tx, &feed, &event, key, None, false).await?;
                    progress.deleted += 1;
                    facts.push(Fact::CalendarEventDeleted);
                }
                progress.calendar_changed = true;
            }
        }
    }
    sqlx::query(
        "UPDATE public.calendar_feeds SET sync_token_encrypted=$2,
       remote_etag=COALESCE($3,remote_etag),initialized=true WHERE id=$1",
    )
    .bind(feed.id)
    .bind(batch.token.map(|token| key.encrypt(&token)))
    .bind(batch.etag)
    .execute(&mut *tx)
    .await?;
    crate::core::events::commit(tx, facts).await?;
    progress.apply_total = Some(progress.applied);
    Ok(())
}

#[derive(FromRow)]
struct Upload {
    id: Uuid,
    event_id: Uuid,
    revision: i32,
    deleting: bool,
    content_encrypted: String,
    remote_href_encrypted: Option<String>,
    remote_etag: Option<String>,
}

fn etag(response: &transport::Response) -> Option<&str> {
    response
        .headers
        .get(header::ETAG)
        .and_then(|v| v.to_str().ok())
        .filter(|tag| !tag.is_empty() && tag.chars().count() <= 500)
}

/// An acknowledgement only identifies the object. Read the authority's
/// current bytes and tag before settling a local revision, even on HTTP 201.
async fn exchange(
    provider: &Provider<'_>,
    base: &Url,
    href: &Url,
    upload: &Upload,
    content: &str,
) -> Result<(Option<transport::Response>, bool), SyncError> {
    let tag = upload.remote_etag.as_deref();
    let request = if upload.deleting {
        let removed = match tag {
            Some(tag) => provider.remove(href, tag).await,
            None => {
                let Some(remote) = provider
                    .fetch(href)
                    .await
                    .map_err(|_| SyncError::Provider)?
                else {
                    return Ok((None, false));
                };
                let Some(tag) = etag(&remote).filter(|_| equal_content(content, &remote.content))
                else {
                    return Ok((Some(remote), true));
                };
                provider.remove(href, tag).await
            }
        };
        match removed {
            Ok(())
            | Err(caldav::Error::Transport(transport::Error::Http(StatusCode::NOT_FOUND))) => {
                return Ok((None, false));
            }
            Err(error) => Err(error),
        }
    } else {
        provider.put(href, content.as_bytes(), tag).await
    };
    let (target, acknowledged) = match request {
        Ok(written) => (
            provider
                .item(base, written.final_url.as_str())
                .map_err(|_| SyncError::Configuration)?,
            true,
        ),
        Err(caldav::Error::Conflict) => (href.clone(), false),
        Err(_) => return Err(SyncError::Provider),
    };
    let remote = provider
        .fetch(&target)
        .await
        .map_err(|_| SyncError::Provider)?;
    if acknowledged && remote.as_ref().and_then(etag).is_none() {
        return Err(SyncError::Provider);
    }
    let conflict = if upload.deleting {
        remote.is_some()
    } else {
        !remote
            .as_ref()
            .is_some_and(|value| equal_content(content, &value.content))
    };
    Ok((remote, conflict))
}

async fn push(
    pool: &PgPool,
    job: &Job,
    key: &Encryption,
    provider: &Provider<'_>,
    base: &Url,
    progress: &mut Progress,
) -> Result<(), SyncError> {
    let operations: Vec<Uuid>=sqlx::query_scalar("SELECT s.id FROM public.calendar_sync_operations s
         JOIN public.calendar_events e ON e.id=s.event_id AND NOT e.conflict
         WHERE s.calendar_id=$1 AND s.state IN ('pending','error') ORDER BY s.created_at,s.revision,s.id")
        .bind(job.source.id).fetch_all(pool).await?;
    progress.upload_total = Some(operations.len());
    for id in operations {
        let mut tx = pool.begin().await?;
        let feed = fence(&mut tx, job).await?;
        if !feed.writable {
            return Err(SyncError::Configuration);
        }
        let upload: Option<Upload> = sqlx::query_as(
            "SELECT s.id,s.event_id,s.revision,s.deleting,s.content_encrypted,
                e.remote_href_encrypted,e.remote_etag
             FROM public.calendar_sync_operations s JOIN public.calendar_events e ON e.id=s.event_id
             WHERE s.id=$1 AND s.state IN ('pending','error') AND NOT e.conflict FOR UPDATE OF s,e",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(upload) = upload else {
            continue;
        };
        let href = secret(upload.remote_href_encrypted.clone(), key)?.unwrap_or_else(|| {
            format!(
                "{}/{}.ics",
                base.as_str().trim_end_matches('/'),
                upload.event_id
            )
        });
        let href = provider
            .item(base, &href)
            .map_err(|_| SyncError::Configuration)?;
        let content = decrypt(upload.content_encrypted.clone(), Some(key))?;
        sqlx::query("UPDATE public.calendar_sync_operations SET attempts=attempts+1 WHERE id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE public.calendar_sync_runs SET operation_id=$2 WHERE id=$1")
            .bind(job.run)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        let (remote, conflict) = progress
            .observe(
                pool,
                job,
                exchange(provider, base, &href, &upload, &content),
            )
            .await??;
        let mut tx = pool.begin().await?;
        fence(&mut tx, job).await?;
        let active: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.calendar_sync_operations
            WHERE id=$1 AND state IN ('pending','error'))",
        )
        .bind(upload.id)
        .fetch_one(&mut *tx)
        .await?;
        if !active {
            continue;
        }
        let tag = remote.as_ref().and_then(etag);
        let href = if !upload.deleting
            && let Some(response) = &remote
        {
            provider
                .item(base, response.final_url.as_str())
                .map_err(|_| SyncError::Configuration)?
        } else {
            href
        };
        let remote_content = remote
            .as_ref()
            .map(|response| std::str::from_utf8(&response.content).map(|body| key.encrypt(body)))
            .transpose()
            .map_err(|_| SyncError::Document)?;
        sqlx::query("UPDATE public.calendar_events SET remote_href_encrypted=$2,remote_href_hash=$3 WHERE id=$1")
            .bind(upload.event_id).bind(key.encrypt(href.as_str())).bind(ical::digest(href.as_str()))
            .execute(&mut *tx).await?;
        if conflict {
            set_conflict(&mut tx, upload.event_id, remote_content, tag).await?;
        } else {
            sqlx::query(
                "UPDATE public.calendar_events SET synced_revision=GREATEST(synced_revision,$2),
               remote_etag=$3,remote_content_encrypted=$4 WHERE id=$1",
            )
            .bind(upload.event_id)
            .bind(upload.revision)
            .bind(tag)
            .bind(remote_content)
            .execute(&mut *tx)
            .await?;
            sqlx::query("UPDATE public.calendar_sync_operations SET state='success',completed_at=clock_timestamp(),error_message=NULL WHERE id=$1")
                .bind(upload.id).execute(&mut *tx).await?;
            progress.upload_succeeded += 1;
        }
        crate::core::events::Fact::CalendarSyncConflictDetected.commit_if(tx, conflict).await?;
        progress.uploaded += 1;
        progress.calendar_changed = true;
    }
    Ok(())
}

fn equal_content(local: &str, remote: &[u8]) -> bool {
    ical::parse(local)
        .ok()
        .zip(
            std::str::from_utf8(remote)
                .ok()
                .and_then(|text| ical::parse(text).ok()),
        )
        .is_some_and(|(local, remote)| ical::content_hash(&local) == ical::content_hash(&remote))
}

async fn synchronize(
    pool: &PgPool,
    job: &Job,
    key: &Encryption,
    progress: &mut Progress,
) -> Result<(), SyncError> {
    let source = &job.source;
    progress.stage(pool, job, "connecting").await?;
    let url = secret(source.url_encrypted.clone(), key)?.ok_or(SyncError::Configuration)?;
    let mut url = transport::parse_https(&url).map_err(|_| SyncError::Configuration)?;
    // Resolve credentials from the exact live account before emitting any
    // request. The encrypted feed snapshot is only a fallback for roles that
    // do not have a parameter mapping in the Service.
    let (username, password) = {
        let mut connection = pool.acquire().await?;
        let binding = calendar_service::resolve_owner(
            &mut connection,
            source.agent_id,
            source.user_id,
            Some(source.connection_id),
            None,
            false,
        )
        .await
        .map_err(|_| SyncError::Configuration)?;
        if binding.setting("source_kind").unwrap_or("caldav") != source.source_kind {
            return Err(SyncError::Configuration);
        }
        let parameters = binding
            .parameters(&mut connection, &["url", "username", "password"], Some(key))
            .await
            .map_err(|_| SyncError::Credential)?;
        if binding.maps("url") && matches!(source.source_kind.as_str(), "ical" | "caldav") {
            let configured = parameters.get("url").ok_or(SyncError::Configuration)?;
            let configured =
                transport::parse_https(configured).map_err(|_| SyncError::Configuration)?;
            let previous = secret(source.source_root_encrypted.clone(), key)?
                .map(|value| transport::parse_https(&value))
                .transpose()
                .map_err(|_| SyncError::Configuration)?
                .unwrap_or_else(|| url.clone());
            if configured != previous {
                return Err(SyncError::Configuration);
            }
        }
        let resolved = |role, stored| {
            if binding.maps(role) {
                Ok(parameters.get(role).cloned().filter(|v| !v.is_empty()))
            } else {
                secret(stored, key)
            }
        };
        (
            resolved("username", source.username_encrypted.clone())?,
            resolved("password", source.password_encrypted.clone())?,
        )
    };
    let bearer = if source.credential_mode.as_deref() == Some("oauth")
        || matches!(source.source_kind.as_str(), "google" | "microsoft")
    {
        Some(
            calendar_oauth::access_token_for(
                pool,
                source.connection_id,
                source.agent_id,
                source.user_id,
                key,
            )
            .await
            .map_err(|_| SyncError::Credential)?,
        )
    } else {
        None
    };
    let auth = if let Some(bearer) = bearer.as_deref() {
        Authorization::Bearer(bearer)
    } else {
        username
            .as_deref()
            .map_or(Authorization::None, |username| Authorization::Basic {
                username,
                password: password.as_deref(),
            })
    };
    let provider =
        Provider::new(&source.source_kind, auth).map_err(|_| SyncError::Configuration)?;
    let ical_feed = source.source_kind == "ical";
    if !ical_feed {
        progress.stage(pool, job, "discover").await?;
        url = discover(pool, job, key, &provider, &url, progress).await?;
    }
    progress.stage(pool, job, "read").await?;
    let batch = if ical_feed {
        let mut headers = HeaderMap::new();
        if let Some(tag) = source
            .remote_etag
            .as_deref()
            .and_then(|value| HeaderValue::from_str(value).ok())
        {
            headers.insert(header::IF_NONE_MATCH, tag);
        }
        let response = progress
            .observe(
                pool,
                job,
                transport::request(Request {
                    method: Method::GET,
                    url: &url,
                    auth,
                    headers,
                    body: None,
                    accept_status: &[StatusCode::NOT_MODIFIED],
                    allow_redirects: true,
                    icloud: false,
                }),
            )
            .await?
            .map_err(|_| SyncError::Provider)?;
        progress.last_http_status = Some(response.status.as_u16());
        if response.status == StatusCode::NOT_MODIFIED {
            if !source.initialized {
                return Err(SyncError::Document);
            }
            Changes {
                changes: Vec::new(),
                token: None,
                full: false,
            }
        } else {
            let etag = etag(&response).map(str::to_owned);
            Changes {
                changes: vec![caldav::Change {
                    href: url.clone(),
                    etag,
                    content: Some(response.content),
                    deleted: false,
                }],
                token: None,
                full: true,
            }
        }
    } else {
        let token = secret(source.sync_token_encrypted.clone(), key)?;
        match progress
            .observe(pool, job, provider.changes(&url, token.as_deref()))
            .await?
        {
            Err(caldav::Error::InvalidSyncToken) if token.is_some() => {
                progress
                    .observe(pool, job, provider.changes(&url, None))
                    .await?
            }
            result => result,
        }
        .map_err(|_| SyncError::Provider)?
    };
    progress.server_reached = true;
    progress.downloaded = batch
        .changes
        .iter()
        .filter(|change| !change.deleted)
        .count();
    progress.download_total = Some(progress.downloaded);
    let zone = source
        .timezone
        .parse()
        .map_err(|_| SyncError::Configuration)?;
    let batch = tokio::task::spawn_blocking(move || prepare(batch, zone, ical_feed))
        .await
        .map_err(|_| SyncError::Document)??;
    progress.stage(pool, job, "apply").await?;
    apply(pool, job, key, batch, progress).await?;
    progress.stage(pool, job, "push").await?;
    if ical_feed {
        progress.upload_total = Some(0);
    } else {
        push(pool, job, key, &provider, &url, progress).await?;
    }
    let mut tx = pool.begin().await?;
    let feed = fence(&mut tx, job).await?;
    progress.conflicts = sqlx::query_scalar(
        "SELECT count(*) FROM public.calendar_events WHERE calendar_id=$1 AND conflict",
    )
    .bind(feed.id)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("UPDATE public.calendar_feeds SET last_checked_at=clock_timestamp(),last_synced_at=clock_timestamp(),
        last_error=CASE WHEN $2 THEN 'conflict: RemoteConflictError' END,
        sync_requested=EXISTS(SELECT FROM public.calendar_sync_operations WHERE calendar_id=$1 AND state IN ('pending','error')),
        failure_count=0,next_sync_at=clock_timestamp()+make_interval(hours=>sync_interval_hours),lease_token=NULL,lease_expires_at=NULL
        WHERE id=$1").bind(feed.id).bind(progress.conflicts>0).execute(&mut *tx).await?;
    let succeeded = progress.conflicts == 0;
    let finished = sqlx::query("UPDATE public.calendar_sync_runs SET state=$2,stage='complete',finished_at=clock_timestamp(),
        http_status=$3,progress=$4,operation_id=NULL WHERE id=$1 AND state='running'")
        .bind(job.run).bind(if progress.conflicts>0 {"conflict"} else {"success"}).bind(progress.last_http_status.map(i32::from))
        .bind(sqlx::types::Json(progress)).execute(&mut *tx).await?;
    crate::core::events::Fact::CalendarSyncSucceeded.commit_if(tx, succeeded && finished.rows_affected() == 1).await?;
    Ok(())
}

async fn record(
    pool: &PgPool,
    job: &Job,
    error: SyncError,
    progress: &Progress,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let category = error.category();
    let interrupted = matches!(error, SyncError::Stale);
    let stage:Option<String>=sqlx::query_scalar("UPDATE public.calendar_sync_runs SET state=$2,error_category=$3,
           finished_at=clock_timestamp(),progress=$4 WHERE id=$1 AND state='running' RETURNING stage")
        .bind(job.run).bind(if interrupted {"interrupted"} else {"error"}).bind(category).bind(sqlx::types::Json(progress))
        .fetch_optional(&mut *tx).await?;
    if let Some(stage) = &stage
        && !interrupted
    {
        let requested = sqlx::query_scalar::<_, bool>(
            "UPDATE public.calendar_feeds SET last_error=$4,sync_requested=true,failure_count=failure_count+1,
             lease_token=NULL,lease_expires_at=NULL WHERE id=$1 AND lease_token=$2 AND source_revision=$3
             RETURNING next_sync_at IS NULL",
        )
        .bind(job.source.id).bind(job.lease).bind(job.source.source_revision)
        .bind(format!("{stage}: {category}")).fetch_optional(&mut *tx).await?;
        if requested == Some(true) {
            // A manual request arrived while the failed operation held the lease.
            wake(&mut tx).await?;
        }
    }
    crate::core::events::Fact::CalendarSyncFailed.commit_if(tx, !interrupted && stage.is_some()).await?;
    match error {
        SyncError::Storage(cause) => {
            tracing::warn!(calendar=job.source.id,run=%job.run,%cause,"Calendar sync failed")
        }
        SyncError::Domain(cause) => {
            tracing::warn!(calendar=job.source.id,run=%job.run,?cause,"Calendar sync failed")
        }
        _ => tracing::warn!(calendar=job.source.id,run=%job.run,category,"Calendar sync failed"),
    }
    Ok(())
}

async fn run_job(
    pool: &PgPool,
    job: &Job,
    key: &Encryption,
    shutdown: &CancellationToken,
    progress: &mut Progress,
) -> Result<(), SyncError> {
    let task = synchronize(pool, job, key, progress);
    tokio::pin!(task);
    let mut heartbeat = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_secs(60),
        Duration::from_secs(60),
    );
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _=shutdown.cancelled()=>return Err(SyncError::Stale),
            result=&mut task=>return result,
            _=heartbeat.tick()=>{
                let renewed=sqlx::query("WITH candidate AS (
                    SELECT f.id FROM public.calendar_feeds f JOIN public.connections c ON c.id=f.connection_id
                    WHERE f.id=$1 AND f.lease_token=$2 AND f.source_revision=$3
                     AND f.lease_expires_at>clock_timestamp() AND f.active AND f.deleted_at IS NULL
                     AND c.active AND c.agent_id IS NOT DISTINCT FROM $4 AND c.user_id IS NOT DISTINCT FROM $5 FOR UPDATE OF f SKIP LOCKED
                    )
                    UPDATE public.calendar_feeds f SET lease_expires_at=clock_timestamp()+interval '5 minutes'
                    FROM candidate WHERE f.id=candidate.id")
                    .bind(job.source.id).bind(job.lease).bind(job.source.source_revision).bind(job.source.agent_id).bind(job.source.user_id)
                    .execute(pool).await?;
                if renewed.rows_affected()!=1 {
                    // The running future itself may be applying a transaction
                    // that holds the row. Never block its next poll on that row.
                    let still_owned:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.calendar_feeds f
                      JOIN public.connections c ON c.id=f.connection_id
                      WHERE f.id=$1 AND f.lease_token=$2 AND f.source_revision=$3
                        AND f.lease_expires_at>clock_timestamp() AND f.active AND f.deleted_at IS NULL
                        AND c.active AND c.agent_id IS NOT DISTINCT FROM $4 AND c.user_id IS NOT DISTINCT FROM $5)")
                       .bind(job.source.id).bind(job.lease).bind(job.source.source_revision).bind(job.source.agent_id).bind(job.source.user_id)
                       .fetch_one(pool).await?;
                    if !still_owned { return Err(SyncError::Stale); }
                }
            }
        }
    }
}

pub(super) async fn wake(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    crate::core::websocket::notify(db, "calendar.sync_wake", None, serde_json::Value::Null).await
}

pub(crate) async fn authorization_changed(
    db: &mut PgConnection,
    connection: i32,
) -> Result<(), sqlx::Error> {
    let changed = sqlx::query(
        "UPDATE public.calendar_feeds SET source_revision=source_revision+1,lease_token=NULL,
         lease_expires_at=NULL,next_sync_at=NULL,sync_requested=true
         WHERE connection_id=$1 AND deleted_at IS NULL",
    ).bind(connection).execute(&mut *db).await?;
    if changed.rows_affected() != 0 {
        wake(db).await?;
    }
    Ok(())
}

// The database clock defines the earliest possible claim, including a
// previous worker's lease and the configured minimum sync interval.
async fn upcoming(pool: &PgPool) -> Result<Vec<(i32, i64)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT f.id, ceil(extract(epoch FROM greatest(now(), f.lease_expires_at,
            CASE WHEN f.next_sync_at IS NOT NULL THEN greatest(f.next_sync_at,
                 coalesce(f.last_checked_at,f.last_synced_at)+make_interval(hours=>f.sync_interval_hours))
            END)-now())*1000)::bigint AS wait_ms
         FROM public.calendar_feeds f
         JOIN public.connections c ON c.id=f.connection_id AND c.active
         LEFT JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE (a.id IS NOT NULL OR EXISTS (SELECT FROM users WHERE id=c.user_id AND is_active))
           AND f.active AND f.deleted_at IS NULL AND f.source_kind<>'internal'
           AND (f.lease_expires_at IS NULL OR f.lease_expires_at<=now()+interval '5 minutes')
           AND (f.next_sync_at IS NULL OR f.next_sync_at<=now()+interval '5 minutes')
         ORDER BY wait_ms,f.next_sync_at NULLS FIRST,f.id LIMIT 20",
    ).fetch_all(pool).await
}

pub(crate) async fn serve(pool: PgPool, key: Arc<Encryption>, shutdown: CancellationToken) {
    let mut tick = crate::app::signals::CALENDAR_SYNC.clock(Duration::from_secs(30));
    loop {
        tokio::select! { _=shutdown.cancelled()=>break, _=tick.tick()=>() }
        let _permit = tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            permit = crate::core::health::rollout::admitted() => permit,
        };
        let started = tokio::time::Instant::now();
        match upcoming(&pool).await {
            Err(error) => {
                tick.retry();
                tracing::warn!(%error,"Calendar synchronization scan failed");
            }
            Ok(due) => {
                if due.len() == 20 && due.last().is_some_and(|(_, delay)| *delay == 0) {
                    tick.retry();
                }
                for (id, delay) in due {
                    if delay > 0 {
                        tick.after(Duration::from_millis(delay as u64).saturating_sub(started.elapsed()));
                        break;
                    }
                    if shutdown.is_cancelled() {
                        break;
                    }
                    let job = match claim(&pool, id).await {
                        Ok(Some(job)) => job,
                        Ok(None) => continue,
                        Err(error) => {
                            tick.retry();
                            tracing::warn!(
                                calendar = id,
                                category = error.category(),
                                "Calendar sync claim failed"
                            );
                            continue;
                        }
                    };
                    let mut progress = Progress::default();
                    let result = run_job(&pool, &job, &key, &shutdown, &mut progress).await;
                    if let Err(error) = result
                        && let Err(storage) = record(&pool, &job, error, &progress).await
                    {
                        tick.retry();
                        tracing::warn!(calendar=id,run=%job.run,%storage,"Calendar synchronization evidence could not be stored");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "tests/sync/mod.rs"]
mod tests;
