//! Governed retirement of private Memory sealed to a Contact.

use chrono::{DateTime, Utc};
use sqlx::{Acquire, PgConnection, Postgres, Transaction};
use std::{collections::BTreeSet, error::Error, fmt, ops::AsyncFnOnce};
use uuid::Uuid;

use crate::core::{authorize, user::Actor};

use super::{
    legacy_cleanup::{canonical_ref, enqueue},
    managed_cleanup,
    projection::digest,
};

pub(super) async fn retention_preview(
    db: &mut PgConnection,
    days: i32,
) -> Result<serde_json::Value, sqlx::Error> {
    // Both counters use the same snapshot. Expiry takes precedence over
    // inactivity, and zero days disables only the inactivity criterion.
    let now = Utc::now();
    let cutoff = (days > 0).then(|| now - chrono::Duration::days(i64::from(days)));
    let (expired, inactive, oldest) = sqlx::query_as::<_, (i64, i64, Option<DateTime<Utc>>)>(
        "SELECT count(*) FILTER (WHERE valid_until <= $1),
                count(*) FILTER (WHERE valid_until IS NULL OR valid_until > $1),
                min(activity_at)
         FROM public.memory_items
         WHERE deleted_at IS NULL AND node_kind = 'memory' AND NOT source_managed
           AND (valid_until <= $1 OR activity_at <= $2)",
    )
    .bind(now)
    .bind(cutoff)
    .fetch_one(db)
    .await?;
    Ok(serde_json::json!({
        "days": days,
        "inactivity_enabled": days > 0,
        "inactive_count": inactive,
        "expired_count": expired,
        "total_candidates": expired + inactive,
        "oldest_activity_at": oldest,
    }))
}

#[derive(Debug)]
pub(crate) enum ContactForgetError {
    Forbidden,
    NotFound,
    Conflict,
    UnsupportedStorage,
    Database(sqlx::Error),
    Rollback {
        operation: Box<ContactForgetError>,
        rollback: sqlx::Error,
    },
}

impl fmt::Display for ContactForgetError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Forbidden => {
                out.write_str("Contact forgetting requires CONTACT_EDIT and MEMORY_EDIT")
            }
            Self::NotFound => out.write_str("Contact not found in the current agent scope"),
            Self::Conflict => out.write_str(
                "A Contact seal points outside its private, independently forgettable Memory scope",
            ),
            Self::UnsupportedStorage => {
                out.write_str("A linked resource requires the canonical external storage cleanup")
            }
            Self::Database(error) => fmt::Display::fmt(error, out),
            Self::Rollback { operation, .. } => write!(
                out,
                "Could not roll back Contact forgetting after {operation}"
            ),
        }
    }
}

impl Error for ContactForgetError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Database(error) => Some(error),
            Self::Rollback { rollback, .. } => Some(rollback),
            _ => None,
        }
    }
}

impl From<sqlx::Error> for ContactForgetError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

#[derive(Debug)]
pub(crate) struct ContactForgetOutcome<T> {
    pub(crate) forgotten_memories: usize,
    pub(crate) resources_deleted: i64,
    pub(crate) legacy_cleanup_jobs: Vec<Uuid>,
    pub(crate) managed_cleanup_jobs: Vec<Uuid>,
    pub(crate) cleared: T,
}

/// Run the Memory effects and the source owner's reference cleanup under one
/// savepoint. The caller owns the outer transaction. The callback is only for
/// PostgreSQL writes on this connection, not external effects. A repeat after
/// a committed forget returns NotFound without calling the callback again.
pub(crate) async fn forget_contact_memories<T>(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    contact: Uuid,
    clear: impl AsyncFnOnce(&mut PgConnection, i32, Uuid) -> Result<T, sqlx::Error>,
) -> Result<ContactForgetOutcome<T>, ContactForgetError> {
    let mut scoped = tx.begin().await?;
    match forget(&mut scoped, actor, contact, clear).await {
        Ok(result) => {
            scoped.commit().await?;
            Ok(result)
        }
        Err(operation) => match scoped.rollback().await {
            Ok(()) => Err(operation),
            Err(rollback) => Err(ContactForgetError::Rollback {
                operation: Box::new(operation),
                rollback,
            }),
        },
    }
}

async fn forget<T>(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    contact: Uuid,
    clear: impl AsyncFnOnce(&mut PgConnection, i32, Uuid) -> Result<T, sqlx::Error>,
) -> Result<ContactForgetOutcome<T>, ContactForgetError> {
    let user = actor.user.id;
    let grants = authorize::lock_granted_codes_in(
        tx, user, actor.role_id, &["CONTACT_EDIT", "MEMORY_EDIT", "AGENT_MANAGE_ALL"],
    )
    .await?;
    if !grants.contains("CONTACT_EDIT") || !grants.contains("MEMORY_EDIT") {
        return Err(ContactForgetError::Forbidden);
    }
    let global = grants.contains("AGENT_MANAGE_ALL");
    let agent = sqlx::query_scalar::<_, i32>(
        "SELECT a.id FROM public.agents a JOIN public.memory_items contact
           ON contact.owner_agent_id=a.id
         WHERE contact.id=$1 AND contact.deleted_at IS NULL AND contact.source_managed
           AND contact.managed_source_kind='messenger_contact' AND a.deleted_at IS NULL
           AND (a.user_id=$2 OR $3) FOR SHARE OF a",
    )
    .bind(contact)
    .bind(user)
    .bind(global)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ContactForgetError::NotFound)?;

    // Same transaction lock as Contact create/update/merge. Lock the actual
    // Contact and scopes too: their FK key-share locks serialize new seals.
    sqlx::query("SELECT pg_advisory_xact_lock(38172,$1)")
        .bind(agent)
        .execute(&mut **tx)
        .await?;
    let contact_hash = sqlx::query_scalar::<_, String>(
        "SELECT content_hash FROM public.memory_items WHERE id=$1 AND owner_agent_id=$2
           AND deleted_at IS NULL AND source_managed AND managed_source_kind='messenger_contact'
         FOR UPDATE",
    )
    .bind(contact)
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ContactForgetError::NotFound)?;
    let sealed = lock_sealed(&mut **tx, agent, contact).await?;
    let ids: Vec<_> = sealed.iter().map(|(item, _)| *item).collect();
    let (resources_deleted, files) =
        inventory_storage(&mut **tx, contact, &ids, Projection::Contact).await?;

    let cleared = clear(&mut **tx, agent, contact).await?;
    let hashes: Vec<_> = sealed.iter().map(|(_, hash)| hash.as_str()).collect();
    if !ids.is_empty() {
        retain_forget_receipts(&mut **tx, agent, Some(contact), &ids, &hashes).await?;
        scrub_private_memory(&mut **tx, Erasure::Retention(Some(user)), &ids).await?;
    }
    scrub_candidates(&mut **tx, &[contact], &[&contact_hash], "retention").await?;
    delete_index_jobs(&mut **tx, &[contact]).await?;
    sqlx::query("DELETE FROM public.memory_graph_positions WHERE node_key=$1")
        .bind(contact)
        .execute(&mut **tx)
        .await?;
    // The Contact projection has no independent lifetime. Its FK-owned
    // identities, memberships, revision copies and graph links disappear.
    let removed = sqlx::query("DELETE FROM public.memory_items WHERE id=$1")
        .bind(contact)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    if removed != 1 {
        return Err(ContactForgetError::Conflict);
    }
    let legacy_cleanup_jobs = enqueue(&mut **tx, &files.legacy).await?;
    let managed_cleanup_jobs = managed_cleanup::enqueue(&mut **tx, &files.managed).await?;
    super::realtime::invalidate_agent(&mut **tx, agent).await?;

    Ok(ContactForgetOutcome {
        forgotten_memories: ids.len(),
        resources_deleted,
        legacy_cleanup_jobs,
        managed_cleanup_jobs,
        cleared,
    })
}

async fn lock_sealed(
    db: &mut PgConnection,
    agent: i32,
    contact: Uuid,
) -> Result<Vec<(Uuid, String)>, ContactForgetError> {
    let scopes: Vec<(Uuid, i32)> = sqlx::query_as(
        "SELECT id,owner_agent_id FROM public.memory_topic_contact_scopes
         WHERE contact_item_id=$1 ORDER BY id FOR UPDATE",
    )
    .bind(contact)
    .fetch_all(&mut *db)
    .await?;
    let direct: Vec<(Uuid, i32)> = sqlx::query_as(
        "SELECT item_id,owner_agent_id FROM public.memory_contact_items
         WHERE contact_item_id=$1 ORDER BY item_id FOR UPDATE",
    )
    .bind(contact)
    .fetch_all(&mut *db)
    .await?;
    if scopes
        .iter()
        .chain(&direct)
        .any(|(_, owner)| *owner != agent)
    {
        return Err(ContactForgetError::Conflict);
    }
    let scopes: Vec<_> = scopes.into_iter().map(|(id, _)| id).collect();
    let mut ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT item_id FROM public.memory_topic_contact_items WHERE scope_id=ANY($1)
         ORDER BY item_id,id FOR UPDATE",
    )
    .bind(&scopes)
    .fetch_all(&mut *db)
    .await?;
    ids.extend(direct.into_iter().map(|(id, _)| id));
    ids.sort_unstable();
    ids.dedup();
    if ids.contains(&contact) {
        return Err(ContactForgetError::Conflict);
    }

    // Lock the entire active set in one order before inspecting backing data
    // or touching any of its dependents. Legacy dead seals are only detached.
    let rows: Vec<(Uuid, String, bool)> = sqlx::query_as(
        "SELECT id,content_hash,coalesce(owner_agent_id=$2 AND node_kind='memory'
           AND NOT source_managed AND NOT deletion_protected,false)
         FROM public.memory_items WHERE id=ANY($1) AND deleted_at IS NULL ORDER BY id FOR UPDATE",
    )
    .bind(&ids)
    .bind(agent)
    .fetch_all(&mut *db)
    .await?;
    if rows.iter().any(|(_, _, eligible)| !eligible) {
        return Err(ContactForgetError::Conflict);
    }
    let ids: Vec<_> = rows.iter().map(|(id, _, _)| *id).collect();
    // A cross-contact legacy seal violates the canonical single-owner rule.
    // Never "resolve" corrupted memberships by dropping another Contact's note.
    let foreign: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.memory_contact_items
                   WHERE item_id=ANY($1) AND (contact_item_id<>$2 OR owner_agent_id<>$3))
             OR EXISTS(SELECT FROM public.memory_topic_contact_items item
                   JOIN public.memory_topic_contact_scopes scope ON scope.id=item.scope_id
                   WHERE item.item_id=ANY($1) AND (scope.contact_item_id<>$2 OR scope.owner_agent_id<>$3))",
    )
    .bind(&ids)
    .bind(contact)
    .bind(agent)
    .fetch_one(db)
    .await?;
    if foreign {
        return Err(ContactForgetError::Conflict);
    }

    Ok(rows.into_iter().map(|(id, hash, _)| (id, hash)).collect())
}

pub(super) enum Projection {
    Contact,
    Topic,
    PrivateHtml,
    Personal,
    Resource,
}

pub(super) async fn inventory_storage(
    db: &mut PgConnection,
    projection: Uuid,
    ids: &[Uuid],
    kind: Projection,
) -> Result<(i64, managed_cleanup::Files), ContactForgetError> {
    let supported: bool = sqlx::query_scalar(include_str!("forgetting/storage.sql"))
        .bind(projection)
        .bind(ids)
        .bind(matches!(kind, Projection::Personal))
        .bind(matches!(kind, Projection::Resource))
        .fetch_one(&mut *db)
        .await?;
    if !supported {
        return Err(ContactForgetError::UnsupportedStorage);
    }
    // Revision and current content may share the same locator. Count once
    // inside each forgotten Memory as in the Python resource contract.
    let protected = if matches!(kind, Projection::Personal)
        && sqlx::query_scalar::<_, bool>(
            "SELECT to_regclass('galaris_migration.memory_document_split_rows') IS NOT NULL",
        )
        .fetch_one(&mut *db)
        .await?
    {
        "WHERE NOT EXISTS (SELECT FROM galaris_migration.memory_document_split_rows a
            WHERE a.snapshot->>'provider_code'='native'
            AND a.snapshot->>'resource_id'=inline.resource_id)"
    } else {
        ""
    };
    let inline = sqlx::query_scalar(&format!(
        "SELECT count(*) FROM (
            SELECT id,resource_id FROM public.memory_items
                WHERE (id=$2 OR id=ANY($1)) AND resource_id<>'' AND content IS NOT NULL
            UNION
            SELECT item_id,resource_id FROM public.memory_revisions
                WHERE (item_id=$2 OR item_id=ANY($1)) AND resource_id<>'' AND content IS NOT NULL
         ) inline {protected}"
    ))
    .bind(ids)
    .bind(projection)
    .fetch_one(&mut *db)
    .await?;
    // Contact snapshots copy generated locators and projection hashes. Neither
    // the head nor its snapshots can establish ownership of a managed file.
    let external: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT resource_id, CASE WHEN id<>$2 OR $3 THEN content_hash END FROM public.memory_items
            WHERE (id=$2 OR id=ANY($1)) AND content IS NULL AND resource_id<>''
         UNION
         SELECT resource_id,CASE WHEN item_id<>$2 OR $3 THEN content_hash END FROM public.memory_revisions
            WHERE (item_id=$2 OR item_id=ANY($1)) AND content IS NULL AND resource_id<>''",
    )
    .bind(ids)
    .bind(projection)
    .bind(!matches!(kind, Projection::Contact))
    .fetch_all(&mut *db)
    .await?;
    let pointers = external
        .into_iter()
        .map(|(value, hash)| {
            Ok((
                canonical_ref(&value).ok_or(ContactForgetError::UnsupportedStorage)?,
                hash,
            ))
        })
        .collect::<Result<_, ContactForgetError>>()?;
    let files = managed_cleanup::inventory(db, projection, ids, pointers)
        .await?
        .ok_or(ContactForgetError::UnsupportedStorage)?;
    Ok((inline, files))
}

async fn retain_forget_receipts(
    db: &mut PgConnection,
    agent: i32,
    contact: Option<Uuid>,
    ids: &[Uuid],
    hashes: &[&str],
) -> Result<(), sqlx::Error> {
    scrub_candidates(db, ids, hashes, "explicit").await?;
    // Some historical seals carry provenance without a corresponding
    // memory_sources row. Retain the same kind/ref guard for that evidence.
    sqlx::query(include_str!("forgetting/receipts.sql"))
        .bind(ids)
        .bind(hashes)
        .bind(agent)
        .bind(contact)
        .execute(db)
        .await?;
    Ok(())
}

async fn scrub_candidates(
    db: &mut PgConnection,
    ids: &[Uuid],
    hashes: &[&str],
    kind: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.memory_candidates c
           SET title='Forgotten memory',content='[forgotten]',keywords='[]'::jsonb,
               status='rejected',metadata=jsonb_build_object('forget_kind',$3::text,'forgotten_content_hash',f.hash)
         FROM unnest($1::uuid[],$2::text[]) AS f(id,hash) WHERE c.target_item_id=f.id",
    )
    .bind(ids)
    .bind(hashes)
    .bind(kind)
    .execute(db)
    .await?;
    Ok(())
}

async fn delete_index_jobs(db: &mut PgConnection, ids: &[Uuid]) -> Result<(), sqlx::Error> {
    let ids: Vec<_> = ids.iter().map(Uuid::to_string).collect();
    sqlx::query(
        "DELETE FROM public.memory_automation_jobs WHERE kind='semantic_index'
          AND payload->>'item_id'=ANY($1)",
    )
    .bind(&ids)
    .execute(db)
    .await?;
    Ok(())
}

/// A user editing an individual note advances its optimistic lock. Source
/// retirement preserves the historical edit attribution and version.
enum Erasure {
    Personal(i32),
    Retention(Option<i32>),
}

async fn scrub_private_memory(
    db: &mut PgConnection,
    erasure: Erasure,
    ids: &[Uuid],
) -> Result<(), sqlx::Error> {
    scrub_payload(db, erasure, ids).await?;
    sqlx::query("UPDATE public.memory_findings SET details='{}'::jsonb,
            status=CASE WHEN status='pending' THEN 'obsolete' ELSE status END,
            resolved_at=CASE WHEN status='pending' THEN statement_timestamp() ELSE resolved_at END
         WHERE primary_item_id=ANY($1) OR related_item_id=ANY($1)")
        .bind(ids)
        .execute(db)
        .await?;
    Ok(())
}

async fn scrub_payload(
    db: &mut PgConnection,
    erasure: Erasure,
    ids: &[Uuid],
) -> Result<(), sqlx::Error> {
    let (user, edit) = match erasure {
        Erasure::Personal(user) => (Some(user), true),
        Erasure::Retention(user) => (user, false),
    };
    sqlx::query(
        "UPDATE public.memory_items SET deleted_at=statement_timestamp(),deleted_by=$2,
          updated_by=CASE WHEN $4 THEN $2 ELSE updated_by END,
          updated_at=CASE WHEN $4 THEN statement_timestamp() ELSE updated_at END,
          lock_version=lock_version+$4::integer,
          title='Forgotten memory',search_text='',content_hash=$3,semantic_fingerprint='',
          content='',size_bytes=0,keywords='[]'::jsonb,metadata='{}'::jsonb,primary_url=NULL,
          file_sha256=NULL,file_media_type=NULL,file_size_bytes=NULL,resource_id='forgotten',temporal=NULL
         WHERE id=ANY($1)",
    )
    .bind(ids)
    .bind(user)
    .bind(digest(""))
    .bind(edit)
    .execute(&mut *db)
    .await?;
    // The primary URLs have been cleared above. The remaining consumers are
    // independent tables keyed by the same, already locked Memory IDs.
    sqlx::query(include_str!("forgetting/scrub.sql"))
        .bind(ids)
        .bind(ids.iter().map(Uuid::to_string).collect::<Vec<_>>())
        .execute(db)
        .await?;
    Ok(())
}

/// The caller transferred admissible provenance and holds the item lock.
/// A merge retains the finding history and must not block reacquisition.
pub(super) async fn retire_duplicate(
    db: &mut PgConnection,
    id: Uuid,
    hash: &str,
    user: i32,
    cleanup_available: bool,
) -> Result<PersonalForget, ContactForgetError> {
    let (resources_deleted, files) = inventory_storage(db, id, &[], Projection::Personal).await?;
    if !cleanup_available && (!files.legacy.is_empty() || !files.managed.is_empty()) {
        return Err(ContactForgetError::UnsupportedStorage);
    }
    scrub_candidates(db, &[id], &[hash], "retention").await?;
    scrub_payload(db, Erasure::Personal(user), &[id]).await?;
    Ok(PersonalForget {
        resources_deleted,
        legacy_jobs: enqueue(db, &files.legacy).await?,
        managed_jobs: managed_cleanup::enqueue(db, &files.managed).await?,
    })
}

pub(super) struct PersonalForget {
    pub resources_deleted: i64,
    pub legacy_jobs: Vec<Uuid>,
    pub managed_jobs: Vec<Uuid>,
}

#[derive(sqlx::FromRow, PartialEq)]
pub(super) struct PersonalTarget {
    id: Uuid,
    pub(super) owner: Option<i32>,
    pub(super) protected: bool,
    pub(super) live_source: bool,
    version: i32,
    content_hash: String,
}

impl PersonalTarget {
    pub(super) async fn inspect(db: &mut PgConnection, id: Uuid) -> Result<Option<Self>, sqlx::Error> {
        Self::load(db, id, false).await
    }

    async fn load(db: &mut PgConnection, id: Uuid, lock: bool) -> Result<Option<Self>, sqlx::Error> {
        let sql = if lock {
            concat!(include_str!("forgetting/target.sql"), " FOR UPDATE OF m")
        } else {
            include_str!("forgetting/target.sql")
        };
        sqlx::query_as(sql).bind(id).fetch_optional(db).await
    }

    /// The caller can release its snapshot to check a remote source. Match
    /// the authorized target again under lock before erasing any data.
    pub(super) async fn forget(
        self,
        db: &mut PgConnection,
        user: i32,
        cleanup_available: bool,
    ) -> Result<Option<PersonalForget>, ContactForgetError> {
        let agent = self.owner.ok_or(ContactForgetError::Forbidden)?;
        if self.protected {
            return Err(ContactForgetError::Forbidden);
        }
        sqlx::query("SELECT pg_advisory_xact_lock(38172,$1)")
            .bind(agent)
            .execute(&mut *db)
            .await?;
        let current = Self::load(db, self.id, true).await?.ok_or(ContactForgetError::NotFound)?;
        if current != self {
            return Ok(None);
        }
        let result = forget_locked(
            db, agent, self.id, &self.content_hash, Erasure::Personal(user), cleanup_available,
        )
        .await?;
        super::realtime::personal_deleted(db, self.id).await?;
        Ok(Some(result))
    }
}

/// A Work caller leaves any cleanup receipts to the background worker after
/// its transaction commits. The tombstone prevents automatic reacquisition.
pub(crate) async fn forget_personal(
    db: &mut PgConnection,
    agent: i32,
    id: Uuid,
) -> Result<i64, ContactForgetError> {
    sqlx::query("SELECT pg_advisory_xact_lock(38172,$1)")
        .bind(agent)
        .execute(&mut *db)
        .await?;
    let hash: String = sqlx::query_scalar(
        "SELECT content_hash FROM public.memory_items
        WHERE id=$1 AND owner_agent_id=$2 AND node_kind='memory' AND deleted_at IS NULL
          AND NOT source_managed AND NOT deletion_protected FOR UPDATE",
    )
    .bind(id)
    .bind(agent)
    .fetch_optional(&mut *db)
    .await?
    .ok_or(ContactForgetError::NotFound)?;
    Ok(forget_locked(db, agent, id, &hash, Erasure::Retention(None), true)
        .await?.resources_deleted)
}

async fn forget_locked(
    db: &mut PgConnection,
    agent: i32,
    id: Uuid,
    hash: &str,
    erasure: Erasure,
    cleanup_available: bool,
) -> Result<PersonalForget, ContactForgetError> {
    let foreign: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.memory_contact_items
                    WHERE item_id=$1 AND owner_agent_id<>$2)
            OR EXISTS(SELECT FROM public.memory_topic_contact_items i
                    JOIN public.memory_topic_contact_scopes s ON s.id=i.scope_id
                    WHERE i.item_id=$1 AND s.owner_agent_id<>$2)",
    )
    .bind(id)
    .bind(agent)
    .fetch_one(&mut *db)
    .await?;
    if foreign {
        return Err(ContactForgetError::NotFound);
    }
    let (deleted, files) = inventory_storage(db, id, &[], Projection::Personal).await?;
    if !cleanup_available && (!files.legacy.is_empty() || !files.managed.is_empty()) {
        return Err(ContactForgetError::UnsupportedStorage);
    }
    retain_forget_receipts(db, agent, None, &[id], &[hash]).await?;
    scrub_private_memory(db, erasure, &[id]).await?;
    sqlx::query(
        "WITH direct AS (DELETE FROM public.memory_contact_items WHERE item_id=$1)
         DELETE FROM public.memory_topic_contact_items WHERE item_id=$1",
    )
        .bind(id)
        .execute(&mut *db)
        .await?;
    let legacy_jobs = enqueue(db, &files.legacy).await?;
    let managed_jobs = managed_cleanup::enqueue(db, &files.managed).await?;
    super::realtime::invalidate_agent(db, agent).await?;
    Ok(PersonalForget { resources_deleted: deleted, legacy_jobs, managed_jobs })
}

#[cfg(test)]
mod tests;
#[cfg(all(test, target_os = "linux"))]
pub(super) use tests::verify_storage;

/// Source-owner hook. A native file UUID is globally unique, so all of its
/// links are affected. Alternative locations keep their memories intact.
#[cfg(target_os = "linux")]
pub(crate) async fn retire_managed_file(
    db: &mut PgConnection,
    file: Uuid,
    user: i32,
) -> Result<(), ContactForgetError> {
    retire_locations(db, &[format!("file://{file}")], Location::File, user).await
}

/// Source-owner hook for native Data resources. Only the authoritative
/// owner may invalidate across accounts. Never accept a connection URI here.
pub(crate) async fn forget_resource_memories(
    db: &mut PgConnection,
    urls: &[String],
    descendants: bool,
    user: i32,
) -> Result<(), sqlx::Error> {
    if urls.is_empty() {
        return Ok(());
    }
    if urls.iter().any(|url| {
        url.strip_prefix("data://")
            .and_then(canonical_ref)
            .is_none()
    }) {
        return Err(sqlx::Error::Protocol(
            "Expected native Data document identities".into(),
        ));
    }
    retire_locations(db, urls, Location::Data { descendants }, user)
        .await
        .map_err(|error| match error {
            ContactForgetError::Database(cause) => cause,
            _ => sqlx::Error::Protocol("Could not verify Memory storage ownership".into()),
        })
}

enum Location {
    Data { descendants: bool },
    #[cfg(target_os = "linux")]
    File,
}

async fn retire_locations(
    db: &mut PgConnection,
    urls: &[String],
    source: Location,
    user: i32,
) -> Result<(), ContactForgetError> {
    let descendants = matches!(source, Location::Data { descendants: true });
    let rows: Vec<(Uuid, Option<i32>, String, String)> = sqlx::query_as(
        "SELECT id,owner_agent_id,content_hash,node_kind FROM public.memory_items m
         WHERE deleted_at IS NULL AND node_kind<>'document' AND EXISTS (
           SELECT FROM public.memory_urls u, unnest($1::text[]) AS targets(uri)
           WHERE u.memory_node_id=m.id AND (u.url=uri OR ($2 AND starts_with(u.url,uri||'/')))
         ) ORDER BY id FOR UPDATE",
    )
    .bind(urls)
    .bind(descendants)
    .fetch_all(&mut *db)
    .await?;
    let mut agents = BTreeSet::new();
    for batch in rows.chunks(250) {
        let ids: Vec<_> = batch.iter().map(|row| row.0).collect();
        // Re-evaluate the exact locations after serializing on the items.
        let removed = sqlx::query_scalar::<_, Uuid>(
            "WITH removed AS (
                 DELETE FROM public.memory_urls u USING unnest($2::text[]) AS targets(uri)
                 WHERE u.memory_node_id=ANY($1) AND (u.url=uri OR ($3 AND starts_with(u.url,uri||'/')))
                 RETURNING u.memory_node_id
             ) SELECT DISTINCT memory_node_id FROM removed",
        )
        .bind(&ids)
        .bind(urls)
        .bind(descendants)
        .fetch_all(&mut *db)
        .await?;
        if removed.is_empty() {
            continue;
        }
        // A separate statement must observe the location removals. Keep the
        // old primary whenever it is still live, then prefer bytewise order.
        let remaining = sqlx::query_scalar::<_, Uuid>(
            "WITH kept AS MATERIALIZED (
                 SELECT m.id,choice.url FROM public.memory_items m
                 CROSS JOIN LATERAL (
                    SELECT u.url FROM public.memory_urls u WHERE u.memory_node_id=m.id
                    ORDER BY (u.url=m.primary_url) DESC, u.url COLLATE \"C\" LIMIT 1
                 ) choice WHERE m.id=ANY($1)
             ), updated AS (
                 UPDATE public.memory_items m SET primary_url=k.url FROM kept k
                 WHERE m.id=k.id AND m.primary_url IS DISTINCT FROM k.url
             )
             SELECT id FROM kept",
        )
        .bind(&removed)
        .fetch_all(&mut *db)
        .await?;
        let removed: BTreeSet<_> = removed.into_iter().collect();
        let remaining: BTreeSet<_> = remaining.into_iter().collect();
        let mut inventory = Vec::new();
        let mut structural = Vec::new();
        let mut retired = Vec::new();
        let mut hashes = Vec::new();
        for (id, agent, hash, kind) in batch {
            if !removed.contains(id) {
                continue;
            }
            agents.extend(*agent);
            if remaining.contains(id) {
                continue;
            }
            if matches!(source, Location::Data { .. }) || kind == "memory" {
                inventory.push(*id);
            } else {
                structural.push(*id);
            }
            retired.push(*id);
            hashes.push(hash.as_str());
        }
        if retired.is_empty() {
            continue;
        }
        // Refuse to discard external pointers unless the storage inventory
        // can transactionally schedule their cleanup.
        if !structural.is_empty() {
            let external: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM public.memory_items WHERE id=ANY($1) AND
                   (provider_code<>'native' OR (content IS NULL AND resource_id<>'')))
                 OR EXISTS(SELECT FROM public.memory_revisions WHERE item_id=ANY($1) AND
                   (provider_code<>'native' OR (content IS NULL AND resource_id<>'')))",
            )
            .bind(structural)
            .fetch_one(&mut *db)
            .await?;
            if external {
                return Err(ContactForgetError::UnsupportedStorage);
            }
        }
        if let Some((&first, others)) = inventory.split_first() {
            let projection = match source {
                Location::Data { .. } => Projection::Resource,
                #[cfg(target_os = "linux")]
                Location::File => Projection::Personal,
            };
            let (_, files) = inventory_storage(db, first, others, projection).await?;
            enqueue(db, &files.legacy).await?;
            managed_cleanup::enqueue(db, &files.managed).await?;
        }
        scrub_candidates(db, &retired, &hashes, "retention").await?;
        scrub_private_memory(db, Erasure::Retention(Some(user)), &retired).await?;
        // A private projection can be reacquired. An ownerless or
        // structural tombstone must retain its governed source identity.
        sqlx::query(
            "UPDATE public.memory_items SET source_managed=false,managed_source_kind=NULL,
               managed_source_ref=NULL WHERE id=ANY($1) AND node_kind='memory'
               AND owner_agent_id IS NOT NULL AND source_managed",
        )
        .bind(retired)
        .execute(&mut *db)
        .await?;
    }
    super::realtime::invalidate_agents(db, agents).await?;
    Ok(())
}

/// Only the catalogue adapter can supply a connection-scoped, locked item.
/// Never retire another account's material by matching its URI.
pub(super) async fn retire_catalogue(
    db: &mut PgConnection,
    id: Uuid,
    agent: i32,
) -> Result<(), sqlx::Error> {
    let hash:String=sqlx::query_scalar(
        "SELECT content_hash FROM public.memory_items WHERE id=$1 AND owner_agent_id=$2
         AND managed_source_kind='file_catalogue' AND node_kind IN ('file','directory')
         AND deleted_at IS NULL AND NOT EXISTS(SELECT FROM public.memory_urls WHERE memory_node_id=$1)
         FOR UPDATE"
    ).bind(id).bind(agent).fetch_one(&mut *db).await?;
    let (_, files) = inventory_storage(db, id, &[], Projection::Resource)
        .await
        .map_err(|error| match error {
            ContactForgetError::Database(cause) => cause,
            _ => sqlx::Error::Protocol("Cannot verify catalogue storage ownership".into()),
        })?;
    enqueue(db, &files.legacy).await?;
    managed_cleanup::enqueue(db, &files.managed).await?;
    scrub_candidates(db, &[id], &[&hash], "retention").await?;
    scrub_private_memory(db, Erasure::Retention(None), &[id]).await?;
    super::realtime::invalidate_agent(db, agent).await
}
