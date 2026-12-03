//! Read the same durable budget as admission without acquiring a reservation.

use chrono::{DateTime, Utc};
use galaris_database::{Connection, Error, PgConnection, Row, query, query_scalar};
use serde::Serialize;

use crate::{
    recent_read::can_manage_all,
    scheduler_budget::{ANCESTRY, LINEAGE},
};

#[derive(Serialize)]
pub struct Budget {
    enabled: bool,
    scope: &'static str,
    provider_hard_cap: bool,
    recorded_tokens: i64,
    recorded_cost: f64,
    active_phases: i64,
    reserved_tokens: i128,
    reserved_cost: f64,
    elapsed_seconds: f64,
    max_tokens: Option<i64>,
    max_cost: Option<f64>,
    max_seconds: Option<i64>,
    remaining_tokens: Option<i128>,
    remaining_cost: Option<f64>,
    remaining_seconds: Option<f64>,
    observed_at: DateTime<Utc>,
}

struct Limits {
    tokens: i64,
    cost: f64,
    seconds: i64,
    reserve_tokens: i64,
    reserve_cost: f64,
    share_goal: bool,
}

const KEYS: &[&str] = &[
    "TASK_ROOT_MAX_TOKENS",
    "TASK_ROOT_MAX_COST",
    "TASK_ROOT_MAX_SECONDS",
    "TASK_ROOT_RESERVE_TOKENS",
    "TASK_ROOT_RESERVE_COST",
    "TASK_BUDGET_SHARE_GOAL",
];

async fn limits(connection: &mut PgConnection) -> Result<Limits, Error> {
    // Load only these non-secret, runtime-validated settings on the same
    // snapshot as the budget. Defaults are the declarations of the Task policy.
    let rows = query("SELECT name, value FROM public.params WHERE name = ANY($1)")
        .bind(KEYS)
        .fetch_all(connection)
        .await?;
    let mut limits = Limits {
        tokens: 0,
        cost: 0.0,
        seconds: 0,
        reserve_tokens: 30_000,
        reserve_cost: 1.0,
        share_goal: false,
    };
    for row in rows {
        let Some(value) = row.try_get::<Option<&str>, _>("value")? else {
            continue;
        };
        let like_int = |min| {
            value
                .trim()
                .parse::<i64>()
                .ok()
                .filter(|value| *value >= min)
        };
        let like_cost = |positive| {
            value.trim().parse::<f64>().ok().filter(|value| {
                value.is_finite()
                    && if positive {
                        *value > 0.0
                    } else {
                        *value >= 0.0
                    }
            })
        };
        match row.try_get::<&str, _>("name")? {
            "TASK_ROOT_MAX_TOKENS" => limits.tokens = like_int(0).unwrap_or(limits.tokens),
            "TASK_ROOT_MAX_COST" => limits.cost = like_cost(false).unwrap_or(limits.cost),
            "TASK_ROOT_MAX_SECONDS" => limits.seconds = like_int(0).unwrap_or(limits.seconds),
            "TASK_ROOT_RESERVE_TOKENS" => {
                limits.reserve_tokens = like_int(1).unwrap_or(limits.reserve_tokens)
            }
            "TASK_ROOT_RESERVE_COST" => {
                limits.reserve_cost = like_cost(true).unwrap_or(limits.reserve_cost)
            }
            "TASK_BUDGET_SHARE_GOAL" => {
                limits.share_goal =
                    galaris_params::mutation::parse_bool(value).unwrap_or(limits.share_goal)
            }
            _ => (),
        }
    }
    Ok(limits)
}

/// Gate the requested Task just like its detail before following historical
/// ancestors or projecting any amounts. A budget contains aggregates, not
/// otherwise inaccessible member identities, traces or lease tokens.
pub async fn read(
    connection: &mut PgConnection,
    actor: i32,
    effective_codes: &[String],
    task: &str,
) -> Result<Option<Budget>, Error> {
    let task_goal: Option<Option<String>> = query_scalar(
        "SELECT task.goal_id::text FROM public.tasks AS task
        WHERE task.id = $1::text::uuid AND task.deleted_at IS NULL AND task.agent_id IS NOT NULL
          AND ($3 OR EXISTS (
            SELECT 1 FROM public.agents AS manager
            WHERE manager.id = task.agent_id AND manager.user_id = $2 AND manager.deleted_at IS NULL
          ))",
    )
    .bind(task)
    .bind(actor)
    .bind(can_manage_all(effective_codes))
    .fetch_optional(&mut *connection)
    .await?;
    let Some(task_goal) = task_goal else {
        return Ok(None);
    };
    let root = query(ANCESTRY)
        .bind(task)
        .fetch_one(&mut *connection)
        .await?;
    if root.try_get::<bool, _>("cyclic")? {
        return Err(Error::Protocol("cyclic Task budget lineage".into()));
    }
    let root_id: &str = root.try_get("root")?;
    let limits = limits(connection).await?;
    let goal = if limits.share_goal {
        root.try_get::<Option<&str>, _>("goal")?
            .or(task_goal.as_deref())
    } else {
        None
    };
    let now: String = query_scalar(
        "SELECT to_char(clock_timestamp() AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')",
    )
    .fetch_one(&mut *connection)
    .await?;
    let lineage = query(LINEAGE)
        .bind(root_id)
        .bind(goal)
        .bind(Option::<&str>::None)
        .bind(&now)
        .fetch_one(&mut *connection)
        .await?;
    let ids = lineage
        .try_get::<Option<Vec<String>>, _>("ids")?
        .unwrap_or_default();
    let started: &str = if goal.is_some() {
        lineage
            .try_get::<Option<&str>, _>("started")?
            .unwrap_or(root.try_get("started")?)
    } else {
        root.try_get("started")?
    };
    // Reuse the LLM accounting API without weakening its transactional
    // contract; the savepoint inherits the surrounding read-only snapshot.
    let mut read = connection.begin().await?;
    let (recorded_tokens, recorded_cost) = galaris_llm::task_lineage_usage(&mut read, &ids).await?;
    read.commit().await?;
    let observed_at = timestamp(&now)?;
    let micros = (observed_at - timestamp(started)?)
        .num_microseconds()
        .ok_or_else(|| Error::Protocol("invalid Task budget duration".into()))?;
    let elapsed_seconds = micros.max(0) as f64 / 1_000_000.0;
    let active_phases: i64 = lineage.try_get("active")?;
    let reserved_tokens =
        i128::from(active_phases) * i128::from(limits.reserve_tokens.min(limits.tokens));
    let reserved_cost = active_phases as f64 * limits.reserve_cost.min(limits.cost);
    Ok(Some(Budget {
        enabled: limits.tokens > 0 || limits.cost > 0.0 || limits.seconds > 0,
        scope: if goal.is_some() { "goal" } else { "task_tree" },
        provider_hard_cap: false,
        recorded_tokens,
        recorded_cost,
        active_phases,
        reserved_tokens,
        reserved_cost,
        elapsed_seconds,
        max_tokens: (limits.tokens > 0).then_some(limits.tokens),
        max_cost: (limits.cost > 0.0).then_some(limits.cost),
        max_seconds: (limits.seconds > 0).then_some(limits.seconds),
        remaining_tokens: (limits.tokens > 0).then(|| {
            (i128::from(limits.tokens) - i128::from(recorded_tokens) - reserved_tokens).max(0)
        }),
        remaining_cost: (limits.cost > 0.0)
            .then(|| (limits.cost - recorded_cost - reserved_cost).max(0.0)),
        remaining_seconds: (limits.seconds > 0)
            .then(|| (limits.seconds as f64 - elapsed_seconds).max(0.0)),
        observed_at,
    }))
}

fn timestamp(value: &str) -> Result<DateTime<Utc>, Error> {
    value
        .parse()
        .map_err(|_| Error::Protocol("invalid Task budget timestamp".into()))
}
