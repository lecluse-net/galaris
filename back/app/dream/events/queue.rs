//! Durable local effects only. All claims share the standalone Dream election.
use super::{CHANGED, FILES, GAINED, GRANTED, GRANT_CHANGED, MAIL, MONITOR, REVOKED};
use crate::core::websocket;
use serde_json::{Value, json};
use crate::app::file_share::{self, pdf_insights};
use crate::core::http::ApiError;
use sqlx::{Connection, PgConnection, Postgres, Transaction};
use std::sync::LazyLock;
use uuid::Uuid;

mod inspection;
pub(super) use inspection::{Trace, View, Window};

pub(in crate::app::dream) const KEY: &str = "events.delivery";

// Expand the small registry once. Old revisions have no observe_only field.
// The original priority remains pinned when a deferred rule is reprioritized.
pub(super) const ACTIVE: &str = "
    active AS MATERIALIZED (
        SELECT rule.key, rule.event, rule.source, rule.connection_id, jsonb_array_elements_text(rule.actions) AS action
        FROM (SELECT rules FROM dream_event_rulesets ORDER BY id DESC LIMIT 1) latest
        CROSS JOIN LATERAL jsonb_to_recordset(latest.rules)
            AS rule(key text, event text, source text, actions jsonb, level text, enabled bool, observe_only bool, connection_id integer)
        WHERE rule.enabled AND rule.observe_only IS NOT TRUE AND rule.level IN ('high','normal','low')
    )";

pub(super) const ELIGIBLE: &str = "EXISTS (
    SELECT FROM active r WHERE r.key=d.rule_key AND r.event=e.event_type
        AND r.action=d.action AND (r.source IS NULL OR r.source=e.source)
        AND (e.connection_id IS NULL OR r.connection_id IS NULL OR r.connection_id=e.connection_id)
)";

pub(in crate::app::dream) async fn admit(
    db: &mut PgConnection,
    revision: i32,
    events: &[Value],
) -> Result<u64, sqlx::Error> {
    // Count occurrences, not deliveries. One new occurrence can fan out to
    // several actions even in a batch containing replays of the same key.
    let admitted: i64 = sqlx::query_scalar("WITH input AS MATERIALIZED (
        SELECT DISTINCT ON (id) * FROM ROWS FROM (jsonb_to_recordset($1)
            AS (id uuid, kind text, source text, recipient integer, agent integer, resource uuid,
                resource_hash text, connection integer, dream_receipt_id uuid, branches jsonb))
        WITH ORDINALITY ORDER BY id, ordinality
    ), admitted AS (
        INSERT INTO dream_event_occurrences(id,event_type,source,ruleset_id,recipient_id,agent_id,
            resource_key,resource_hash,connection_id,dream_receipt_id)
        SELECT id,kind,source,$2,recipient,agent,resource,resource_hash,connection,dream_receipt_id FROM input
        ON CONFLICT (id) DO NOTHING RETURNING id
    ), deliveries AS (
        INSERT INTO dream_event_deliveries(id,occurrence_id,rule_key,action,priority)
        SELECT gen_random_uuid(),a.id,b.key,b.action,b.priority
        FROM admitted a JOIN input USING(id)
        CROSS JOIN LATERAL ROWS FROM (jsonb_to_recordset(input.branches)
            AS (key text,action text,priority smallint)) WITH ORDINALITY AS b
        ORDER BY input.ordinality,b.ordinality
    )
    SELECT count(*), CASE WHEN count(*)>0 THEN pg_catalog.pg_notify($3,$4) END
    FROM admitted")
        .bind(sqlx::types::Json(events))
        .bind(revision)
        .bind(websocket::CHANNEL)
        .bind(websocket::encode_notice("dream.wake", None, Value::Null)?)
        .fetch_one(db)
        .await?;
    Ok(admitted as u64)
}

#[derive(sqlx::FromRow)]
pub(in crate::app::dream) struct Delivery {
    pub id: Uuid,
    pub retry_due: bool,
    action: String,
    recipient_id: Option<i32>,
    resource_key: Option<Uuid>,
    resource_hash: Option<String>,
    #[sqlx(skip)]
    prepared: Option<pdf_insights::Prepared>,
}

impl Delivery {
    pub(in crate::app::dream) async fn prepare(&mut self, pool: &sqlx::PgPool) -> Result<(), ApiError> {
        if pdf_insights::is_action(&self.action)
            && let (Some(file), Some(user), Some(hash)) = (self.resource_key, self.recipient_id, &self.resource_hash)
        {
            self.prepared = Some(pdf_insights::prepare(pool, file, user, hash, &self.action).await?);
        }
        Ok(())
    }
}

pub(in crate::app::dream) async fn claim(
    db: &mut PgConnection,
    token: Uuid,
    seconds: i32,
) -> Result<Option<Delivery>, sqlx::Error> {
    static CLAIM: LazyLock<String> = LazyLock::new(|| format!(
        "WITH {ACTIVE}, candidate AS (
       SELECT d.id,e.recipient_id,e.resource_key,e.resource_hash,
          d.status='retry' AND d.reason IS NOT DISTINCT FROM 'action_failed' AS retry_due
       FROM dream_event_deliveries d
       JOIN dream_event_occurrences e ON e.id=d.occurrence_id
       WHERE d.status IN ('pending','retry') AND d.available_at<=statement_timestamp()
       AND {ELIGIBLE}
       ORDER BY d.priority,d.created_at,d.id LIMIT 1 FOR UPDATE OF d SKIP LOCKED
    )
    UPDATE dream_event_deliveries d SET status='running',attempts=attempts+1,
        lease_token=$1,lease_expires_at=clock_timestamp()+make_interval(secs=>$2::integer),
        updated_at=clock_timestamp(),reason=NULL
    FROM candidate c WHERE d.id=c.id
    RETURNING d.id,c.retry_due,d.action,c.recipient_id,c.resource_key,c.resource_hash",
    ));
    sqlx::query_as(&CLAIM)
        .bind(token)
        .bind(seconds)
        .fetch_optional(db)
        .await
}

/// Use the time of the admission probe. A deadline reached while inspecting
/// maintenance sources must not disappear until the next recovery scan.
pub(in crate::app::dream) async fn next_delivery(
    db: &mut PgConnection,
    observed_at: chrono::DateTime<chrono::Utc>,
) -> Result<Option<chrono::DateTime<chrono::Utc>>, sqlx::Error> {
    static NEXT: LazyLock<String> = LazyLock::new(|| format!(
        "WITH {ACTIVE}
         SELECT min(d.available_at)
         FROM dream_event_deliveries d JOIN dream_event_occurrences e ON e.id=d.occurrence_id
         WHERE d.status IN ('pending','retry') AND d.available_at>$1 AND {ELIGIBLE}"
    ));
    sqlx::query_scalar(&NEXT).bind(observed_at).fetch_one(db).await
}

/// Move an error back to the ready queue exactly once while the caller's
/// authorization is pinned. Wake the worker only after the change commits.
pub(super) async fn retry(
    mut tx: Transaction<'_, Postgres>,
    engine: &super::Engine,
    id: Uuid,
) -> Result<bool, sqlx::Error> {
    let updated = sqlx::query(
        "UPDATE public.dream_event_deliveries SET
            status='pending',available_at=clock_timestamp(),updated_at=clock_timestamp(),reason='manual_retry'
         WHERE id=$1 AND status='error'",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Ok(false);
    }
    websocket::notify(&mut tx, "dream.wake", None, Value::Null).await?;
    tx.commit().await?;
    engine.candidate_ready();
    Ok(true)
}

pub(in crate::app::dream) async fn settle(
    db: &mut PgConnection,
    id: Uuid,
    token: Uuid,
    attempts: i32,
    interrupted: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE dream_event_deliveries SET
       status=CASE WHEN NOT $4 AND attempts >= $3 THEN 'error' ELSE 'retry' END,
       attempts=CASE WHEN $4 THEN attempts-1 ELSE attempts END,
       available_at=clock_timestamp()+make_interval(secs=>CASE WHEN $4 THEN 0 ELSE power(2::float8,least(attempts+4,9)) END),
       lease_token=NULL,lease_expires_at=NULL,updated_at=clock_timestamp(),
       reason=CASE WHEN $4 THEN 'interrupted' ELSE 'action_failed' END
       WHERE id=$1 AND lease_token=$2 AND status='running' AND lease_expires_at>clock_timestamp()")
        .bind(id).bind(token).bind(attempts).bind(interrupted).execute(db).await?;
    Ok(())
}

// Only these facts request the same room-wide monitoring refresh, regardless of
// the grantee. A targeted file hint or a fact requiring a fresh access check
// must still run independently.
const SHARE_CHANGES: [&str; 3] = [GRANTED, GRANT_CHANGED, REVOKED];
const MAX_REFRESH_RECEIPTS: i64 = 500;

/// One room notification can satisfy the next contiguous, interchangeable
/// requests at commit. Never reserve a second lease or consume a retry.
async fn cover_monitor_refreshes(db: &mut PgConnection, id: Uuid) -> Result<(), sqlx::Error> {
    let mut savepoint = db.begin().await?;
    static COVER: LazyLock<String> = LazyLock::new(|| format!(
        "WITH {ACTIVE}, head AS (
            SELECT d.priority, d.action, e.ruleset_id, e.resource_key
            FROM dream_event_deliveries d JOIN dream_event_occurrences e ON e.id=d.occurrence_id
            WHERE d.id=$1 AND d.attempts=1 AND e.source='project' AND e.resource_key IS NOT NULL
        ), ready AS MATERIALIZED (
            SELECT d.id,d.priority,d.created_at,
                d.status='pending' AND d.attempts=0 AND d.action=h.action
                AND d.priority=h.priority AND e.ruleset_id=h.ruleset_id
                AND e.source='project' AND e.resource_key IS NOT DISTINCT FROM h.resource_key
                AND e.event_type=ANY($2) AS compatible
            FROM dream_event_deliveries d JOIN dream_event_occurrences e ON e.id=d.occurrence_id
            CROSS JOIN head h
            WHERE d.status IN ('pending','retry') AND d.available_at<=statement_timestamp()
                AND {ELIGIBLE}
            ORDER BY d.priority,d.created_at,d.id LIMIT $3
        ), prefix AS (
            SELECT id,bool_and(compatible) OVER (ORDER BY priority,created_at,id) AS covered
            FROM ready
        ), locked AS (
            SELECT d.id FROM prefix p JOIN dream_event_deliveries d ON d.id=p.id
            WHERE p.covered AND d.status='pending' AND d.attempts=0
            FOR UPDATE OF d SKIP LOCKED
        )
        UPDATE dream_event_deliveries d SET status='success',attempts=1,
            reason='coalesced',updated_at=clock_timestamp()
        FROM locked WHERE d.id=locked.id"
    ));
    let result = sqlx::query(&COVER)
        .bind(id)
        .bind(&SHARE_CHANGES[..])
        .bind(MAX_REFRESH_RECEIPTS - 1)
        .execute(&mut *savepoint)
        .await;
    match result {
        Ok(_) => savepoint.commit().await,
        // A rejected sibling must not poison the leased action. Leave all
        // siblings untouched so they can be attempted under their own lease.
        Err(sqlx::Error::Database(error)) if error.is_check_violation() => {
            savepoint.rollback().await?;
            tracing::warn!("Dream refresh receipt rejected, completing only the leased action");
            Ok(())
        }
        Err(error) => Err(error),
    }
}

/// Notifications are transactional. A late worker must roll back both the
/// notification and the state change if it cannot complete its lease.
pub(in crate::app::dream) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    delivery: &Delivery,
    token: Uuid,
    encryption: Option<&crate::core::params::crypto::Encryption>,
    batch: &mut super::Batch,
) -> Result<bool, ApiError> {
    let id = delivery.id;
    let db = &mut **tx;
    // A suspension must either precede the eligibility check or wait for
    // this local effect to commit. Never hold this lock across the lease.
    sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtextextended('galaris:dream:event_rules',0))")
        .execute(&mut *db)
        .await?;
    static OWNED: LazyLock<String> = LazyLock::new(|| format!(
        "WITH {ACTIVE}
         SELECT d.action,e.event_type,e.recipient_id,e.agent_id,e.resource_key,e.resource_hash,e.connection_id
         FROM dream_event_deliveries d JOIN dream_event_occurrences e ON e.id=d.occurrence_id
         WHERE d.id=$1 AND d.lease_token=$2 AND d.status='running' AND d.lease_expires_at>clock_timestamp()
           AND {ELIGIBLE}
         FOR UPDATE OF d"));
    let owned: Option<(String, String, Option<i32>, Option<i32>, Option<Uuid>, Option<String>, Option<i32>)> = sqlx::query_as(&OWNED)
        .bind(id).bind(token).fetch_optional(&mut *db).await?;
    let Some((action, event, recipient, agent, file, hash, connection)) = owned else {
        return Ok(false);
    };
    let allowed = match (event.as_str(), file) {
        (kind, _) if super::index_event(kind) => match (agent, connection, hash.as_deref()) {
            (Some(agent), Some(account), Some(stamp)) => {
                crate::app::file_share::index_binding_current(db, agent, account, stamp).await?
            }
            _ => false,
        },
        (MAIL, receipt) => match (receipt, agent, connection, hash.as_deref()) {
            (Some(receipt), Some(agent), Some(account), Some(proof)) => {
                let key = encryption.ok_or_else(ApiError::internal)?;
                crate::bridge::mail::still_admitted(tx, key, receipt, agent, account, proof).await?
            }
            _ => false,
        },
        (GAINED | CHANGED, Some(file)) if !pdf_insights::is_action(&action) => {
            file_share::has_event_access(db, file, recipient, agent).await?
        }
        _ => true,
    };
    let reason = match (allowed, action.as_str(), recipient) {
        (false, _, _) => Some("access_lost"),
        (_, action, user) if pdf_insights::is_action(action) => {
            match (user, file, hash.as_deref(), delivery.prepared.as_ref()) {
                (Some(user), Some(file), Some(hash), Some(prepared))
                    if action == delivery.action && Some(user) == delivery.recipient_id
                        && Some(file) == delivery.resource_key && Some(hash) == delivery.resource_hash.as_deref() =>
                    match prepared.publish(tx, file, user, hash, action).await? {
                        pdf_insights::Publication::Skipped(reason) => Some(reason),
                        pdf_insights::Publication::Cached => None,
                        pdf_insights::Publication::Written(derivative) => {
                            batch.record_for(super::DERIVATIVE, "file_share", id, super::Subject {
                                resource: Some(derivative), recipient: Some(user), pdf: Some(hash),
                                ..Default::default()
                            });
                            None
                        }
                    },
                _ => Some("access_lost"),
            }
        }
        (_, FILES, Some(user)) => {
            websocket::notify(tx, "file.invalidate", None, json!({"recipient":user})).await?;
            None
        }
        (_, MONITOR, _) => {
            if event == super::DERIVATIVE {
                let (Some(derivative), Some(user), Some(hash)) = (file, recipient, hash.as_deref()) else {
                    return Err(ApiError::internal());
                };
                if let Some(reason) = pdf_insights::revalidate(tx, derivative, user, hash).await? {
                    return finish(tx, id, token, Some(reason)).await;
                }
            }
            if SHARE_CHANGES.contains(&event.as_str()) {
                cover_monitor_refreshes(tx, id).await?;
            }
            websocket::notify(
                tx,
                "dream.update",
                Some("DreamRoom:monitoring"),
                json!({"scope":"events"}),
            )
            .await?;
            None
        }
        _ => Some("unsupported_action"),
    };
    finish(tx, id, token, reason).await
}

async fn finish(
    tx: &mut Transaction<'_, Postgres>, id: Uuid, token: Uuid, reason: Option<&str>,
) -> Result<bool, ApiError> {
    let result = sqlx::query(
        "UPDATE dream_event_deliveries SET
        status=CASE WHEN $3::text IS NULL THEN 'success' ELSE 'skipped' END,
        reason=$3,lease_token=NULL,lease_expires_at=NULL,updated_at=clock_timestamp()
        WHERE id=$1 AND lease_token=$2 AND status='running' AND lease_expires_at>clock_timestamp()",
    )
    .bind(id)
    .bind(token)
    .bind(reason)
    .execute(&mut **tx)
    .await?;
    Ok(result.rows_affected() == 1)
}
