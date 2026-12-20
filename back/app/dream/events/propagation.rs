//! Registry coordination runs on the control plane, never during dispatch.
use super::*;
use std::time::{Duration, Instant};
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

const REFRESH: Duration = Duration::from_secs(10);
const LEASE_SECONDS: i32 = 30;
// Start the local timer before the query and stop serving early. A process
// returning from a long pause cannot use the gap after its row expires.
const LOCAL_LEASE: Duration = Duration::from_secs(LEASE_SECONDS as u64 - 5);

pub(super) struct Instance {
    id: Uuid,
    // Shutdown is final even if an earlier refresh completes late.
    valid_until: Mutex<Option<Instant>>,
}

pub(super) async fn lock(tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('galaris:dream:event_rules',0))")
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Serialize edits with renewal and registration. A full replacement
/// only needs the revision. A toggle also needs its exact published rules.
pub(super) async fn locked_revision(
    tx: &mut Transaction<'_, Postgres>,
    expected: i32,
    read_rules: bool,
) -> Result<Option<Vec<Rule>>, sqlx::Error> {
    lock(tx).await?;
    let latest: Option<(i32, Option<sqlx::types::Json<Vec<Rule>>>)> = sqlx::query_as(
        "SELECT id, CASE WHEN $1 AND id=$2 THEN rules END
         FROM dream_event_rulesets ORDER BY id DESC LIMIT 1",
    )
    .bind(read_rules)
    .bind(expected)
    .fetch_optional(&mut **tx)
    .await?;
    let (last, rules) = latest.unwrap_or((0, None));
    Ok((last == expected).then(|| rules.map(|rules| rules.0).unwrap_or_default()))
}

impl Engine {
    pub(super) async fn publish_rules(
        &self,
        mut tx: Transaction<'_, Postgres>,
        id: i32,
        mut next: Registry,
        user: i32,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO dream_event_rulesets(id,rules,published_by) VALUES($1,$2,$3)
             RETURNING pg_notify($4,id::text)",
        )
        .bind(id)
        .bind(sqlx::types::Json(next.rules()))
        .bind(user)
        .bind(RULES_CHANNEL)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        next.revision = i64::from(id);
        self.install(next);
        Ok(())
    }

    pub(crate) async fn load(pool: &PgPool) -> Result<Self, sqlx::Error> {
        let engine = Self(Arc::new(Inner {
            instance: Some(Instance {
                id: Uuid::new_v4(),
                valid_until: Mutex::new(Some(Instant::now())),
            }),
            ..Inner::default()
        }));
        engine.refresh(pool).await?;
        Ok(engine)
    }

    pub(super) fn current(&self) -> bool {
        self.0.instance.as_ref().is_none_or(|instance| {
            instance.valid_until.lock().expect("event registry deadline")
                .is_some_and(|until| Instant::now() < until)
        })
    }

    // Serialize registration and renewal with publication. In particular a
    // server cannot join just after the publisher counted its peers with an
    // older snapshot. Never wait for another instance inside this transaction.
    pub(crate) async fn refresh(&self, pool: &PgPool) -> Result<(), sqlx::Error> {
        let mut tx = pool.begin().await?;
        lock(&mut tx).await?;
        let start = Instant::now();
        // Renew and check the revision in one round trip. The acknowledgement
        // stays invisible until the new rules compile and the transaction commits.
        let row: Option<(i32, sqlx::types::Json<Vec<Rule>>)> = sqlx::query_as(
            "WITH latest AS (
                 SELECT id, rules FROM dream_event_rulesets WHERE id > $1 ORDER BY id DESC LIMIT 1
             ), expired AS (
                 DELETE FROM dream_event_instances WHERE id<>$2 AND expires_at<=statement_timestamp()
             ), renewed AS (
                 INSERT INTO dream_event_instances(id, revision, expires_at)
                 SELECT $2,coalesce((SELECT id FROM latest),$1),clock_timestamp()+make_interval(secs=>$3::integer)
                 WHERE $2::uuid IS NOT NULL
                 ON CONFLICT(id) DO UPDATE SET revision=excluded.revision,expires_at=excluded.expires_at
             )
             SELECT id, rules FROM latest",
        )
        .bind(self.snapshot().registry.revision as i32)
        .bind(self.0.instance.as_ref().map(|instance| instance.id))
        .bind(LEASE_SECONDS)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some((id, rules)) = row {
            let registry = Registry::compile(i64::from(id), rules.0, compatible)
                .map_err(|e| sqlx::Error::Protocol(e.into()))?;
            self.install(registry);
        }
        tx.commit().await?;
        if let Some(instance) = &self.0.instance {
            let mut deadline = instance.valid_until.lock().expect("event registry deadline");
            if let Some(until) = deadline.as_mut() {
                *until = (*until).max(start + LOCAL_LEASE);
            }
        }
        Ok(())
    }

    pub(crate) async fn maintain(self, pool: PgPool, shutdown: CancellationToken) {
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = self.0.rules_changed.notified() => {},
                _ = sleep(REFRESH) => {},
            }
            tokio::select! {
                _ = shutdown.cancelled() => break,
                result = timeout(REFRESH, self.refresh(&pool)) => if !matches!(result, Ok(Ok(()))) {
                    tracing::warn!("Dream event configuration refresh failed");
                },
            }
        }
        if let Some(instance) = &self.0.instance {
            *instance.valid_until.lock().expect("event registry deadline") = None;
            let remove = sqlx::query("DELETE FROM dream_event_instances WHERE id=$1")
                .bind(instance.id)
                .execute(&pool);
            if !matches!(timeout(Duration::from_secs(1), remove).await, Ok(Ok(_))) {
                tracing::warn!("Dream event instance will expire after shutdown");
            }
        }
    }
}

#[derive(serde::Serialize)]
pub(super) struct Propagation {
    pub state: &'static str,
    instances: i64,
    pending: i64,
}

pub(super) async fn status(pool: &PgPool, revision: i32) -> Result<Propagation, sqlx::Error> {
    let (latest, instances, pending): (i32, i64, i64) = sqlx::query_as(
        "SELECT (SELECT coalesce(max(id),0) FROM dream_event_rulesets),
            count(*),count(*) FILTER (WHERE revision<>$1)
         FROM dream_event_instances WHERE expires_at>statement_timestamp()",
    )
    .bind(revision)
    .fetch_one(pool)
    .await?;
    let state = if latest != revision {
        "superseded"
    } else if pending > 0 || instances == 0 {
        "pending"
    } else {
        "active"
    };
    Ok(Propagation { state, instances, pending })
}

pub(super) async fn wait(pool: &PgPool, revision: i32) -> Result<Propagation, sqlx::Error> {
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut pause = Duration::from_millis(40);
    loop {
        let result = status(pool, revision).await?;
        if result.state != "pending" || Instant::now() >= deadline {
            return Ok(result);
        }
        sleep(pause.min(deadline.saturating_duration_since(Instant::now()))).await;
        pause = (pause * 2).min(Duration::from_millis(250));
    }
}
