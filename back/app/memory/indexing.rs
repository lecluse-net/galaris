//! Native consumer for committed semantic_index intents.
use std::{sync::{Arc, LazyLock}, time::Duration};

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::projection::{INDEX_VERSION, digest, fingerprint};
use crate::{
    app::inference::configured_embeddings::{self, ConfiguredEmbedding},
    core::{crypto::Encryption, params},
};

mod chunks;
pub(super) mod documents;
pub(super) mod repair;

const ATTEMPTS: &str = "MEMORY_AUTOMATION_MAX_ATTEMPTS";
const POLL: &str = "MEMORY_AUTOMATION_POLL_SECONDS";

pub(super) fn eligible() -> &'static str {
    static ELIGIBLE: LazyLock<String> = LazyLock::new(|| {
        super::goal_source::statement(include_str!("indexing/eligible.sql"))
    });
    ELIGIBLE.as_str()
}

fn statement(template: &str) -> String {
    template
        .replace(
            "/* document sources */",
            crate::app::document::memory_projection_sources_sql(),
        )
        .replace(
            "/* eligible document */",
            include_str!("indexing/eligible_document.sql"),
        )
        .replace("/* eligible projection */", eligible())
        .replace("/* complete projection */", include_str!("indexing/complete.sql"))
}

#[derive(sqlx::FromRow)]
struct Job {
    id: Uuid,
    locked_at: DateTime<Utc>,
    attempts: i32,
    reclaimed: bool,
    item_id: Uuid,
    owner_agent_id: Option<i32>,
    owner_user_id: Option<i32>,
    document_revision: Option<i32>,
    document_media_type: Option<String>,
    document_summary_media_type: Option<String>,
    summary_content: Option<String>,
    summary_hash: String,
    managed_source_ref: Option<String>,
    media_type: String,
    content_hash: String,
    semantic_fingerprint: String,
    title: String,
    #[sqlx(json)]
    keywords: Vec<String>,
    content: Option<String>,
    search_text: String,
    complete: bool,
}

#[derive(serde::Serialize)]
struct Passage {
    position: usize,
    text: String,
    embedding: Vec<f32>,
    #[serde(serialize_with = "serialize_locator")]
    locator: Locator,
}

// Keep the shared heading references until the current batch reaches SQLx.
// A long heading can otherwise multiply by the number of passages in memory.
enum Locator {
    Body {
        start: usize,
        end: usize,
        path: Vec<Arc<str>>,
    },
    Summary,
    Plain,
}

fn serialize_locator<S: serde::Serializer>(
    locator: &Locator,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    use serde::Serialize;
    match locator {
        Locator::Body { start, end, path } => json!({
            "block_start":start,"block_end":end,"section_path":path.iter().map(AsRef::as_ref).collect::<Vec<&str>>(),
            "content_source":"document","source_revision":null
        }),
        Locator::Summary => json!({"block_start":null,"block_end":null,"section_path":[],
            "content_source":"memory","source_revision":null}),
        Locator::Plain => json!({}),
    }.serialize(serializer)
}

enum Outcome {
    Ready(Vec<Passage>, i32),
    Current,
    Invalid,
    ProviderUnavailable,
    Retry,
}

impl Job {
    async fn current(&self, db: &mut PgConnection) -> Result<Option<bool>, sqlx::Error> {
        if self.document_revision.is_some() {
            return documents::current(self, db).await;
        }
        if let Some(owner) = self.owner_agent_id {
            if crate::app::agent::lock_manager(db, owner).await?.is_none() {
                return Ok(None);
            }
        } else if !crate::app::topic::lock_projection(db, self.item_id).await? {
            return Ok(None);
        }
        static CURRENT: LazyLock<String> = LazyLock::new(|| super::goal_source::statement(concat!(
            "SELECT (m.content_hash=$3 AND m.semantic_fingerprint=$4
                 AND m.content IS NOT DISTINCT FROM $5 AND m.title=$6 AND m.keywords=$7
                 AND m.media_type=$8 AND m.managed_source_ref IS NOT DISTINCT FROM $9
                 AND m.search_text=$10) IS TRUE
             FROM public.memory_items m
             WHERE m.id=$1 AND m.owner_agent_id IS NOT DISTINCT FROM $2 AND (",
            include_str!("indexing/eligible.sql"),
            ") FOR UPDATE OF m",
        )));
        sqlx::query_scalar(sqlx::AssertSqlSafe(CURRENT.as_str()))
            .bind(self.item_id)
            .bind(self.owner_agent_id)
            .bind(&self.content_hash)
            .bind(&self.semantic_fingerprint)
            .bind(&self.content)
            .bind(&self.title)
            .bind(json!(self.keywords))
            .bind(&self.media_type)
            .bind(&self.managed_source_ref)
            .bind(&self.search_text)
            .fetch_optional(db)
            .await
    }

    async fn build(
        &self,
        pool: &PgPool,
        model: &ConfiguredEmbedding,
        encryption: Option<&Encryption>,
    ) -> Outcome {
        if self
            .content
            .as_deref()
            .is_some_and(|html| digest(html) != self.content_hash)
            || self
                .summary_content
                .as_deref()
                .is_some_and(|html| digest(html) != self.summary_hash)
            || fingerprint(
                &self.content_hash,
                &self.title,
                &self.keywords,
                "text",
                &self.media_type,
                &self.summary_hash,
            ) != self.semantic_fingerprint
        {
            return Outcome::Invalid;
        }
        if self.complete {
            return Outcome::Current;
        }
        let Some(chunks) = chunks::build(self) else {
            return Outcome::Invalid;
        };
        let mut prefix = format!("Title: {}", self.title);
        if !self.keywords.is_empty() {
            prefix.push_str(&format!("\nKeywords: {}", self.keywords.join(", ")));
        }
        let mut rows = Vec::with_capacity(chunks.len());
        let mut dimensions = None;
        for batch in chunks.chunks(32) {
            // Release the database connection before each remote request.
            let Ok(mut db) = pool.acquire().await else {
                return Outcome::Retry;
            };
            // A disabled provider must receive no subsequent batch. A rotated
            // credential is picked up even if the model key has not changed.
            let Ok(Some(active)) = configured_embeddings::current(&mut db).await else {
                return Outcome::Retry;
            };
            if active.key() != model.key() || !matches!(self.current(&mut db).await, Ok(Some(true))) {
                return Outcome::Retry;
            }
            drop(db);
            let inputs = batch
                .iter()
                .map(|chunk| match chunk.kind {
                    chunks::Kind::Body | chunks::Kind::Summary => {
                        format!("{prefix}\nSection: {}\n\n{}", chunk.path.join(" > "), chunk.text)
                    }
                    chunks::Kind::Plain if self.search_text.trim().is_empty() => prefix.clone(),
                    chunks::Kind::Plain => format!("{prefix}\n\n{}", chunk.text),
                })
                .collect();
            let Ok(vectors) = active.embed(encryption, inputs).await else {
                return Outcome::ProviderUnavailable;
            };
            if vectors.len() != batch.len() {
                return Outcome::Invalid;
            }
            for (chunk, vector) in batch.iter().zip(vectors) {
                if vector.is_empty()
                    || vector.len() > 16000
                    || vector.iter().any(|value| !value.is_finite())
                    || !vector.iter().any(|value| *value != 0.0)
                    || *dimensions.get_or_insert(vector.len()) != vector.len()
                {
                    return Outcome::Invalid;
                }
                let locator = match chunk.kind {
                    chunks::Kind::Body => Locator::Body {
                        start: chunk.start,
                        end: chunk.end,
                        path: chunk.path.clone(),
                    },
                    chunks::Kind::Summary => Locator::Summary,
                    chunks::Kind::Plain => Locator::Plain,
                };
                rows.push(Passage {
                    position: rows.len(),
                    text: chunk.text.clone(),
                    embedding: vector,
                    locator,
                });
            }
        }
        match dimensions {
            Some(size) => Outcome::Ready(rows, size as i32),
            None => Outcome::Invalid,
        }
    }

    async fn publish(
        &self,
        db: &mut PgConnection,
        model: &ConfiguredEmbedding,
        rows: &[Passage],
        dimensions: i32,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM public.memory_embedding_chunks WHERE item_id=$1")
            .bind(self.item_id)
            .execute(&mut *db)
            .await?;
        // Bound each JSON conversion while keeping the whole replacement atomic.
        for batch in rows.chunks(32) {
            sqlx::query(
                "INSERT INTO public.memory_embedding_chunks(item_id,source_fingerprint,model_key,model_code,
                 dimensions,chunk_index,text,locator,embedding)
             SELECT $1,$2,$3,$4,$5,c.position,c.text,c.locator,c.embedding::text::public.vector
             FROM jsonb_to_recordset($6) c(position integer,text text,locator jsonb,embedding jsonb)",
            )
            .bind(self.item_id)
            .bind(&self.semantic_fingerprint)
            .bind(model.key())
            .bind(model.code())
            .bind(dimensions)
            .bind(sqlx::types::Json(batch))
            .execute(&mut *db)
            .await?;
        }
        sqlx::query(
            "INSERT INTO public.memory_embedding_manifests(item_id,source_fingerprint,model_key,index_version,
                 dimensions,chunk_count,source_word_count,indexed_word_count)
             VALUES($1,$2,$3,$4,$5,$6,$7,$7)
             ON CONFLICT(item_id) DO UPDATE SET source_fingerprint=$2,model_key=$3,index_version=$4,
                 dimensions=$5,chunk_count=$6,source_word_count=$7,indexed_word_count=$7,indexed_at=now()",
        ).bind(self.item_id).bind(&self.semantic_fingerprint).bind(model.key()).bind(i32::from(INDEX_VERSION))
            .bind(dimensions).bind(rows.len() as i32).bind(self.search_text.split_whitespace().count() as i32)
            .execute(db).await?;
        Ok(())
    }

    async fn finish(
        &self,
        pool: &PgPool,
        model: &ConfiguredEmbedding,
        mut outcome: Outcome,
    ) -> Result<(), sqlx::Error> {
        let mut db = pool.begin().await?;
        // Never publish after forgetting, replacement, a new owner or an
        // intervening reclaim. Keep the claim and projection in one commit.
        let current = self.current(&mut db).await?;
        let owns = sqlx::query(
            "SELECT id FROM public.memory_automation_jobs WHERE id=$1 AND kind='semantic_index'
             AND status='running' AND locked_at=$2 FOR UPDATE",
        )
        .bind(self.id)
        .bind(self.locked_at)
        .fetch_optional(&mut *db)
        .await?;
        if owns.is_none() {
            return db.rollback().await;
        }
        if current.is_none() {
            outcome = Outcome::Current;
        } else if current != Some(true)
            || configured_embeddings::current_key(&mut db)
                .await?
                .is_none_or(|active| active != model.key())
        {
            outcome = Outcome::Retry;
        }
        let (status, error, delay, refund) = match outcome {
            Outcome::Ready(rows, dimensions) => {
                self.publish(&mut db, model, &rows, dimensions).await?;
                ("success", None, 0, 0)
            }
            Outcome::Current => ("success", None, 0, 0),
            Outcome::Retry => ("pending", None, 0, 1),
            Outcome::Invalid => (
                if self.attempts >= attempt_limit(&mut db).await? { "error" } else { "pending" },
                Some("Invalid semantic source or vector"),
                1_i32 << self.attempts.clamp(0, 8),
                0,
            ),
            Outcome::ProviderUnavailable => ("pending", Some("Embedding provider unavailable"), 300, 1),
        };
        sqlx::query(
            "UPDATE public.memory_automation_jobs SET status=$2,locked_at=NULL,last_error=$3,
                 attempts=greatest(0,attempts-$4),available_at=now()+$5::integer*interval '1 second',updated_at=now()
             WHERE id=$1",
        ).bind(self.id).bind(status).bind(error).bind(refund).bind(delay).execute(&mut *db).await?;
        db.commit().await
    }
}

fn attempts(value: Option<&str>) -> i32 {
    params::normalized_runtime_value(ATTEMPTS, value)
        .and_then(|value| value.parse::<i32>().ok())
        .unwrap_or(5)
        .max(1)
}

/// Never exhaust a retry budget or start an extra attempt using cached policy.
pub(super) async fn attempt_limit(db: &mut PgConnection) -> Result<i32, sqlx::Error> {
    let value = params::stored_value_in(db, ATTEMPTS).await?;
    Ok(attempts(value.as_deref()))
}

/// Discovery shares the two small public preferences across all three queues.
/// Read before taking a job connection, including on pools with a single slot.
pub(super) async fn automation_limits(pool: &PgPool) -> Result<(Duration, i32), sqlx::Error> {
    let settings = params::stored_values(pool, &[POLL, ATTEMPTS]).await?;
    let poll = params::normalized_runtime_value(POLL, settings.get(POLL).and_then(Option::as_deref))
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .unwrap_or(5.0)
        .clamp(0.5, 300.0);
    let idle = Duration::from_secs_f64(poll);
    let max = attempts(settings.get(ATTEMPTS).and_then(Option::as_deref));
    Ok((idle, max))
}

pub(super) async fn tick(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    shutdown: &CancellationToken,
    target: Option<Uuid>,
) -> Result<Option<Duration>, sqlx::Error> {
    static CLAIM: LazyLock<String> = LazyLock::new(|| statement(include_str!("indexing/claim.sql")));
    let (idle, max) = automation_limits(pool).await?;
    let mut db = pool.begin().await?;
    let Some(model) = configured_embeddings::current(&mut db).await? else {
        db.rollback().await?;
        return Ok(Some(idle));
    };
    let job = sqlx::query_as::<_, Job>(CLAIM.as_str())
        .bind(max)
        .bind(i32::from(INDEX_VERSION))
        .bind(model.key())
        .bind(target)
        .fetch_optional(&mut *db)
        .await?;
    let Some(mut job) = job else {
        db.commit().await?;
        return Ok(Some(idle));
    };
    // Reclaiming a timed-out lease resumes its existing attempt.
    if !job.reclaimed && job.attempts > 1 && job.attempts > attempt_limit(&mut db).await? {
        db.rollback().await?;
        params::invalidate(pool);
        return Ok(Some(Duration::ZERO));
    }
    db.commit().await?;
    // The existing five-minute recovery lease measures lost workers, not
    // provider latency. Extend only the exact claim this worker still owns.
    let mut stamp = job.locked_at;
    let outcome = {
        let work = job.build(pool, &model, encryption);
        tokio::pin!(work);
        loop {
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => break Outcome::Retry,
                result = &mut work => break result,
                _ = tokio::time::sleep(Duration::from_secs(60)) => {
                    let renewed = sqlx::query_scalar(
                        "UPDATE public.memory_automation_jobs
                            SET locked_at=clock_timestamp(),updated_at=clock_timestamp()
                          WHERE id=$1 AND kind='semantic_index' AND status='running' AND locked_at=$2
                          RETURNING locked_at",
                    )
                    .bind(job.id)
                    .bind(stamp)
                    .fetch_optional(pool)
                    .await?;
                    let Some(current) = renewed else { return Ok(Some(idle)) };
                    stamp = current;
                }
            }
        }
    };
    job.locked_at = stamp;
    let backoff = matches!(outcome, Outcome::ProviderUnavailable);
    job.finish(pool, &model, outcome).await?;
    Ok((!backoff).then_some(Duration::ZERO))
}

pub(crate) async fn serve(pool: PgPool, encryption: Option<Arc<Encryption>>, shutdown: CancellationToken) {
    tokio::join!(
        consume(&pool, encryption.as_deref(), &shutdown),
        super::projection::sources::serve(&pool, &shutdown),
        documents::serve(&pool, &shutdown),
        repair::serve(&pool, &shutdown)
    );
}

// Only idle queues wait for a notice. A successful claim drains the next
// item immediately, and a provider outage retains its full cooldown.
pub(super) async fn wait_for_jobs(
    pool: &PgPool,
    clock: &mut crate::app::signals::Clock,
    kinds: &[&str],
    poll: Duration,
) {
    if poll.is_zero() {
        return;
    }
    let next = sqlx::query_scalar::<_, Option<DateTime<Utc>>>(
        "SELECT min(CASE WHEN status='pending' THEN available_at
                     WHEN kind IN ('work_capture','consolidate') THEN updated_at+interval '25 minutes'
                     ELSE locked_at+interval '5 minutes' END)
         FROM public.memory_automation_jobs WHERE kind=ANY($1)
           AND (status='pending' AND available_at>now() OR status='running')",
    ).bind(kinds).fetch_one(pool).await;
    clock.idle(poll);
    // A notice just before a retry must not restart a full polling period.
    // Keep the normal delay for an expired lease still held by another writer.
    match next {
        Ok(Some(at)) => clock.after((at - Utc::now()).to_std().unwrap_or(poll)),
        other => clock.deadline(other),
    }
    clock.tick().await;
}

async fn consume(pool: &PgPool, encryption: Option<&Encryption>, shutdown: &CancellationToken) {
    let mut clock = crate::app::signals::MEMORY_INDEX.clock(Duration::from_secs(5));
    clock.tick().await;
    while !shutdown.is_cancelled() {
        let wait = match tick(pool, encryption, shutdown, None).await {
            Ok(Some(wait)) => {
                tokio::select! {
                    _ = shutdown.cancelled() => break,
                    _ = wait_for_jobs(pool, &mut clock, &["semantic_index"], wait) => continue,
                }
            }
            Ok(None) => Duration::from_secs(300),
            Err(error) => {
                // A native server can start before its first synchronization.
                if error.as_database_error().and_then(|e| e.code()).as_deref() != Some("42P01") {
                    tracing::warn!("Memory semantic index database operation failed");
                }
                Duration::from_secs(5)
            }
        };
        tokio::select! {
            _ = shutdown.cancelled() => break,
            _ = tokio::time::sleep(wait) => {}
        }
    }
}
