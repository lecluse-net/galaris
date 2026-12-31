//! One ephemeral readiness snapshot per wake, including after reconnect.
//! No receipt, access decision, prompt or Goal payload survives a scan.
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use std::time::Duration;

use super::judgement;
use crate::app::signals::Clock;

#[derive(sqlx::FromRow)]
pub(super) struct Schedule {
    pub observed_at: DateTime<Utc>,
    pub repair: bool,
    pub process: bool,
    pub terminal: bool,
    pub manual: bool,
    pub reminders: bool,
    pub materialize: bool,
    pub automatic: bool,
    deadline: Option<DateTime<Utc>>,
}

impl Schedule {
    /// Hints only. All claims, including operator authority, are checked
    /// again by the queue owner under its own locks.
    pub(super) async fn load(pool: &PgPool) -> Result<Self, sqlx::Error> {
        sqlx::query_as(concat!(
            "WITH transport AS (SELECT $3::text[] AS keys), terminal AS (", include_str!("terminal/pending.sql"), "),
             automatic AS (", include_str!("calendar/due.sql"), "),
             reminders AS (", include_str!("mcp/question/reminders.sql"), "),
             pending AS (
                 SELECT 'terminal' AS kind,due_at,reconsider FROM terminal
                 UNION ALL SELECT 'automatic',due_at,false FROM automatic
                 UNION ALL SELECT 'reminder',due_at,false FROM reminders
                 UNION ALL SELECT 'manual',r.next_attempt_at,false FROM goal_manual_runs r
                     JOIN goals g ON g.id=r.goal_id AND g.deleted_at IS NULL AND g.status='ACTIVE'
                     WHERE g.revision=r.goal_revision AND g.manual_run_requested_at=r.requested_at
                 UNION ALL SELECT 'plan',min(p.next_at),false FROM goal_calendar_plans p
                     JOIN goals g ON g.id=p.goal_id AND g.deleted_at IS NULL
                     WHERE p.valid_until IS NULL OR p.next_at<p.valid_until
                 UNION ALL SELECT 'plan',min(o.expires_at),false FROM goal_occurrences o
                     JOIN goals g ON g.id=o.goal_id AND g.deleted_at IS NULL
                     WHERE o.state='waiting'
             )
             SELECT statement_timestamp() AS observed_at,
                    EXISTS(SELECT FROM goals WHERE status='PAUSED' AND deleted_at IS NULL
                        AND pause_reason IN ('BLOCKED','REVIEW_UNAVAILABLE')) AS repair,
                    EXISTS(SELECT FROM goal_cycles c JOIN goals g ON g.id=c.goal_id
                        LEFT JOIN process_runs r ON r.id=c.process_run_reference
                            AND r.launcher_agent_id=g.agent_id AND r.deleted_at IS NULL
                        WHERE c.status='RUNNING' AND c.verdict IS NULL AND c.work_id IS NULL
                          AND c.process_run_reference IS NOT NULL AND g.deleted_at IS NULL
                          AND (r.id IS NULL OR r.status IN ('success','error','cancelled'))) AS process,
                    count(*) FILTER(WHERE kind='terminal' AND (ready OR reconsider))>0 AS terminal,
                    count(*) FILTER(WHERE kind='manual' AND ready)>0 AS manual,
                    count(*) FILTER(WHERE kind='reminder' AND ready)>0 AS reminders,
                    count(*) FILTER(WHERE kind='plan' AND ready)>0 AS materialize,
                    count(*) FILTER(WHERE kind='automatic' AND ready)>0 AS automatic,
                    min(due_at) FILTER(WHERE NOT ready) AS deadline
             FROM (SELECT kind,due_at,reconsider,due_at<=statement_timestamp() AS ready FROM pending) AS queue",
        ))
        .bind(judgement::ACTIVE_OWNER)
        .bind(judgement::NO_CALL_OWNER)
        .bind(crate::app::messenger::referrer::pending_keys())
        .fetch_one(pool)
        .await
    }

    pub(super) fn arm(&self, tick: &mut Clock) {
        tick.deadline(Ok(self.deadline));
        if self.repair || self.process || self.manual || self.materialize {
            // Single claims and bounded batches can leave more ready rows.
            tick.retry();
        } else if self.automatic || self.reminders || self.terminal {
            // A busy agent, paused runtime or locked row may defer admission.
            // Another due time or a committed signal can still wake us first.
            tick.after(Duration::from_secs(10));
        }
    }
}
