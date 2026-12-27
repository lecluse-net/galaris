//! One receipt per foreground maintenance request. Synchronous effects and
//! their final outcome share a commit. Rendering needs a visible lease first.
use crate::{
    app::dream::events::{Batch, Context},
    core::{events::Fact, http::ApiError},
};
use serde_json::json;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

pub(crate) struct Manual {
    item: Uuid,
    agent: i32,
    user: i32,
    action: String,
}

pub(crate) enum ManualState {
    Thumbnail { seconds: f64 },
    Analysis { seconds: f64 },
    Applied(i32),
    Failed,
}

impl Manual {
    // Keep the historical per-item lock ahead of all grant and sharing locks.
    // Defer reporting a conflict until the actor has proved access.
    pub(crate) async fn try_lock(
        db: &mut PgConnection,
        item: Uuid,
        agent: i32,
        user: i32,
        action: &str,
    ) -> Result<Option<Self>, sqlx::Error> {
        let lock = (item.as_u128() % (i64::MAX as u128)) as i64;
        let acquired: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
            .bind(lock)
            .fetch_one(db)
            .await?;
        Ok(acquired.then(|| Self {
            item,
            agent,
            user,
            action: action.to_owned(),
        }))
    }

    // Use a new statement snapshot after acquiring the lock. A thumbnail may
    // have committed its lease while this request was entering the transaction.
    pub(crate) async fn busy(&self, db: &mut PgConnection) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.dream_receipts
             WHERE starts_with(mechanism_key,'manual.memory.') AND starts_with(subject_id,$1)
               AND status='running' AND lease_expires_at>clock_timestamp())",
        )
        .bind(format!("{}:", self.item))
        .fetch_one(db)
        .await
    }

    pub(crate) async fn commit(
        self,
        mut tx: Transaction<'_, Postgres>,
        context: Context,
        state: ManualState,
    ) -> Result<Uuid, ApiError> {
        let id = Uuid::new_v4();
        let (status, count, error, lease) = match state {
            ManualState::Thumbnail { seconds } | ManualState::Analysis { seconds } => {
                ("running", 0, None, Some(seconds + 30.0))
            }
            ManualState::Applied(count) => ("success", count, None, None),
            ManualState::Failed => ("error", 0, Some("MemoryMaintenanceError"), None),
        };
        sqlx::query(
            "INSERT INTO public.dream_receipts
             (id,mechanism_key,subject_kind,subject_id,attempts,prepared_payload,
              status,result_count,last_error,lease_expires_at,updated_at)
             VALUES($1,$2,'memory_item',$3,1,$4,$5,$6,$7,
                 clock_timestamp()+$8::float8 * interval '1 second',
                 CASE WHEN $8 IS NULL THEN clock_timestamp() ELSE now() END)",
        )
        .bind(id)
        .bind(format!("manual.memory.{}", self.action))
        .bind(format!("{}:{}", self.item, Uuid::new_v4()))
        .bind(json!({
            "item_id": self.item, "agent_id": self.agent,
            "user_id": self.user, "action": self.action,
        }))
        .bind(status)
        .bind(count)
        .bind(error)
        .bind(lease)
        .execute(&mut *tx)
        .await?;
        let mut batch = Batch::new(context);
        batch.run_fact(Fact::DreamManualRequested, id, id);
        batch.commit(tx).await?;
        Ok(id)
    }

    /// The caller commits a successful receipt in the same transaction as
    /// the Memory revision. A late reply cannot overwrite a terminal result.
    pub(crate) async fn finish_analysis(
        db: &mut PgConnection,
        receipt: Uuid,
        success: bool,
    ) -> Result<bool, sqlx::Error> {
        let changed = sqlx::query(
            "UPDATE public.dream_receipts SET status=CASE WHEN $2 THEN 'success' ELSE 'error' END,
               result_count=CASE WHEN $2 THEN 1 ELSE 0 END,
               last_error=CASE WHEN NOT $2 THEN 'MemoryAnalysisError' END,
               cost=(SELECT coalesce(sum(cost),0) FROM public.llm_calls WHERE correlation_ref=$3),
               updated_at=clock_timestamp(),lease_expires_at=NULL
             WHERE id=$1 AND mechanism_key IN ('manual.memory.describe','manual.memory.read_document')
               AND status='running' AND (NOT $2 OR lease_expires_at>clock_timestamp())",
        )
        .bind(receipt)
        .bind(success)
        .bind(format!("dream-receipt:{receipt}"))
        .execute(db)
        .await?;
        Ok(changed.rows_affected() == 1)
    }

    pub(crate) async fn finish_thumbnail(
        pool: &PgPool,
        receipt: Uuid,
        success: bool,
    ) -> Result<bool, sqlx::Error> {
        let changed = sqlx::query(
            "UPDATE public.dream_receipts SET status=CASE WHEN $2 THEN 'success' ELSE 'error' END,
               result_count=CASE WHEN $2 THEN 1 ELSE 0 END,
               last_error=CASE WHEN NOT $2 THEN 'ThumbnailError' END,
               updated_at=clock_timestamp(),lease_expires_at=NULL
             WHERE id=$1 AND mechanism_key='manual.memory.thumbnail' AND status='running'",
        )
        .bind(receipt)
        .bind(success)
        .execute(pool)
        .await?;
        Ok(changed.rows_affected() == 1)
    }
}
