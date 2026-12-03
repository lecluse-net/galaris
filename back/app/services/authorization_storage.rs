//! Durable settlement and maintenance of one-use service authorizations.

use std::io::{BufRead, Write};

use fernet::Fernet;
use galaris_database::{Connection, Error, Postgres, Settings, Transaction, query, query_scalar};
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{authorization_outbox, deferred_authority};

const MAX_RECEIPT_BYTES: usize = 1024 * 1024;
const SETTLE: &str = "
    UPDATE public.service_action_authorizations
    SET status = $2, finished_at = clock_timestamp(),
        encrypted_arguments = CASE WHEN $2 = 'outcome_unknown' THEN encrypted_arguments ELSE NULL END,
        encrypted_receipt = coalesce($5, encrypted_receipt)
    WHERE id = $1::text::uuid
      AND (status = 'executing' OR (status = 'outcome_unknown' AND $2 <> 'outcome_unknown' AND $3))
      AND (NOT dispatch_expected OR $4 OR $2 <> 'completed')
    RETURNING coalesce(decision_source, 'unknown')::text";

// Each candidate is locked and checked before it can be changed. Concurrent
// settlements cannot be overwritten by a stale batch and busy rows are left
// for the next sweep. Tie-breakers keep progress deterministic.
const EXPIRE: &str = "
    WITH candidates AS (
        SELECT id FROM public.service_action_authorizations
        WHERE status IN ('pending', 'approved') AND expires_at <= $1::text::timestamptz
        ORDER BY expires_at, id LIMIT 200 FOR NO KEY UPDATE SKIP LOCKED
    )
    UPDATE public.service_action_authorizations a
    SET status = 'expired', encrypted_arguments = NULL, notification_due_at = NULL,
        wake_due_at = $1::text::timestamptz, finished_at = $1::text::timestamptz
    FROM candidates WHERE a.id = candidates.id";
const CLASSIFY: &str = "
    WITH candidates AS (
        SELECT id FROM public.service_action_authorizations
        WHERE status = 'executing' AND claimed_at < $1::text::timestamptz - interval '24 hours'
        ORDER BY claimed_at, id LIMIT 200 FOR NO KEY UPDATE SKIP LOCKED
    )
    UPDATE public.service_action_authorizations a
    SET status = 'outcome_unknown', finished_at = $1::text::timestamptz
    FROM candidates WHERE a.id = candidates.id";
const RETAIN: &str = "
    WITH candidates AS (
        SELECT id FROM public.service_action_authorizations
        WHERE status IN ('completed', 'failed', 'denied', 'expired', 'invalidated')
          AND finished_at < $1::text::timestamptz - interval '2160 hours'
          AND (encrypted_arguments IS NOT NULL OR encrypted_receipt IS NOT NULL OR preview <> '')
        ORDER BY finished_at, id LIMIT 200 FOR NO KEY UPDATE SKIP LOCKED
    )
    UPDATE public.service_action_authorizations a
    SET encrypted_arguments = NULL, encrypted_receipt = NULL, preview = ''
    FROM candidates WHERE a.id = candidates.id";

#[derive(Deserialize)]
struct Start {
    database: Settings,
    key: String,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Completed,
    Failed,
    OutcomeUnknown,
}

impl Outcome {
    fn label(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::OutcomeUnknown => "outcome_unknown",
        }
    }
}

async fn settle_in(
    tx: &mut Transaction<'_, Postgres>,
    id: &str,
    outcome: Outcome,
    deferred: bool,
    submitted_receipt: bool,
    encrypted_receipt: Option<String>,
) -> Result<Option<String>, Error> {
    query_scalar(SETTLE)
        .bind(id)
        .bind(outcome.label())
        .bind(submitted_receipt)
        .bind(deferred)
        .bind(encrypted_receipt)
        .fetch_optional(&mut **tx)
        .await
}

/// Finish a removed Process's deferred authorization without supplying new evidence.
/// An existing receipt is kept and an uncertain outcome cannot be settled by retirement.
pub async fn settle_retired_process(
    tx: &mut Transaction<'_, Postgres>,
    id: &str,
    succeeded: bool,
) -> Result<(), Error> {
    let outcome = if succeeded {
        Outcome::Completed
    } else {
        Outcome::Failed
    };
    settle_in(tx, id, outcome, true, false, None).await?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
enum Request {
    Settle {
        id: String,
        outcome: Outcome,
        deferred: bool,
        submitted_receipt: bool,
        receipt: Option<String>,
    },
    Maintain {
        now: String,
    },
    ReserveDispatch {
        id: String,
        fingerprint: String,
    },
    ReleaseDispatch {
        id: String,
    },
    ClaimDispatch {
        id: String,
        agent: i32,
        payload: String,
        continuation: bool,
        proof: Option<deferred_authority::Proof>,
    },
    Outbox {
        work: authorization_outbox::Work,
    },
}

async fn execute(
    tx: &mut Transaction<'_, Postgres>,
    key: &Fernet,
    request: Request,
) -> Result<Value, Error> {
    match request {
        Request::Settle {
            id,
            outcome,
            deferred,
            submitted_receipt,
            receipt,
        } => {
            let encrypted = receipt
                .as_deref()
                .filter(|value| submitted_receipt && value.len() <= MAX_RECEIPT_BYTES)
                .map(|value| key.encrypt(value.as_bytes()));
            let source = settle_in(tx, &id, outcome, deferred, submitted_receipt, encrypted).await?;
            Ok(json!({"kind":"settled","decision_source":source}))
        }
        Request::Maintain { now } => {
            for statement in [EXPIRE, CLASSIFY, RETAIN] {
                query(statement).bind(&now).execute(&mut **tx).await?;
            }
            let backlog: i64 = query_scalar(
                "SELECT count(*) FROM public.service_action_authorizations
                 WHERE status IN ('pending', 'approved', 'executing', 'outcome_unknown')",
            )
            .fetch_one(&mut **tx)
            .await?;
            Ok(json!({"kind":"maintained","backlog":backlog}))
        }
        Request::ReserveDispatch { id, fingerprint } => {
            let changed = query(
                "UPDATE public.service_action_authorizations
                 SET dispatch_expected = true, deferred_payload_fingerprint = $2
                 WHERE id = $1::text::uuid AND status = 'executing' AND NOT dispatch_expected",
            )
            .bind(id)
            .bind(fingerprint)
            .execute(&mut **tx)
            .await?
            .rows_affected()
                != 0;
            Ok(json!({"kind":"reserved","changed":changed}))
        }
        Request::ReleaseDispatch { id } => {
            query(
                "UPDATE public.service_action_authorizations SET dispatch_claimed_at = NULL
                 WHERE id = $1::text::uuid AND status = 'executing' AND dispatch_expected
                   AND dispatch_claimed_at IS NOT NULL",
            )
            .bind(id)
            .execute(&mut **tx)
            .await?;
            Ok(json!({"kind":"released"}))
        }
        Request::ClaimDispatch {
            id,
            agent,
            payload,
            continuation,
            proof,
        } => {
            let state =
                deferred_authority::claim(tx, &id, agent, &payload, continuation, proof).await?;
            Ok(json!({"kind":"claimed","state":state}))
        }
        Request::Outbox { work } => authorization_outbox::execute(tx, work).await,
    }
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let start: Start = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid Service authorization storage configuration")?;
    let key = Fernet::new(&start.key).ok_or("invalid Service authorization storage key")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not start Service authorization storage")?;
    let mut db = match runtime.block_on(
        start
            .database
            .connect_for_write("galaris-service-authorization"),
    ) {
        Ok(db) => db,
        Err(message) => {
            send(output, json!({"kind":"error","message":message}))?;
            return Ok(());
        }
    };
    send(output, json!({"kind":"ready"}))?;
    while !input
        .fill_buf()
        .map_err(|_| "could not read Service authorization request")?
        .is_empty()
    {
        let request: Request = serde_json::from_value(receive(input)?)
            .map_err(|_| "invalid Service authorization request")?;
        let result = runtime.block_on(async {
            let mut tx = db.begin().await?;
            match execute(&mut tx, &key, request).await {
                Ok(frame) => {
                    tx.commit().await?;
                    Ok(frame)
                }
                Err(error) => {
                    let _ = tx.rollback().await;
                    Err(error)
                }
            }
        });
        match result {
            Ok(frame) => send(output, frame)?,
            Err(error) => {
                send(
                    output,
                    json!({"kind":"error","message":start.database.diagnostic(&error)}),
                )?;
                return Ok(());
            }
        }
    }
    Ok(())
}
