//! Pair resolution under both item locks. Only private notes can be retired
//! here. File identities and their dependent storage belong to the catalogue.
use super::{
    Finding, files,
    resolution::{absent, conflict},
};
use crate::app::memory::{
    forgetting::{self, ContactForgetError, PersonalForget},
    realtime,
};
use crate::core::http::ApiError;
use axum::http::StatusCode;
use caseless::Caseless;
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

pub(super) struct Request {
    pub agent: i32,
    pub user: i32,
    pub primary: Uuid,
    pub related: Uuid,
    pub selected: Option<Uuid>,
    pub cleanup: bool,
}

#[derive(sqlx::FromRow)]
struct Item {
    id: Uuid,
    managed: bool,
    kind: String,
    source: Option<String>,
    hash: String,
    file: Option<String>,
    text: String,
    protected: bool,
    temporal: Option<Value>,
    fact: Option<Value>,
}

async fn pair_items(
    db: &mut PgConnection,
    selected: Uuid,
    other: Uuid,
) -> Result<(Item, Item), ApiError> {
    let mut rows = sqlx::query_as::<_, Item>("SELECT m.id,m.node_kind AS kind,m.source_managed OR m.node_kind<>'memory' AS managed,
        m.managed_source_kind AS source,m.content_hash AS hash,m.file_sha256 AS file,
        coalesce(d.search_text,m.search_text) AS text,m.deletion_protected AS protected,
        CASE WHEN d.id IS NULL THEN m.temporal ELSE d.temporal END AS temporal,
        nullif(m.metadata->'atomic_fact','null'::jsonb) AS fact
        FROM public.memory_items m LEFT JOIN public.documents d ON d.id=m.id AND m.node_kind='document'
        WHERE m.id IN ($1,$2) ORDER BY m.id=$1")
        .bind(selected)
        .bind(other)
        .fetch_all(db)
        .await?;
    let keep = rows.pop().ok_or_else(absent)?;
    let remove = rows.pop().ok_or_else(absent)?;
    Ok((keep, remove))
}

fn normalized(text: &str) -> String {
    text.chars()
        .default_case_fold()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

async fn same_seals(
    db: &mut PgConnection,
    agent: i32,
    keep: Uuid,
    remove: Uuid,
) -> Result<bool, ApiError> {
    let direct = sqlx::query_as::<_, (Uuid, Uuid, i32)>(
        "SELECT item_id,contact_item_id,owner_agent_id FROM public.memory_contact_items
         WHERE item_id IN ($1,$2) ORDER BY item_id FOR UPDATE",
    )
    .bind(keep)
    .bind(remove)
    .fetch_all(&mut *db)
    .await?;
    let topics = sqlx::query_as::<_, (Uuid, Uuid, i32)>(
        "SELECT i.item_id,i.scope_id,s.owner_agent_id
         FROM public.memory_topic_contact_items i JOIN public.memory_topic_contact_scopes s ON s.id=i.scope_id
         WHERE i.item_id IN ($1,$2) ORDER BY i.item_id,i.scope_id FOR UPDATE OF i FOR SHARE OF s",
    )
    .bind(keep)
    .bind(remove)
    .fetch_all(db)
    .await?;
    if direct
        .iter()
        .chain(&topics)
        .any(|(_, _, owner)| *owner != agent)
    {
        return Err(absent());
    }
    let same = |seals: &[(Uuid, Uuid, i32)]| {
        seals
            .iter()
            .filter(|row| row.0 == keep)
            .map(|row| row.1)
            .eq(seals.iter().filter(|row| row.0 == remove).map(|row| row.1))
    };
    Ok(same(&direct) && same(&topics))
}

pub(super) async fn pair(
    db: &mut Transaction<'_, Postgres>,
    finding: &mut Finding,
    request: Request,
) -> Result<Option<PersonalForget>, ApiError> {
    let Request {
        agent,
        user,
        primary,
        related,
        selected,
        cleanup,
    } = request;
    if primary == related {
        return Err(conflict("A memory cannot be merged into itself."));
    }
    if !finding.details.is_object() {
        return Err(conflict("Invalid finding details."));
    }
    let proposed = finding.details["proposed_canonical_item_id"]
        .as_str()
        .filter(|v| !v.is_empty())
        .map(Uuid::parse_str)
        .transpose()
        .map_err(|_| conflict("Invalid canonical memory."))?;
    let selected = selected.or(proposed).unwrap_or(primary);
    if selected != primary && selected != related {
        return Err(conflict("The canonical memory must belong to the finding."));
    }
    let other = if selected == primary {
        related
    } else {
        primary
    };
    let (mut keep, mut remove) = pair_items(db, selected, other).await?;
    if finding.kind == "duplicate" && keep.managed != remove.managed {
        if remove.managed {
            std::mem::swap(&mut keep, &mut remove);
        }
        finding.details["canonical_priority"] = json!("source_backed");
        finding.details["proposed_canonical_item_id"] = json!(keep.id);
    }
    let absorb = keep.managed && !remove.managed;
    if !absorb && (keep.kind == "document" || remove.kind == "document") {
        return Err(conflict(
            "Document memories cannot be merged independently of their documents.",
        ));
    }
    if keep.fact.is_some() && remove.fact.is_some() && keep.fact != remove.fact {
        return Err(conflict(
            "Different atomic assertions cannot be merged as identical memories.",
        ));
    }
    if keep.temporal != remove.temporal {
        return Err(conflict(
            "Memories with different temporal anchors cannot be merged.",
        ));
    }
    let file_merge = !absorb && (keep.file.is_some() || remove.file.is_some());
    if file_merge && keep.file != remove.file {
        return Err(conflict(
            "File identities or access scopes changed before merging.",
        ));
    }
    if !file_merge && remove.managed {
        return Err(conflict(
            "Source-backed resources must survive personal-memory deduplication.",
        ));
    }
    if !file_merge && remove.protected {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "This memory is protected from deletion.",
        ));
    }
    let compatible = same_seals(db, agent, keep.id, remove.id).await?;
    if !absorb && !compatible {
        return Err(conflict(
            "Memory scopes changed and are no longer compatible.",
        ));
    }
    if absorb {
        let fact = normalized(&remove.text);
        let contains = if keep.source.as_deref() == Some("messenger_contact") {
            crate::app::contact::resources::memory_contains_fact(db, agent, keep.id, &fact).await?
        } else {
            !fact.is_empty() && normalized(&keep.text).contains(&fact)
        };
        if !contains {
            return Err(conflict(
                "The source no longer contains the complete duplicate fact.",
            ));
        }
        capture_provenance(db, remove.id, &mut finding.details).await?;
    } else {
        transfer_sources(db, keep.id, remove.id).await?;
    }
    let hash = remove.hash;
    let (keep, remove) = (keep.id, remove.id);
    transfer_usage(db, keep, remove).await?;
    let jobs = if file_merge {
        files::merge(db, keep, remove).await?;
        None
    } else {
        if !absorb {
            transfer_links(db, keep, remove).await?;
        }
        sqlx::query(
            "UPDATE public.memory_items SET old_at=CASE WHEN $2 THEN old_at END,
            old_reason=CASE WHEN $2 THEN old_reason END,updated_by=$3,
            updated_at=clock_timestamp(),lock_version=lock_version+1 WHERE id=$1",
        )
        .bind(keep)
        .bind(absorb)
        .bind(user)
        .execute(&mut **db)
        .await?;
        let jobs = forgetting::retire_duplicate(db, remove, &hash, user, cleanup)
            .await
            .map_err(|error| match error {
                ContactForgetError::Database(error) => ApiError::from(error),
                _ => conflict("Memory storage or ownership could not be verified."),
            })?;
        realtime::personal_deleted(db, remove).await?;
        Some(jobs)
    };
    sqlx::query("UPDATE public.memory_findings SET status='obsolete',resolved_at=clock_timestamp()
        WHERE status='pending' AND id<>$1 AND (primary_item_id IN ($2,$3) OR related_item_id IN ($2,$3))")
        .bind(finding.id).bind(keep).bind(remove).execute(&mut **db).await?;
    Ok(jobs)
}

async fn capture_provenance(
    db: &mut PgConnection,
    remove: Uuid,
    details: &mut Value,
) -> Result<(), ApiError> {
    // A public source must never inherit a private assertion's evidence.
    let sources: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('source_kind',source_kind,'source_ref',source_ref)
        FROM public.memory_sources WHERE item_id=$1 ORDER BY created_at,id FOR UPDATE",
    )
    .bind(remove)
    .fetch_all(&mut *db)
    .await?;
    if !sources.is_empty() {
        let existing = details
            .as_object_mut()
            .ok_or_else(ApiError::internal)?
            .entry("absorbed_sources")
            .or_insert_with(|| json!([]));
        existing
            .as_array_mut()
            .ok_or_else(ApiError::internal)?
            .extend(sources);
    }
    let links: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('source_item_id',source_item_id,
        'target_item_id',target_item_id,'relation_type',relation_type,'metadata',metadata)
        FROM public.memory_links WHERE $1 IN (source_item_id,target_item_id) AND deleted_at IS NULL
        ORDER BY created_at,id FOR UPDATE",
    )
    .bind(remove)
    .fetch_all(db)
    .await?;
    if !links.is_empty() {
        details["absorbed_links"] = Value::Array(links);
    }
    Ok(())
}

async fn transfer_sources(
    db: &mut PgConnection,
    keep: Uuid,
    remove: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM public.memory_sources s USING public.memory_sources k
        WHERE s.item_id=$2 AND k.item_id=$1 AND s.source_kind=k.source_kind AND s.source_ref=k.source_ref")
        .bind(keep).bind(remove).execute(&mut *db).await?;
    sqlx::query("UPDATE public.memory_sources SET item_id=$1 WHERE item_id=$2")
        .bind(keep)
        .bind(remove)
        .execute(db)
        .await?;
    Ok(())
}

async fn transfer_usage(
    db: &mut PgConnection,
    keep: Uuid,
    remove: Uuid,
) -> Result<(), sqlx::Error> {
    for query in [
        "DELETE FROM public.memory_contact_items WHERE item_id=$1",
        "DELETE FROM public.memory_topic_contact_items WHERE item_id=$1",
    ] {
        sqlx::query(query).bind(remove).execute(&mut *db).await?;
    }
    // NULL work IDs represent independent accesses and never collide.
    for query in [
        "DELETE FROM public.memory_usages u USING public.memory_usages k
         WHERE u.item_id=$2 AND k.item_id=$1 AND u.agent_id=k.agent_id
            AND u.work_id=k.work_id AND u.access_kind=k.access_kind",
        "UPDATE public.memory_usages SET item_id=$1 WHERE item_id=$2",
        "UPDATE public.memory_items k SET access_count=k.access_count+d.access_count,
             last_accessed_at=greatest(k.last_accessed_at,d.last_accessed_at)
         FROM public.memory_items d WHERE k.id=$1 AND d.id=$2",
    ] {
        sqlx::query(query)
            .bind(keep)
            .bind(remove)
            .execute(&mut *db)
            .await?;
    }
    Ok(())
}

async fn transfer_links(
    db: &mut PgConnection,
    keep: Uuid,
    remove: Uuid,
) -> Result<(), sqlx::Error> {
    // Existing edges, including removed edges, take precedence. Retirement
    // deletes the remaining collisions and links between the pair.
    sqlx::query("UPDATE public.memory_links l
        SET source_item_id=CASE WHEN l.source_item_id=$2 THEN $1 ELSE l.source_item_id END,
            target_item_id=CASE WHEN l.target_item_id=$2 THEN $1 ELSE l.target_item_id END
        WHERE $2 IN (l.source_item_id,l.target_item_id) AND $1 NOT IN (l.source_item_id,l.target_item_id)
          AND l.deleted_at IS NULL AND NOT EXISTS (
            SELECT FROM public.memory_links k WHERE k.relation_type=l.relation_type
              AND k.source_item_id=CASE WHEN l.source_item_id=$2 THEN $1 ELSE l.source_item_id END
              AND k.target_item_id=CASE WHEN l.target_item_id=$2 THEN $1 ELSE l.target_item_id END)")
        .bind(keep).bind(remove).execute(db).await?;
    Ok(())
}
