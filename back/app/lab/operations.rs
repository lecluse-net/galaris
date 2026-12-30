//! Detached Lab commands. No row lock spans inference. The execution marker
//! survives the lease and prevents a second potentially billable submission.
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{Acquire, PgConnection, Postgres, Transaction};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    datasets::{runs::analysis, synthetic},
    work,
    worker::interactive,
};
use crate::core::{
    http::{ApiError, AppState},
    params::crypto::Encryption,
};

mod access;
#[cfg(test)]
#[path = "tests/operations/mod.rs"]
mod tests;

pub(super) use access::authorized;
type Tx<'a> = Transaction<'a, Postgres>;

pub(super) struct Execution {
    pub id: Uuid,
    pub lease: Uuid,
    pub agent: i32,
    pub user: i32,
    pub input: Value,
    pub model: Value,
}

#[derive(sqlx::FromRow)]
struct Operation {
    id: Uuid,
    agent_id: i32,
    work_id: Option<Uuid>,
    input: Value,
    dispatch: Value,
    checkpoint: Value,
    authority: Value,
    status: String,
    output: Option<Value>,
    error: Option<Value>,
    authorization_settled: bool,
    lease_token: Uuid,
}

impl Operation {
    fn terminal(&self) -> bool {
        matches!(self.status.as_str(), "cancelled" | "success" | "error")
    }

    fn set(&mut self, status: &str, error: Option<Value>) {
        self.status = status.to_owned();
        self.output = None;
        self.error = error;
    }

    fn failure(&mut self) {
        const MESSAGE: &str = "Lab operation failed; inspect the correlated inference or start a corrected operation.";
        self.checkpoint["failure"] = json!(MESSAGE);
        self.checkpoint["deadline"] = json!(Utc::now());
        self.set(
            "error",
            Some(json!({"code":"lab_operation_failed","message":MESSAGE})),
        );
    }

    fn revoked(&mut self) {
        self.set(
            "error",
            Some(json!({"code":"authorization_unavailable",
            "message":"The operation authorization is no longer available"})),
        );
    }

    fn success(&mut self, result: Uuid) {
        self.set("success", None);
        self.output = Some(json!({"result_id":result,"operation_id":self.id}));
    }

    async fn recover(&mut self, db: &mut PgConnection) -> Result<bool, sqlx::Error> {
        if self.terminal() {
            return Ok(true);
        }
        let saved = sqlx::query_as::<_, (Uuid, bool)>(
            "SELECT id,deleted_at IS NULL FROM public.lab_operation_results
            WHERE operation_id=$1 FOR SHARE",
        )
        .bind(self.id)
        .fetch_optional(db)
        .await?;
        let active = self.checkpoint["deadline"]
            .as_str()
            .and_then(|v| v.parse::<DateTime<Utc>>().ok())
            .is_some_and(|t| t > Utc::now());
        if let Some((result, true)) = saved {
            self.success(result);
        } else if saved.is_some() {
            // A retired receipt still proves the model was already used.
            self.failure();
        } else if let Some(message) = self.checkpoint["failure"]
            .as_str()
            .filter(|s| !s.is_empty())
        {
            self.set(
                "error",
                Some(json!({"code":"lab_operation_failed","message":message})),
            );
        } else if self.checkpoint["cancel_requested"] == true || self.status == "cancelling" {
            self.set(if active { "cancelling" } else { "cancelled" }, None);
        } else if !self.checkpoint["execution"].is_null()
            || matches!(self.status.as_str(), "running" | "unknown")
        {
            if active {
                self.set("running", None);
            } else {
                self.set("unknown",Some(json!({"code":"lab_execution_uncertain",
                    "message":"Worker interrupted; no automatic repeat of a potentially billed inference. Inspect before starting a new operation."})));
            }
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    async fn save(&self, db: &mut PgConnection, release: bool) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE public.lab_operations SET status=$3,output=$4,error=$5,checkpoint=$6,
                      dispatch=$7, authorization_settled=$8, updated_at=clock_timestamp(),
                      lease_token=CASE WHEN $9 THEN NULL ELSE lease_token END,
                      lease_expires_at=CASE WHEN $9 THEN NULL ELSE lease_expires_at END
                     WHERE id=$1 AND lease_token=$2",
        )
        .bind(self.id)
        .bind(self.lease_token)
        .bind(&self.status)
        .bind(&self.output)
        .bind(&self.error)
        .bind(&self.checkpoint)
        .bind(&self.dispatch)
        .bind(self.authorization_settled)
        .bind(release)
        .execute(db)
        .await?;
        Ok(())
    }

    async fn finish(&mut self, tx: &mut Tx<'_>, key: &Encryption) -> Result<(), sqlx::Error> {
        if self.terminal() && !self.authorization_settled {
            self.authorization_settled = access::settle(tx, key, self).await?;
        }
        self.save(tx, true).await
    }
}

enum Prepared {
    Expected(Value),
    Dataset(synthetic::Prepared),
    Run(analysis::Prepared),
    Work(work::analysis::Prepared),
}

impl Execution {
    async fn execute(&self, state: &AppState) -> Result<Prepared, ApiError> {
        match self.input["action"].as_str() {
            Some("lab_expected_generate") => interactive::expected_operation(state, self)
                .await
                .map(Prepared::Expected),
            Some("lab_dataset_generate") => synthetic::operation(state, self)
                .await
                .map(Prepared::Dataset),
            Some("lab_run_analyze") => analysis::operation(state, self).await.map(Prepared::Run),
            Some("lab_work_analyze") => work::analysis::operation(state, self)
                .await
                .map(Prepared::Work),
            _ => unreachable!("checked operation action"),
        }
    }

    async fn publish(&self, tx: &mut Tx<'_>, staged: Prepared) -> Result<Value, ApiError> {
        match staged {
            Prepared::Expected(output) => interactive::publish_expected(tx, self, output).await,
            Prepared::Dataset(data) => synthetic::publish_operation(tx, self, data).await,
            Prepared::Run(data) => analysis::publish_operation(tx, self, data).await,
            Prepared::Work(data) => work::analysis::publish_operation(tx, self, data).await,
        }
    }
}

async fn claim(tx: &mut Tx<'_>, only: Option<Uuid>) -> Result<Option<Operation>, sqlx::Error> {
    sqlx::query_as(
        "WITH candidate AS (
            SELECT o.id FROM public.lab_operations o
            WHERE ($1::uuid IS NULL OR o.id=$1)
             AND (status NOT IN ('success','error','cancelled') OR
                (NOT authorization_settled AND dispatch->>'authorization_permit' IS NOT NULL))
             AND (lease_expires_at IS NULL OR lease_expires_at<clock_timestamp())
             AND (
                 -- Receipt recovery never authorizes another model call.
                 status IN ('success','error','cancelled','cancelling','running')
                 -- Once uncertainty is recorded, only new evidence can resolve it.
                 OR (status='unknown' AND error->>'code' IS DISTINCT FROM 'lab_execution_uncertain')
                 OR (status<>'unknown' AND checkpoint->>'execution' IS NOT NULL)
                 OR checkpoint->>'cancel_requested'='true'
                 OR coalesce(checkpoint->>'failure','')<>''
                 OR EXISTS(SELECT FROM public.lab_operation_results r
                           WHERE r.operation_id=o.id)
                 -- Other origins require their own live lifecycle guards.
                 OR (status IN ('queued','waiting') AND work_id IS NULL
                   AND input->>'runtime'='internal'
                   AND authority->>'source_kind' IS NULL AND authority->>'source_id' IS NULL
                   AND authority->>'api_token_label' IS NULL
                   AND coalesce(authority->>'messenger_origin','false')='false'
                   AND NOT EXISTS(SELECT FROM public.service_action_authorizations a
                        WHERE a.id=CASE WHEN pg_input_is_valid(o.dispatch->>'authorization_permit','uuid')
                                  THEN (o.dispatch->>'authorization_permit')::uuid END
                          AND (a.runtime_grant_id IS NOT NULL OR a.runtime_grant_ref IS NOT NULL
                               OR a.context_key NOT LIKE 'principal:%'))))
            ORDER BY updated_at,id LIMIT 1 FOR UPDATE SKIP LOCKED)
         UPDATE public.lab_operations o SET lease_token=gen_random_uuid(),
            lease_expires_at=clock_timestamp()+interval '1500 seconds'
         FROM candidate c WHERE o.id=c.id RETURNING o.*",
    )
    .bind(only)
    .fetch_optional(&mut **tx)
    .await
}

// A slow provider does not expire an operation. Only its current owner may
// extend the lease. Losing it or observing cancellation stops the wait.
async fn renew(db: &mut PgConnection, id: Uuid, lease: Uuid) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE public.lab_operations
         SET lease_expires_at=clock_timestamp()+interval '1500 seconds'
         WHERE id=$1 AND lease_token=$2 AND lease_expires_at>clock_timestamp()
           AND status='running' AND checkpoint->>'cancel_requested' IS DISTINCT FROM 'true'",
    )
    .bind(id)
    .bind(lease)
    .execute(db)
    .await?;
    Ok(result.rows_affected() == 1)
}

async fn keep_lease(state: &AppState, id: Uuid, lease: Uuid) -> Result<(), sqlx::Error> {
    loop {
        tokio::time::sleep(super::worker::HEARTBEAT).await;
        let mut db = state.pool.acquire().await?;
        if !renew(&mut db, id, lease).await? {
            return Ok(());
        }
    }
}

pub(super) async fn tick(state: &AppState, only: Option<Uuid>) -> Result<bool, sqlx::Error> {
    let Some(key) = state.encryption.as_deref() else {
        return Ok(false);
    };
    let mut tx = state.pool.begin().await?;
    let Some(mut row) = claim(&mut tx, only).await? else {
        return Ok(false);
    };
    if row.recover(&mut tx).await? {
        row.finish(&mut tx, key).await?;
        tx.commit().await?;
        return Ok(true);
    }
    let Some(op) = access::start(&mut tx, key, &mut row).await? else {
        row.finish(&mut tx, key).await?;
        tx.commit().await?;
        return Ok(true);
    };
    row.set("running", None);
    row.checkpoint["execution"] = json!("started");
    row.save(&mut tx, false).await?;
    tx.commit().await?;

    let result = tokio::select! {
        result = op.execute(state) => Some(result),
        stopped = keep_lease(state, op.id, op.lease) => {
            stopped?;
            None
        }
    };
    let mut tx = state.pool.begin().await?;
    let Some(mut row) = sqlx::query_as::<_, Operation>(
        "SELECT * FROM public.lab_operations
        WHERE id=$1 AND lease_token=$2 AND lease_expires_at>clock_timestamp() FOR UPDATE",
    )
    .bind(op.id)
    .bind(op.lease)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(true);
    };
    if row.terminal() {
        // A terminal receipt always wins over a late provider response.
    } else if row.checkpoint["cancel_requested"] == true || row.status == "cancelling" {
        row.checkpoint["deadline"] = json!(Utc::now());
        row.set("cancelled", None);
    } else if result.is_none() {
        row.recover(&mut tx).await?;
    } else if row.agent_id != op.agent
        || row.input != op.input
        || !access::current(&mut tx, Some(key), &row, op.user).await?
    {
        row.revoked();
    } else if let Some(Ok(staged)) = result {
        // All domain writes share the receipt transaction, even if a command
        // fails after persisting part of its draft.
        let mut savepoint = tx.begin().await?;
        match op.publish(&mut savepoint, staged).await {
            Ok(payload) => {
                let saved = sqlx::query_scalar(
                    "INSERT INTO public.lab_operation_results(id,operation_id,payload)
                    VALUES(gen_random_uuid(),$1,$2) RETURNING id",
                )
                .bind(row.id)
                .bind(payload)
                .fetch_one(&mut *savepoint)
                .await?;
                savepoint.commit().await?;
                row.success(saved);
            }
            Err(_) => {
                savepoint.rollback().await?;
                row.failure();
            }
        }
    } else {
        row.failure();
    }
    row.finish(&mut tx, key).await?;
    tx.commit().await?;
    Ok(true)
}

pub(crate) async fn serve(
    state: AppState,
    shutdown: CancellationToken,
    schedule: super::scheduler::Schedule,
) {
    schedule.run(shutdown, async || {
        match tick(&state, None).await {
            Ok(processed) => processed,
            Err(_) => {
                tracing::warn!("Lab operation awaits recovery");
                true
            }
        }
    }).await;
}
