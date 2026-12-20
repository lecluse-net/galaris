//! Ephemeral PDF preparation. No transaction or provider slot survives
//! conversion. A restart can rebuild the plan but cannot resubmit a paid batch.
use super::*;
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub(super) struct Pages {
    pub batches: Vec<String>,
    units: usize,
    digest: String,
}

fn plan(pages: Vec<String>) -> Result<Pages, InferenceError> {
    if pages.iter().all(|s| s.trim().is_empty()) {
        return Err(INVALID);
    }
    let units = pages.len();
    let mut batches = Vec::new();
    let mut batch = String::new();
    let mut size = 0;
    for (number, text) in pages.into_iter().enumerate() {
        let label = format!("[Source physical page {}]\n", number + 1);
        let mut chars = text.chars();
        loop {
            let piece: String = chars.by_ref().take(BATCH).collect();
            let added = label.len() + piece.chars().count() + 1;
            if size + added > 80000 {
                batches.push(std::mem::take(&mut batch));
                size = 0;
            }
            batch.push_str(&label);
            batch.push_str(&piece);
            batch.push('\n');
            size += added;
            if chars.as_str().is_empty() {
                break;
            }
        }
    }
    batches.push(batch);
    let digest = hex::encode(Sha256::digest(
        serde_json::to_vec(&batches).map_err(|_| INVALID)?,
    ));
    Ok(Pages {
        batches,
        units,
        digest,
    })
}

struct Cached {
    run: Uuid,
    source: String,
    pages: Arc<Pages>,
    until: Instant,
}

// Keep at most one bounded document in the worker. A cache hit never
// replaces the source checks at reservation, physical admission or publication.
#[derive(Clone, Default)]
pub(crate) struct Cache(Arc<Mutex<Option<Cached>>>);
impl Cache {
    pub(super) fn expire(&self) {
        if let Ok(mut slot) = self.0.lock() {
            slot.take_if(|entry| entry.until <= Instant::now());
        }
    }
    pub(super) fn remove(&self, id: Uuid) {
        if let Ok(mut slot) = self.0.lock() {
            slot.take_if(|entry| entry.run == id);
        }
    }
}

impl Run {
    pub(super) fn needs_pages(&self) -> bool {
        !self.authority["published_pdf"].is_null()
            && self.checkpoint["pending_inference"].is_null()
            && (self.checkpoint["batch_count"].is_null()
                || self.checkpoint["batch_count"] != self.checkpoint["completed_batches"])
    }

    pub(super) async fn prepare<'a>(
        &mut self,
        mut tx: Tx<'a>,
        pool: &sqlx::PgPool,
        cache: &Cache,
    ) -> Result<Option<(Tx<'a>, Option<Arc<Pages>>)>, InferenceError> {
        let source = self.authority["source_sha256"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let cached = cache.0.lock().ok().and_then(|slot| {
            slot.as_ref()
                .filter(|v| v.run == self.id && v.source == source)
                .map(|v| v.pages.clone())
        });
        let pages = if let Some(hit) = cached {
            hit
        } else {
            let lease = Uuid::new_v4();
            sqlx::query("UPDATE llm_document_analyses SET lease_token=$2,lease_expires_at=clock_timestamp()+interval '90 seconds' WHERE id=$1")
                .bind(self.id).bind(lease).execute(&mut *tx).await.map_err(storage)?;
            tx.commit().await.map_err(storage)?;
            let result = self.convert(pool, lease).await;
            tx = pool.begin().await.map_err(storage)?;
            let active:Option<String>=sqlx::query_scalar("SELECT status FROM llm_document_analyses
                WHERE id=$1 AND lease_token=$2 AND lease_expires_at>clock_timestamp() AND checkpoint=$3
                AND input=$4 AND authority=$5 AND agent_id=$6 AND dispatch->>'owner'='rust'
                AND status IN ('queued','running') FOR UPDATE")
                .bind(self.id).bind(lease).bind(&self.checkpoint).bind(&self.input).bind(&self.authority).bind(self.agent_id)
                .fetch_optional(&mut *tx).await.map_err(storage)?;
            if active.is_none() {
                let released = sqlx::query(
                    "UPDATE llm_document_analyses SET lease_token=NULL,lease_expires_at=NULL
                    WHERE id=$1 AND lease_token=$2 AND status='cancelling'",
                )
                .bind(self.id)
                .bind(lease)
                .execute(&mut *tx)
                .await
                .map_err(storage)?;
                if released.rows_affected() != 0 {
                    crate::core::websocket::notify(&mut tx, "analysis.wake", None, Value::Null)
                        .await.map_err(storage)?;
                }
                tx.commit().await.map_err(storage)?;
                return Ok(None);
            }
            let Ok(prepared) = result else {
                sqlx::query("UPDATE llm_document_analyses SET status='error',lease_token=NULL,lease_expires_at=NULL,
                    updated_at=clock_timestamp(),authorization_settled=true,output=$2,error=$3 WHERE id=$1")
                    .bind(self.id).bind(json!({"complete":false}))
                    .bind(json!({"code":"document_preparation_failed","message":"The PDF is unavailable or has no extractable text.","phase":"preparation"}))
                    .execute(&mut *tx).await.map_err(storage)?;
                tx.commit().await.map_err(storage)?;
                return Ok(None);
            };
            Arc::new(prepared)
        };
        if self.checkpoint["plan_digest"].is_null() && self.checkpoint["completed_batches"] == 0 {
            self.checkpoint["plan_digest"] = json!(pages.digest);
            self.checkpoint["physical_pages"] = json!(pages.units);
            self.checkpoint["batch_count"] = json!(pages.batches.len());
        }
        if self.checkpoint["plan_digest"] != pages.digest
            || self.checkpoint["batch_count"] != pages.batches.len()
        {
            return Ok(Some((tx, None)));
        }
        if let Ok(mut slot) = cache.0.lock() {
            *slot = Some(Cached {
                run: self.id,
                source,
                pages: pages.clone(),
                until: Instant::now() + Duration::from_secs(300),
            });
        }
        Ok(Some((tx, Some(pages))))
    }

    #[cfg(target_os = "linux")]
    async fn convert(&self, pool: &sqlx::PgPool, lease: Uuid) -> Result<Pages, InferenceError> {
        let mut tx = pool.begin().await.map_err(storage)?;
        let (live, Source::Pdf(file)) = material(&mut tx, self.agent_id, &self.input).await? else {
            return Err(DENIED);
        };
        if live != self.authority {
            return Err(DENIED);
        }
        let root = crate::core::storage::configured_file_root().ok_or(DENIED)?;
        let bytes = crate::core::storage::read_immutable_file(&mut tx, &root, file)
            .await
            .map_err(|_| DENIED)?;
        tx.commit().await.map_err(storage)?;
        // Subscribe before checking ownership. A cancellation during extraction
        // wakes this converter, which still verifies its own lease in SQL.
        let mut control = crate::app::signals::PDF_CANCEL.clock(Duration::from_millis(250));
        let cancel = tokio_util::sync::CancellationToken::new();
        let pending = crate::app::image::pdf::extract_text(bytes, &cancel);
        tokio::pin!(pending);
        loop {
            tokio::select! {
                result=&mut pending=>return plan(result.map_err(|_|INVALID)?),
                _ = control.tick() => {
                    // Cancellation emits analysis.cancel. The lease is the only
                    // other deadline while this converter owns the row.
                    let remaining = sqlx::query_scalar::<_, i64>(
                        "SELECT ceil(1000*extract(epoch FROM lease_expires_at-clock_timestamp()))::bigint
                         FROM llm_document_analyses WHERE id=$1 AND lease_token=$2
                           AND lease_expires_at>clock_timestamp() AND status IN ('queued','running')",
                    )
                    .bind(self.id).bind(lease).fetch_optional(pool).await.map_err(storage)?;
                    if let Some(ms) = remaining.filter(|ms| *ms > 0) {
                        control.after(Duration::from_millis(ms as u64));
                    } else {
                        cancel.cancel();
                        let _=pending.await;
                        return Err(InferenceError::Cancelled)
                    }
                }
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    async fn convert(&self, _: &sqlx::PgPool, _: Uuid) -> Result<Pages, InferenceError> {
        Err(DENIED)
    }
}
