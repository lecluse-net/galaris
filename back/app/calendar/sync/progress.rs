use chrono::{DateTime, Utc};
use tokio::time::Instant;

use super::*;
use crate::app::calendar::provider::monitor::{self, Event};

#[derive(Serialize)]
struct Step {
    stage: &'static str,
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
}

#[derive(Default, Serialize)]
pub(super) struct Live {
    steps: Vec<Step>,
    network_phase: Option<&'static str>,
    transfer_completed: usize,
    transfer_total: Option<usize>,
    #[serde(skip)]
    last_save: Option<Instant>,
}

#[derive(Serialize)]
struct Snapshot<'a> {
    #[serde(flatten)]
    counters: &'a Progress,
    #[serde(flatten)]
    live: &'a Live,
}

impl Progress {
    pub(super) async fn stage(
        &mut self,
        pool: &PgPool,
        job: &Job,
        stage: &'static str,
    ) -> Result<(), SyncError> {
        let now = Utc::now();
        if let Some(step) = self.live.steps.last_mut() {
            step.finished_at = Some(now);
        }
        self.live.steps.push(Step {
            stage,
            started_at: now,
            finished_at: None,
        });
        self.live.network_phase = None;
        self.save(pool, job).await
    }

    async fn save(&mut self, pool: &PgPool, job: &Job) -> Result<(), SyncError> {
        let mut tx = pool.begin().await?;
        renew(&mut tx, job).await?;
        let stage = self.live.steps.last().map_or("connecting", |s| s.stage);
        let write=sqlx::query("UPDATE public.calendar_sync_runs SET stage=$2,progress=$3 WHERE id=$1 AND state='running'")
            .bind(job.run).bind(stage).bind(sqlx::types::Json(Snapshot{counters:self,live:&self.live}))
            .execute(&mut *tx).await?;
        if write.rows_affected() != 1 {
            return Err(SyncError::Stale);
        }
        tx.commit().await?;
        self.live.last_save = Some(Instant::now());
        Ok(())
    }

    fn update(&mut self, event: Event) -> bool {
        let live = &mut self.live;
        let mut save = true;
        live.network_phase = Some(match event {
            Event::Resolving => "resolving",
            Event::Connecting => {
                self.http_requests += 1;
                live.transfer_completed = 0;
                live.transfer_total = None;
                "connecting"
            }
            Event::Reached(status) => {
                self.server_reached = true;
                self.last_http_status = Some(status);
                live.transfer_completed = 0;
                live.transfer_total = None;
                "server_reached"
            }
            Event::Receiving(done, _) | Event::Transmitting(done, _) => {
                let (total, phase) = match event {
                    Event::Transmitting(_, len) => {
                        self.bytes_sent += done.saturating_sub(live.transfer_completed);
                        (Some(len), "transmitting")
                    }
                    Event::Receiving(_, len) => {
                        self.bytes_received += done.saturating_sub(live.transfer_completed);
                        (len, "receiving")
                    }
                    _ => unreachable!(),
                };
                live.transfer_completed = done;
                live.transfer_total = total;
                save = live
                    .last_save
                    .is_none_or(|last| last.elapsed() >= Duration::from_millis(250))
                    || total == Some(done);
                phase
            }
            Event::Discover(count) => {
                self.calendars = count;
                "discover"
            }
            Event::Download(count, total) => {
                self.downloaded = count;
                self.download_total = total;
                save = total == Some(count)
                    || live
                        .last_save
                        .is_none_or(|last| last.elapsed() >= Duration::from_millis(250));
                "download"
            }
        });
        save
    }

    pub(super) async fn observe<F: Future>(
        &mut self,
        pool: &PgPool,
        job: &Job,
        request: F,
    ) -> Result<F::Output, SyncError> {
        let (operation, mut events) = monitor::watch(request);
        tokio::pin!(operation);
        loop {
            tokio::select! {
                result = &mut operation => return Ok(result),
                Some((event, resume)) = events.recv() => {
                    if self.update(event) {
                        self.save(pool,job).await?;
                    }
                    let _ = resume.send(());
                }
            }
        }
    }
}
