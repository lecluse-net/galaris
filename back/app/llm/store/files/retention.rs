//! Bounded background reclamation. An orphan is an old run with no SQL
//! identity, or a staged result whose *same attempt* committed other bytes.
//! Inputs, blobs and confirmed results of existing runs stay available.
use std::{
    collections::{HashMap, HashSet},
    fs,
    sync::Mutex,
    time::{Duration, SystemTime},
};

use chrono::{DateTime, Utc};
use serde_json::json;
use sqlx::{Postgres, Transaction};

use super::{
    PgPool, RunDir, StoreError, Uuid, Value, digest,
    disk::{MAX_FILES, descriptor, root},
    valid_digest,
};
use crate::app::llm::{
    store::{approvals, hydrate_result, profile_controls, stream},
    trace_retention,
};

const GRACE: Duration = Duration::from_secs(24 * 3600);
const PAGE: usize = 32;
const MAX_PRODUCERS: usize = 256;

pub(crate) async fn prune_orphans(pool: &PgPool) -> Result<usize, StoreError> {
    let runs = tokio::task::spawn_blocking(candidates)
        .await
        .map_err(|_| StoreError::storage())??;
    if runs.is_empty() {
        return Ok(0);
    }
    let cutoff = trace_retention::cutoff(&mut *pool.acquire().await?).await?;
    let mut count = 0;
    let mut first_error = None;
    for run in runs {
        // A corrupt run must not starve the rest of the same page forever.
        match prune_one(pool, run, cutoff).await {
            Ok(removed) => count += removed,
            Err(error) if first_error.is_none() => first_error = Some(error),
            Err(_) => {}
        }
    }
    first_error.map_or(Ok(count), Err)
}

fn old(modified: SystemTime) -> bool {
    modified.elapsed().is_ok_and(|age| age >= GRACE)
}

fn canonical(name: &str) -> Option<Uuid> {
    Uuid::parse_str(name)
        .ok()
        .filter(|id| !id.is_nil() && id.to_string() == name)
}

fn candidates() -> Result<Vec<Uuid>, StoreError> {
    // Keep an iterator, never a list of the entire store. Re-open on the
    // next sweep so new runs and entries skipped due to contention return.
    static SCAN: Mutex<Option<(fs::File, fs::ReadDir)>> = Mutex::new(None);
    let mut scan = SCAN.lock().map_err(|_| StoreError::storage())?;
    if scan.is_none() {
        let parent = root()?;
        let entries = fs::read_dir(descriptor(&parent)).map_err(|_| StoreError::storage())?;
        *scan = Some((parent, entries));
    }
    let mut runs = Vec::new();
    for _ in 0..PAGE {
        let Some(entry) = scan.as_mut().and_then(|(_, entries)| entries.next()) else {
            *scan = None;
            break;
        };
        let entry = entry.map_err(|_| StoreError::storage())?;
        if let Some(run) = entry.file_name().to_str().and_then(canonical)
            && let Ok(meta) = entry.metadata()
            && meta.is_dir()
            && meta.modified().is_ok_and(old)
        {
            runs.push(run);
        }
    }
    Ok(runs)
}

pub(crate) async fn prune_one(
    pool: &PgPool,
    run: Uuid,
    cutoff: DateTime<Utc>,
) -> Result<usize, StoreError> {
    let mut tx = pool.begin().await?;
    let acquired: bool = sqlx::query_scalar(
        "SELECT pg_try_advisory_xact_lock(hashtextextended('run:' || $1::uuid::text,0))",
    )
    .bind(run)
    .fetch_one(&mut *tx)
    .await?;
    if !acquired {
        return Ok(0);
    }
    let Some(owner) = clearance(&mut tx, run).await? else {
        // A portrait or personal transcript is keyed by its physical call.
        // Its lifetime ends at trace expiry, independently of any parent Work.
        if sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM llm_calls c
             JOIN llm_call_events r ON r.call_id=c.id AND r.sequence=1
             WHERE c.id=$1 AND c.inference_attempt_id IS NULL AND r.inference_id IS NULL
               AND r.payload->'request' ? 'media_trace'
               AND c.deleted_at IS NULL AND c.usage->>'trace_retention' IS DISTINCT FROM 'expired')"
        )
        .bind(run)
        .fetch_one(&mut *tx)
        .await? {
            return Ok(0);
        }
        // Hold the admission lock until deletion, even if the worker's
        // timeout cancels our future during blocking I/O.
        return tokio::task::spawn_blocking(move || {
            let _lock = tx;
            discard_run(run)
        })
        .await
        .map_err(|_| StoreError::storage())?;
    };
    let physical = owner.physical;
    if !settled(&mut tx, run, owner).await? {
        return Ok(0);
    }
    let attempts: Vec<(Uuid, Value, i32)> = sqlx::query_as(
        "SELECT id,result,final_sequence FROM llm_inference_attempts
         WHERE inference_id=$1 AND result ? 'run_file' AND completed_at<$2
           AND status IN ('completed','failed','stopped','paused','interrupted')
         ORDER BY number LIMIT $3 FOR UPDATE SKIP LOCKED",
    )
    .bind(run)
    .bind(cutoff)
    .bind(MAX_FILES as i64)
    .fetch_all(&mut *tx)
    .await?;
    let mut committed = HashMap::new();
    for (attempt, reference, final_sequence) in attempts {
        if reference["stream_expired"] != true {
            // Never drop a replay window if its authoritative outcome is
            // unavailable. Publish the expiry before removing any bytes.
            hydrate_result(run, attempt, reference.clone()).await?;
            let mut marker = json!({"stream_expired":true});
            if physical {
                marker["stream_counts"] = counts(&mut tx, run, attempt, final_sequence).await?;
            }
            sqlx::query("UPDATE llm_inference_attempts SET result=result || $2::jsonb WHERE id=$1")
                .bind(attempt)
                .bind(marker)
                .execute(&mut *tx)
                .await?;
        }
        committed.insert(attempt, digest(&reference)?.to_owned());
    }
    tx.commit().await?;
    if committed.is_empty() {
        return Ok(0);
    }
    tokio::task::spawn_blocking(move || {
        let dir = RunDir::existing(run)?;
        for &attempt in committed.keys() {
            stream::purge(&dir, run, attempt)?;
            stream::purge(&dir, run, super::super::InferenceStore::responses_stream_id(attempt))?;
        }
        discard_files(&dir, Some(&committed))
    })
    .await
    .map_err(|_| StoreError::storage())?
}

#[derive(sqlx::FromRow)]
struct Clearance {
    physical: bool,
    status: String,
    domain: String,
    cleared: bool,
}

async fn clearance(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
) -> Result<Option<Clearance>, StoreError> {
    // Trace clearance already covers delivery, linked Work trees and Process
    // awaits. Require it for every physical call across the transfer chain.
    Ok(sqlx::query_as(
        "SELECT coalesce(request#>>'{execution,level}'='llm_call',false) AS physical,
                status, coalesce(authority->>'source_kind','direct') AS domain,
                request ? 'run_file'
                AND NOT EXISTS (SELECT FROM llm_inference_attempts a WHERE a.inference_id=i.id
                  AND (a.completed_at IS NULL OR a.final_sequence IS NULL OR a.result IS NULL
                    OR EXISTS (SELECT FROM llm_calls c WHERE c.inference_attempt_id=a.id
                      AND (c.completed_at IS NULL
                        OR c.usage->>'trace_retention' IS DISTINCT FROM 'expired'))
                    -- Gateway billing is independent. Bind the detached receipt
                    -- to this attempt, not every attempt of the same Work.
                    OR EXISTS (SELECT FROM llm_calls c
                      JOIN llm_call_events r ON r.call_id=c.id AND r.sequence=1
                      WHERE c.inference_attempt_id IS NULL
                        AND c.agent_run_id=CASE WHEN pg_input_is_valid(i.request->>'run_id','uuid')
                                                THEN (i.request->>'run_id')::uuid END
                        AND r.payload#>>'{request,gateway_attempt}'=a.id::text
                        AND (c.completed_at IS NULL
                          OR c.usage->>'trace_retention' IS DISTINCT FROM 'expired')))) AS cleared
           FROM llm_inferences i WHERE id=$1 FOR SHARE",
    )
    .bind(run)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn settled(
    tx: &mut Transaction<'_, Postgres>,
    mut run: Uuid,
    mut current: Clearance,
) -> Result<bool, StoreError> {
    let mut seen = HashSet::new();
    loop {
        if !current.cleared || seen.len() >= 256 || !seen.insert(run) {
            return Ok(false);
        }
        match current.status.as_str() {
            "completed" | "failed" | "stopped" => return Ok(true),
            "paused" | "interrupted"
                if matches!(current.domain.as_str(), "work" | "conversation") => {}
            _ => return Ok(false),
        }
        // Follow the same owner-verified handoffs as the execution reader.
        // A later unrelated attempt is never proof a pause was released.
        run = if let Some(next) = approvals::successor(tx, run).await? {
            next
        } else if let Some(next) = profile_controls::successor(tx, run).await? {
            next
        } else {
            return Ok(false);
        };
        let Some(next) = clearance(tx, run).await? else {
            return Ok(false);
        };
        current = next;
    }
}

/// A producer's final sequence follows only its own frames. A stop may
/// have fenced a suffix already present on disk, so the SQL end wins.
async fn counts(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    attempt: Uuid,
    final_sequence: i32,
) -> Result<Value, StoreError> {
    let calls: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM llm_calls WHERE inference_attempt_id=$1 LIMIT $2")
            .bind(attempt)
            .bind((MAX_PRODUCERS + 1) as i64)
            .fetch_all(&mut **tx)
            .await?;
    if calls.len() > MAX_PRODUCERS || final_sequence < 1 {
        return Err(StoreError::storage());
    }
    let mut counts: HashMap<_, _> = calls.into_iter().map(|id| (id, 0u64)).collect();
    let end = (final_sequence - 1) as u64;
    let mut after = 0;
    while after < end {
        let frames = stream::read(run, attempt, after).await?;
        if frames.is_empty() {
            return Err(StoreError::storage());
        }
        for frame in frames {
            if frame.sequence != after + 1 {
                return Err(StoreError::storage());
            }
            *counts
                .get_mut(&frame.call)
                .ok_or_else(StoreError::storage)? += 1;
            after = frame.sequence;
            if after == end {
                break;
            }
        }
    }
    Ok(json!(counts))
}

fn staged(name: &str) -> Option<(Uuid, &str)> {
    let (attempt, digest) = name.strip_suffix(".result.json")?.split_once('.')?;
    valid_digest(digest).then_some((canonical(attempt)?, digest))
}

fn owned(name: &str) -> bool {
    name == "input.json"
        || staged(name).is_some()
        || name.strip_suffix(".blob.json").is_some_and(valid_digest)
        || matches!(name.rsplit_once('.'), Some((base, "ndjson" | "idx" | "expired")) if canonical(base).is_some())
}

fn discard_run(run: Uuid) -> Result<usize, StoreError> {
    let dir = RunDir::existing(run)?;
    if !fs::metadata(dir.path())
        .and_then(|m| m.modified())
        .is_ok_and(old)
    {
        return Ok(0);
    }
    let count = discard_files(&dir, None)?;
    let parent = root()?;
    fs::remove_dir(descriptor(&parent).join(run.to_string())).map_err(|_| StoreError::storage())?;
    parent.sync_all().map_err(|_| StoreError::storage())?;
    Ok(count)
}

fn discard_files(
    dir: &RunDir,
    committed: Option<&HashMap<Uuid, String>>,
) -> Result<usize, StoreError> {
    let mut remove = Vec::new();
    for (index, entry) in fs::read_dir(dir.path())
        .map_err(|_| StoreError::storage())?
        .enumerate()
    {
        let name = entry
            .map_err(|_| StoreError::storage())?
            .file_name()
            .into_string()
            .map_err(|_| StoreError::storage())?;
        if index >= MAX_FILES || !owned(&name) {
            return Err(StoreError::storage());
        }
        if let Some(map) = committed
            && !staged(&name).is_some_and(|(id, sha)| map.get(&id).is_some_and(|live| live != sha))
        {
            continue;
        }
        dir.open(&name, false)?.ok_or_else(StoreError::storage)?;
        remove.push(name);
    }
    if !remove.is_empty() {
        for name in &remove {
            fs::remove_file(dir.path().join(name)).map_err(|_| StoreError::storage())?;
        }
        dir.sync()?;
    }
    Ok(remove.len())
}
