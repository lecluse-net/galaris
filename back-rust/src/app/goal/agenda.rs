//! Read-only view of scheduled and recorded Goal occurrences.
use std::collections::BTreeMap;

use chrono::{DateTime, TimeDelta, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, types::Json};
use uuid::Uuid;

use super::{
    cadence::{Cadence, passage_id},
    calendar::expires,
};

const CAP: usize = 500;

#[derive(Deserialize)]
pub(super) struct Query {
    pub(super) agent_id: i32,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
}

impl Query {
    pub(super) fn valid(&self) -> bool {
        self.agent_id > 0 && self.start < self.end && self.end - self.start <= TimeDelta::days(32)
    }
}

type Event = (DateTime<Utc>, Uuid, Value);

pub(super) async fn view(
    db: &mut PgConnection,
    query: Query,
    actor: i32,
    global: bool,
) -> Result<Value, sqlx::Error> {
    let rows: Vec<Event> = sqlx::query_as(
        "WITH visible AS (
            SELECT g.id,g.title,g.status,g.recurrence,g.next_cycle_at FROM public.goals g
            WHERE g.agent_id=$1 AND g.deleted_at IS NULL AND ($5 OR g.referrer_agent_id IS NULL OR EXISTS(
               SELECT FROM public.agents r WHERE r.id=g.referrer_agent_id AND r.user_id=$4 AND r.deleted_at IS NULL))
         ), events AS (
            SELECT o.id,o.goal_id,o.title,o.scheduled_at,o.timezone,o.state,o.cycle_id
              FROM public.goal_occurrences o JOIN visible g ON g.id=o.goal_id
            UNION ALL
            SELECT c.id,g.id,g.title,c.created_at,'UTC','linked',c.id FROM public.goal_cycles c
            JOIN visible g ON g.id=c.goal_id
            WHERE NOT EXISTS(SELECT FROM public.goal_occurrences o WHERE o.cycle_id=c.id)
         )
         SELECT o.scheduled_at,o.id,jsonb_build_object(
            'id',o.id,'goal_id',o.goal_id,'title',o.title,'scheduled_at',o.scheduled_at,
            'timezone',o.timezone,'projected',false,
            'state',CASE WHEN o.state<>'linked' THEN o.state WHEN c.id IS NULL THEN 'unavailable'
               WHEN c.status='ERROR' THEN 'error' WHEN c.status='JUDGING' THEN 'judging'
               WHEN c.process_run_reference IS NOT NULL THEN CASE WHEN c.process_finished_at IS NULL
                   THEN 'running' WHEN c.error IS NOT NULL THEN 'error' ELSE 'done' END
               WHEN w.id IS NULL THEN 'unavailable' WHEN w.paused THEN 'paused'
               WHEN w.status='SUCCESS' THEN 'done' WHEN w.status='ERROR' THEN 'error'
               WHEN w.status IN ('CREATE','DISPATCH') THEN 'queued' ELSE 'running' END,
            'cycle_id',c.id,'sequence',c.sequence,'work_uri','galaris://work/'||c.work_id::text,
            'process_run_reference',c.process_run_reference,'process_run_engine',c.process_run_engine,
            'started_at',c.created_at,'finished_at',coalesce(c.process_finished_at,c.work_finished_at),'verdict',c.verdict,
            'reason',coalesce(c.reason,c.error))
         FROM events o LEFT JOIN public.goal_cycles c ON c.id=o.cycle_id AND c.goal_id=o.goal_id
         LEFT JOIN public.work w ON w.id=c.work_id AND w.deleted_at IS NULL
         WHERE o.scheduled_at >= $2 AND o.scheduled_at < $3 ORDER BY o.scheduled_at,o.id LIMIT 501",
    ).bind(query.agent_id).bind(query.start).bind(query.end).bind(actor).bind(global)
        .fetch_all(&mut *db).await?;
    let mut complete = rows.len() <= CAP;
    let mut events = rows
        .into_iter()
        .map(|(at, id, mut row)| {
            // Use the same timestamp serialization as a projected passage,
            // independently of the PostgreSQL session timezone.
            row["scheduled_at"] = json!(at);
            ((at, id), row)
        })
        .collect::<BTreeMap<_, _>>();
    let reference: DateTime<Utc> = sqlx::query_scalar("SELECT statement_timestamp()")
        .fetch_one(&mut *db)
        .await?;
    type Source = (
        Uuid,
        Uuid,
        String,
        Json<Cadence>,
        DateTime<Utc>,
        Option<DateTime<Utc>>,
        bool,
    );
    let plans: Vec<Source> = sqlx::query_as(
        "SELECT p.id,p.goal_id,p.title,p.config,p.valid_from,p.valid_until,g.status='ACTIVE'
         FROM public.goal_calendar_plans p JOIN public.goals g ON g.id=p.goal_id
         WHERE g.agent_id=$1 AND g.deleted_at IS NULL AND p.valid_from<$3 AND (p.valid_until IS NULL OR p.valid_until>$2)
            AND ($5 OR g.referrer_agent_id IS NULL OR EXISTS(
               SELECT FROM public.agents r WHERE r.id=g.referrer_agent_id AND r.user_id=$4 AND r.deleted_at IS NULL))
         ORDER BY p.valid_from,p.id LIMIT 501",
    ).bind(query.agent_id).bind(query.start).bind(query.end).bind(actor).bind(global)
        .fetch_all(&mut *db).await?;
    complete &= plans.len() <= CAP;
    for (plan, goal, title, Json(config), from, until, active) in plans.into_iter().take(CAP) {
        let end = query.end.min(until.unwrap_or(query.end));
        let mut candidate = config.next(query.start.max(from), true);
        while let Some(at) = candidate.filter(|at| *at < end) {
            let future = at > reference;
            if !future || active {
                let state = if future {
                    "scheduled"
                } else if reference > expires(&config, at) {
                    "skipped"
                } else {
                    "waiting"
                };
                let id = passage_id(plan, at);
                events.entry((at, id)).or_insert_with(|| {
                    projection(id, goal, &title, at, &config.timezone, future, state)
                });
            }
            if events.len() > CAP {
                complete = false;
                break;
            }
            candidate = config.next(at, false);
        }
        if events.len() > CAP {
            break;
        }
    }
    let delay: Vec<(Uuid,String,DateTime<Utc>)> = sqlx::query_as(
        "SELECT g.id,g.title,g.next_cycle_at FROM public.goals g
         WHERE g.agent_id=$1 AND g.recurrence IS NULL AND g.status='ACTIVE' AND g.deleted_at IS NULL
           AND g.next_cycle_at >= $2 AND g.next_cycle_at < $3
           AND ($5 OR g.referrer_agent_id IS NULL OR EXISTS(
               SELECT FROM public.agents r WHERE r.id=g.referrer_agent_id AND r.user_id=$4 AND r.deleted_at IS NULL))
           AND NOT EXISTS(SELECT FROM public.goal_cycles c WHERE c.goal_id=g.id AND c.verdict IS NULL)
           AND NOT EXISTS(SELECT FROM public.goal_occurrences o WHERE o.goal_id=g.id AND o.scheduled_at=g.next_cycle_at)
         ORDER BY g.next_cycle_at,g.id LIMIT 501",
    ).bind(query.agent_id).bind(query.start).bind(query.end).bind(actor).bind(global)
        .fetch_all(db).await?;
    for (goal, title, at) in delay {
        events.insert(
            (at, goal),
            projection(goal, goal, &title, at, "UTC", true, "scheduled"),
        );
    }
    complete &= events.len() <= CAP;
    Ok(json!({"items":events.into_values().take(CAP).collect::<Vec<_>>(), "complete":complete}))
}

fn projection(
    id: Uuid,
    goal: Uuid,
    title: &str,
    at: DateTime<Utc>,
    zone: &str,
    future: bool,
    state: &str,
) -> Value {
    json!({
        "id":id,"goal_id":goal,"title":title,"scheduled_at":at,"timezone":zone,
        "projected":future,"state":state,"cycle_id":null,"sequence":null,"work_uri":null,
        "process_run_reference":null,"process_run_engine":null,
        "started_at":null,"finished_at":null,"verdict":null,"reason":null,
    })
}
