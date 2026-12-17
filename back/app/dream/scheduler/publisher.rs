//! A single replaceable observer per scheduler. A count request is read-only
//! with respect to the mechanisms and never holds the singleton while scanning.
use super::{Claim, process};
use crate::core::websocket;
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use std::time::Duration;
use tokio::{
    sync::watch,
    task::JoinSet,
    time::{sleep, timeout},
};
use uuid::Uuid;

pub(super) mod attachments;
mod conversation;
mod files;
mod resources;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Outcome {
    Disabled,
    Voice,
    Work,
    Empty,
    Busy,
    Complete,
    Failed(&'static str),
}

#[derive(Clone, Serialize)]
pub(super) struct Snapshot {
    status: &'static str,
    phase: &'static str,
    reason: &'static str,
    worker_running: bool,
    current_mechanism: Option<String>,
    current_subject_kind: Option<String>,
    current_subject_id: Option<String>,
    last_cycle_at: Option<DateTime<Utc>>,
    last_cycle_finished_at: Option<DateTime<Utc>>,
    next_cycle_at: Option<DateTime<Utc>>,
    state_changed_at: DateTime<Utc>,
    cycle_count: u64,
    last_error_type: Option<&'static str>,
}

impl Snapshot {
    pub(super) fn starting() -> Self {
        Self {
            status: "starting",
            phase: "starting",
            reason: "startup",
            worker_running: true,
            current_mechanism: None,
            current_subject_kind: None,
            current_subject_id: None,
            last_cycle_at: None,
            last_cycle_finished_at: None,
            next_cycle_at: None,
            state_changed_at: Utc::now(),
            cycle_count: 0,
            last_error_type: None,
        }
    }

    fn transition(&mut self, status: &'static str, phase: &'static str, reason: &'static str) {
        self.status = status;
        self.phase = phase;
        self.reason = reason;
        self.state_changed_at = Utc::now();
        self.current_mechanism = None;
        self.current_subject_kind = None;
        self.current_subject_id = None;
        self.next_cycle_at = None;
        self.last_error_type = None;
    }

    pub(super) fn begin(&mut self) {
        self.transition("idle", "checking", "checking_activity");
        self.last_cycle_at = Some(self.state_changed_at);
        self.cycle_count += 1;
    }

    pub(super) fn claiming(&mut self) {
        self.transition("idle", "claiming", "claiming_subject");
    }

    pub(super) fn process_first(&self) -> bool {
        self.cycle_count % 2 == 1
    }

    pub(super) fn applying(&mut self, row: &Claim) {
        self.transition("running", "applying", "applying_subject");
        self.current_mechanism = Some(row.mechanism_key.clone());
        self.current_subject_kind = Some(row.subject_kind.clone());
        self.current_subject_id = Some(row.subject_id.clone());
    }

    pub(super) fn finish(&mut self, result: Outcome, delay: Duration) {
        let (status, reason) = match result {
            Outcome::Disabled => ("disabled", "disabled"),
            Outcome::Voice => ("paused_voice", "voice_active"),
            Outcome::Work => ("paused_work_items", "work_active"),
            Outcome::Empty | Outcome::Busy => ("idle", "no_eligible_subject"),
            Outcome::Complete => ("idle", "cycle_completed"),
            Outcome::Failed(_) => ("faulted", "worker_error"),
        };
        self.transition(status, "waiting", reason);
        if let Outcome::Failed(kind) = result {
            self.last_error_type = Some(kind);
        }
        self.last_cycle_finished_at = Some(self.state_changed_at);
        self.next_cycle_at = Some(
            self.state_changed_at + chrono::Duration::from_std(delay).expect("bounded Dream delay"),
        );
    }

    pub(super) fn stop(&mut self) {
        self.transition("stopped", "stopped", "not_started");
        self.worker_running = false;
    }
}

const WORK: &str = concat!(
    "WITH RECURSIVE ",
    include_str!("publisher/blocked.sql"),
    include_str!("publisher/work.sql"),
    " AND (r.id IS NULL OR ",
    include_str!("publisher/unverified.sql"),
    ")"
);

async fn counts(db: &mut PgConnection) -> Result<Value, sqlx::Error> {
    let (contacts, attachments) = attachments::counts(db).await?;
    let [documents, datasets, index, document_topics, dataset_topics] =
        resources::counts(db).await?;
    let (messages, work_topics): (i64, i64) = sqlx::query_as(include_str!("publisher/topics.sql"))
        .fetch_one(&mut *db)
        .await?;
    let work: i64 = sqlx::query_scalar(WORK).fetch_one(&mut *db).await?;
    let rounds = conversation::count(db).await?;
    let processes = process::count(db).await?;
    let [files, resource_index, thumbnails] = files::counts(db).await?;
    // Registration order is part of the overview. Hidden maintenance and
    // structure repairs have receipts but must not affect these gauges.
    Ok(Value::Array(
        [
            ("contact.reconcile", contacts),
            ("resource.summarize_document", documents),
            ("resource.summarize_dataset", datasets),
            ("resource.index_dataset", index),
            ("topic.classify_message", messages),
            ("topic.classify_work", work_topics),
            ("topic.classify_document", document_topics),
            ("topic.classify_dataset", dataset_topics),
            ("memory.extract_work", work),
            ("memory.extract_conversation_round", rounds),
            (process::KEY, processes),
            ("memory.file_catalogue", files),
            ("resource.index_current_content", resource_index),
            ("memory.file_thumbnails", thumbnails),
        ]
        .into_iter()
        .chain(attachments)
        .map(|(key, n)| json!({"mechanism_key":key,"pending":n}))
        .collect(),
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Publication {
    Startup,
    Heartbeat,
    Standby,
}

async fn publish(
    db: &mut PgConnection,
    id: Uuid,
    mode: Publication,
    snapshot: &Snapshot,
    changed: bool,
) -> Result<Option<bool>, sqlx::Error> {
    let query = if mode == Publication::Heartbeat {
        sqlx::query_scalar(
            "UPDATE public.dream_monitoring SET runtime=$2,published_at=clock_timestamp()
             WHERE id=1 AND publisher=$1 RETURNING pending_requested",
        )
        .bind(id)
        .bind(json!(snapshot))
    } else {
        // A newly started server takes over immediately. Older servers only
        // compete after a stop or five missed beats, before the HTTP reader's
        // 15-second freshness limit. Keep any outstanding count request.
        sqlx::query_scalar(
            "INSERT INTO public.dream_monitoring AS m(id,publisher,runtime,published_at)
             VALUES(1,$1,$2,clock_timestamp()) ON CONFLICT(id) DO UPDATE SET
             publisher=excluded.publisher,runtime=excluded.runtime,published_at=clock_timestamp(),
             pending=NULL,pending_at=NULL
             WHERE $3 OR m.publisher=excluded.publisher
                OR m.runtime->>'worker_running'='false'
                OR m.published_at < clock_timestamp() - interval '10 seconds'
             RETURNING pending_requested",
        )
        .bind(id)
        .bind(json!(snapshot))
        .bind(mode == Publication::Startup)
    };
    let requested = query.fetch_optional(&mut *db).await?;
    if requested.is_some()
        && changed
        && matches!(
            snapshot.phase,
            "waiting" | "applying" | "starting" | "stopped"
        )
    {
        websocket::notify(
            db,
            "dream.update",
            Some("DreamRoom:monitoring"),
            json!({"scope":"runtime"}),
        )
        .await?;
    }
    Ok(requested)
}

async fn complete(
    db: &mut PgConnection,
    id: Uuid,
    counts: Option<Value>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.dream_monitoring SET pending=$2,
       pending_at=CASE WHEN $2::jsonb IS NULL THEN NULL ELSE clock_timestamp() END,
       pending_requested=false WHERE id=1 AND publisher=$1 AND pending_requested",
    )
    .bind(id)
    .bind(counts)
    .execute(db)
    .await?;
    Ok(())
}

async fn refresh(pool: PgPool, id: Uuid) {
    let scan = async {
        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL statement_timeout='20s'")
            .execute(&mut *tx)
            .await?;
        let results = counts(&mut tx).await?;
        complete(&mut tx, id, Some(results)).await?;
        tx.commit().await
    };
    if !matches!(timeout(Duration::from_secs(20), scan).await, Ok(Ok(()))) {
        tracing::warn!("Dream pending counts unavailable");
        let clear = async {
            let mut db = pool.acquire().await?;
            complete(&mut db, id, None).await
        };
        if !matches!(timeout(Duration::from_secs(2), clear).await, Ok(Ok(()))) {
            tracing::warn!("Could not release Dream pending request");
            sleep(Duration::from_secs(5)).await;
        }
    }
}

pub(super) async fn run(pool: &PgPool, mut rx: watch::Receiver<Snapshot>) {
    let mut id = Uuid::new_v4();
    let mut mode = Publication::Startup;
    let mut scans = JoinSet::new();
    let mut last = None;
    loop {
        let snapshot = rx.borrow_and_update().clone();
        let stopping = !snapshot.worker_running;
        if stopping {
            scans.abort_all();
            if mode != Publication::Heartbeat {
                return;
            }
        }
        let heartbeat = async {
            let mut tx = pool.begin().await?;
            let requested = publish(
                &mut tx,
                id,
                mode,
                &snapshot,
                last != Some(snapshot.state_changed_at),
            )
            .await?;
            tx.commit().await?;
            Ok::<_, sqlx::Error>(requested)
        };
        let result = timeout(Duration::from_secs(2), heartbeat).await;
        if stopping {
            return;
        }
        match result {
            Ok(Ok(None)) => {
                if mode != Publication::Standby {
                    // A scan started before replacement must never be able to
                    // complete against a later tenure of the same process.
                    scans.abort_all();
                    id = Uuid::new_v4();
                    mode = Publication::Standby;
                    last = None;
                }
                sleep(Duration::from_secs(2)).await;
                continue;
            }
            Ok(Ok(Some(requested))) => {
                mode = Publication::Heartbeat;
                last = Some(snapshot.state_changed_at);
                while scans.try_join_next().is_some() {}
                if requested && scans.is_empty() {
                    scans.spawn(refresh(pool.clone(), id));
                }
            }
            _ => {
                tracing::warn!("Dream runtime publication failed");
                sleep(Duration::from_secs(5)).await;
                continue;
            }
        }
        sleep(Duration::from_millis(100)).await;
        if matches!(
            timeout(Duration::from_millis(1900), rx.changed()).await,
            Ok(Err(_))
        ) {
            return;
        }
    }
}
