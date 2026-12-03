//! Admit per-owner and causal budgets in the same transaction as the Task lease.

use chrono::{DateTime, Utc};
use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use serde::Deserialize;

type Tx<'a> = Transaction<'a, Postgres>;

const OWNER_LOCK: i32 = 0x55534552;
const LINEAGE_LOCK: i64 = 0x425544474554;

#[derive(Deserialize)]
pub(super) struct Limits {
    owner_capacity: i64,
    max_tokens: i64,
    max_cost: f64,
    max_seconds: i64,
    reserve_tokens: i64,
    reserve_cost: f64,
    share_goal: bool,
}

pub(super) async fn standalone_limits(tx: &mut Tx<'_>) -> Result<(Limits, i32), Error> {
    let rows = query(
        "SELECT name, value FROM public.params WHERE name = ANY($1::text[]) FOR SHARE",
    ).bind(&[
        "TASK_SCHEDULER_MAX_CONCURRENCY_PER_USER", "TASK_ROOT_MAX_TOKENS", "TASK_ROOT_MAX_COST",
        "TASK_ROOT_MAX_SECONDS", "TASK_ROOT_RESERVE_TOKENS", "TASK_ROOT_RESERVE_COST",
        "TASK_SCHEDULER_LEASE_SECONDS",
    ][..]).fetch_all(&mut **tx).await?;
    let mut defaults = Limits {
        owner_capacity: 0, max_tokens: 0, max_cost: 0.0, max_seconds: 0,
        reserve_tokens: 30_000, reserve_cost: 1.0, share_goal: false,
    };
    let mut lease = 120;
    let invalid = || Error::Protocol("invalid native Task scheduler limit".into());
    for row in rows {
        let value: Option<&str> = row.try_get("value")?;
        let Some(value) = value else { continue };
        let value = value.trim();
        let int = || value.parse::<i64>().ok().filter(|value| *value >= 0);
        let float = || value.parse::<f64>().ok().filter(|value| value.is_finite() && *value >= 0.0);
        match row.try_get::<&str, _>("name")? {
            "TASK_SCHEDULER_MAX_CONCURRENCY_PER_USER" => defaults.owner_capacity = int().ok_or_else(invalid)?,
            "TASK_ROOT_MAX_TOKENS" => defaults.max_tokens = int().ok_or_else(invalid)?,
            "TASK_ROOT_MAX_COST" => defaults.max_cost = float().ok_or_else(invalid)?,
            "TASK_ROOT_MAX_SECONDS" => defaults.max_seconds = int().ok_or_else(invalid)?,
            "TASK_ROOT_RESERVE_TOKENS" => defaults.reserve_tokens = int().filter(|value| *value > 0).ok_or_else(invalid)?,
            "TASK_ROOT_RESERVE_COST" => defaults.reserve_cost = float().filter(|value| *value > 0.0).ok_or_else(invalid)?,
            "TASK_SCHEDULER_LEASE_SECONDS" => {
                lease = int().filter(|value| (30..=3600).contains(value)).ok_or_else(invalid)? as i32;
            }
            _ => {}
        }
    }
    Ok((defaults, lease))
}

#[derive(Clone, Copy)]
pub(super) enum Reason {
    OwnerCapacity,
    Cycle,
    Time,
    Tokens,
    Cost,
}

impl Reason {
    pub(super) fn delay(self) -> i64 {
        match self {
            Self::OwnerCapacity => 5,
            _ => 60,
        }
    }
}

pub(super) enum Decision {
    Admit { root_checked: bool },
    Busy { owner_checked: bool },
    Defer(Reason),
}

pub(super) const ANCESTRY: &str = "
    WITH RECURSIVE ancestors AS (
      SELECT id, coalesce(parent_id, source_task_id) AS parent, goal_id, created_at,
             ARRAY[id] AS visited, false AS cyclic, 0 AS depth
      FROM public.tasks WHERE id = $1::text::uuid
      UNION ALL
      SELECT t.id, coalesce(t.parent_id, t.source_task_id), t.goal_id, t.created_at,
             a.visited || t.id, t.id = ANY(a.visited), a.depth + 1
      FROM ancestors a JOIN public.tasks t ON t.id = a.parent
      WHERE NOT a.cyclic
    )
    SELECT id::text AS root, goal_id::text AS goal, cyclic,
      to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS started
    FROM ancestors ORDER BY depth DESC LIMIT 1";

// Admission excludes the phase being claimed. An inspection supplies NULL
// to observe every active phase, including the requested Task's own lease.
pub(super) const LINEAGE: &str = "
    WITH RECURSIVE lineage(id) AS (
      SELECT id FROM public.tasks
      WHERE ($2::text IS NULL AND id = $1::text::uuid) OR goal_id = $2::text::uuid
      UNION
      SELECT t.id FROM public.tasks t JOIN lineage l ON coalesce(t.parent_id, t.source_task_id) = l.id
    )
    SELECT array_agg(t.id::text) AS ids,
      count(*) FILTER (WHERE ($3::text IS NULL OR t.id <> $3::text::uuid) AND t.lease_token IS NOT NULL
          AND (t.lease_expires_at IS NULL OR t.lease_expires_at > $4::text::timestamptz)) AS active,
      to_char(min(t.created_at) AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS started
    FROM lineage l JOIN public.tasks t ON t.id = l.id";

fn budget_key(id: &str) -> Result<i64, Error> {
    let value = u128::from_str_radix(&id.replace('-', ""), 16)
        .map_err(|_| Error::Protocol("Invalid Task budget identity".into()))?;
    Ok(((value as u64 & i64::MAX as u64) as i64) ^ LINEAGE_LOCK)
}

fn timestamp(value: &str) -> Result<DateTime<Utc>, Error> {
    value
        .parse()
        .map_err(|_| Error::Protocol("Invalid Task budget timestamp".into()))
}

pub(super) async fn admit(
    tx: &mut Tx<'_>,
    task: &str,
    agent: i32,
    task_goal: Option<&str>,
    at: DateTime<Utc>,
    limits: &Limits,
) -> Result<Decision, Error> {
    let now = at.to_rfc3339();
    if limits.owner_capacity > 0 {
        let owner =
            query_scalar::<_, Option<i32>>("SELECT user_id FROM public.agents WHERE id = $1")
                .bind(agent)
                .fetch_optional(&mut **tx)
                .await?
                .flatten();
        let Some(owner) = owner else {
            return Ok(Decision::Busy {
                owner_checked: false,
            });
        };
        let locked = query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock($1, $2)")
            .bind(OWNER_LOCK)
            .bind(owner)
            .fetch_one(&mut **tx)
            .await?;
        if !locked {
            return Ok(Decision::Busy {
                owner_checked: false,
            });
        }
        let active = query_scalar::<_, i64>(
            "SELECT count(*) FROM public.tasks t JOIN public.agents a ON a.id = t.agent_id
             WHERE a.user_id = $1 AND t.id <> $2::text::uuid AND t.lease_token IS NOT NULL
               AND (t.lease_expires_at IS NULL OR t.lease_expires_at > $3::text::timestamptz)",
        )
        .bind(owner)
        .bind(task)
        .bind(&now)
        .fetch_one(&mut **tx)
        .await?;
        if active >= limits.owner_capacity {
            return Ok(Decision::Defer(Reason::OwnerCapacity));
        }
    }

    if limits.max_tokens == 0 && limits.max_cost == 0.0 && limits.max_seconds == 0 {
        return Ok(Decision::Admit {
            root_checked: false,
        });
    }
    let root = query(ANCESTRY).bind(task).fetch_one(&mut **tx).await?;
    if root.try_get::<bool, _>("cyclic")? {
        return Ok(Decision::Defer(Reason::Cycle));
    }
    let root_id: &str = root.try_get("root")?;
    let goal = if limits.share_goal {
        root.try_get::<Option<&str>, _>("goal")?.or(task_goal)
    } else {
        None
    };
    if !query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock($1)")
        .bind(budget_key(goal.unwrap_or(root_id))?)
        .fetch_one(&mut **tx)
        .await?
    {
        return Ok(Decision::Busy {
            owner_checked: true,
        });
    }
    let lineage = query(LINEAGE)
        .bind(root_id)
        .bind(goal)
        .bind(task)
        .bind(&now)
        .fetch_one(&mut **tx)
        .await?;
    let started = if goal.is_some() {
        lineage
            .try_get::<Option<&str>, _>("started")?
            .unwrap_or(root.try_get("started")?)
    } else {
        root.try_get("started")?
    };
    if limits.max_seconds > 0 && (at - timestamp(started)?).num_seconds() >= limits.max_seconds {
        return Ok(Decision::Defer(Reason::Time));
    }
    if limits.max_tokens != 0 || limits.max_cost != 0.0 {
        let ids = lineage
            .try_get::<Option<Vec<String>>, _>("ids")?
            .unwrap_or_default();
        let active: i64 = lineage.try_get("active")?;
        let (tokens, cost) = galaris_llm::task_lineage_usage(tx, &ids).await?;
        let reserved =
            (i128::from(active) + 1) * i128::from(limits.reserve_tokens.min(limits.max_tokens));
        if limits.max_tokens > 0 && i128::from(tokens) + reserved > i128::from(limits.max_tokens) {
            return Ok(Decision::Defer(Reason::Tokens));
        }
        if limits.max_cost > 0.0
            && cost + (active as f64 + 1.0) * limits.reserve_cost.min(limits.max_cost)
                > limits.max_cost
        {
            return Ok(Decision::Defer(Reason::Cost));
        }
    }
    Ok(Decision::Admit { root_checked: true })
}
