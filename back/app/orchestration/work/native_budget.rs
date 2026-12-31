//! Durable phase reservations derived from the leases and physical calls of a Work lineage.

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{PgConnection, Postgres, Transaction};
use std::collections::BTreeMap;
use uuid::Uuid;

use crate::{app::inference::contracts::InferenceError, core::params};

use super::native_text::LaunchError;

#[cfg(test)]
#[path = "../tests/work/native_budget/mod.rs"]
mod tests;

#[derive(Clone, Copy)]
struct Limits {
    tokens: i64,
    cost: f64,
    seconds: i64,
    reserve_tokens: i64,
    reserve_cost: f64,
    share_goal: bool,
}

impl Limits {
    fn parse(rows: &BTreeMap<String, Option<String>>) -> Result<Self, LaunchError> {
        let mut limits = Self {
            tokens: 0,
            cost: 0.0,
            seconds: 0,
            reserve_tokens: 30_000,
            reserve_cost: 1.0,
            share_goal: false,
        };
        for (name, value) in rows {
            let Some(value) = value.as_deref().map(str::trim) else {
                continue;
            };
            match name.as_str() {
                params::WORK_ROOT_MAX_TOKENS => limits.tokens = count(value, 0)?,
                params::WORK_ROOT_MAX_COST => limits.cost = cost(value, false)?,
                params::WORK_ROOT_MAX_SECONDS => limits.seconds = count(value, 0)?,
                params::WORK_ROOT_RESERVE_TOKENS => limits.reserve_tokens = count(value, 1)?,
                params::WORK_ROOT_RESERVE_COST => limits.reserve_cost = cost(value, true)?,
                params::WORK_BUDGET_SHARE_GOAL => {
                    limits.share_goal = match value.to_ascii_lowercase().as_str() {
                        "true" | "1" | "yes" | "on" | "t" | "y" => true,
                        "false" | "0" | "no" | "off" | "f" | "n" => false,
                        _ => return Err(LaunchError::Unsupported),
                    }
                }
                _ => {}
            }
        }
        Ok(limits)
    }

    fn enabled(self) -> bool {
        self.tokens > 0 || self.cost > 0.0 || self.seconds > 0
    }
    fn token_reservation(self) -> i64 {
        self.reserve_tokens.min(self.tokens)
    }
    fn cost_reservation(self) -> f64 {
        self.reserve_cost.min(self.cost)
    }

    fn permits(self, usage: &Usage) -> bool {
        let phases = usage.active_phases.saturating_add(1);
        (self.seconds == 0 || usage.elapsed_seconds < self.seconds as f64)
            && (self.tokens == 0
                || usage
                    .tokens
                    .saturating_add(phases.saturating_mul(self.token_reservation()))
                    <= self.tokens)
            && (self.cost == 0.0
                || usage.cost + phases as f64 * self.cost_reservation() <= self.cost)
    }
}

fn count(value: &str, minimum: i64) -> Result<i64, LaunchError> {
    value
        .parse::<i64>()
        .ok()
        .filter(|n| *n >= minimum)
        .ok_or(LaunchError::Unsupported)
}

fn cost(value: &str, positive: bool) -> Result<f64, LaunchError> {
    value
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n >= 0.0 && (!positive || *n > 0.0))
        .ok_or(LaunchError::Unsupported)
}

#[derive(PartialEq, Eq, Clone, Copy, sqlx::FromRow)]
struct Group {
    root: Uuid,
    goal: Option<Uuid>,
}

async fn group(db: &mut PgConnection, work: Uuid, share_goal: bool) -> Result<Group, LaunchError> {
    // UNION over row identities terminates even if a legacy cycle exists. Such a
    // chain has no root and therefore cannot acquire a reservation.
    sqlx::query_as(
        "WITH RECURSIVE ancestors(id,parent,goal) AS (
             SELECT id,coalesce(parent_id,source_work_id),goal_id FROM public.work WHERE id=$1
             UNION
             SELECT w.id,coalesce(w.parent_id,w.source_work_id),w.goal_id
               FROM public.work w JOIN ancestors a ON w.id=a.parent
         )
         SELECT a.id AS root,CASE WHEN $2 THEN coalesce(a.goal,(SELECT goal FROM ancestors WHERE id=$1)) END AS goal
           FROM ancestors a WHERE a.parent IS NULL",
    ).bind(work).bind(share_goal).fetch_optional(db).await?.ok_or(LaunchError::Conflict)
}

#[derive(sqlx::FromRow)]
struct Usage {
    tokens: i64,
    cost: f64,
    active_phases: i64,
    elapsed_seconds: f64,
    observed_at: DateTime<Utc>,
}

async fn usage(
    db: &mut PgConnection,
    group: Group,
    replacing: Option<Uuid>,
) -> Result<Usage, LaunchError> {
    let usage: Usage = sqlx::query_as(
        "WITH RECURSIVE lineage(id) AS (
             SELECT id FROM public.work WHERE ($2::uuid IS NULL AND id=$1) OR goal_id=$2
             UNION
             SELECT w.id FROM public.work w JOIN lineage l
               ON w.parent_id=l.id OR (w.parent_id IS NULL AND w.source_work_id=l.id)
         ), activity AS (
             SELECT count(*) FILTER (WHERE w.lease_token IS NOT NULL AND w.id IS DISTINCT FROM $3
                        AND (w.lease_expires_at IS NULL OR w.lease_expires_at>statement_timestamp())) AS active_phases,
                    min(w.created_at) AS started
               FROM lineage l JOIN public.work w ON w.id=l.id
         ), ledger AS (
             SELECT greatest(coalesce(sum(c.total_tokens),0),0)::bigint AS tokens,
                    greatest(coalesce(sum(c.cost),0),0)::double precision AS cost
               FROM lineage l JOIN public.llm_calls c ON c.work_id=l.id
         )
         SELECT ledger.tokens,ledger.cost,activity.active_phases,statement_timestamp() AS observed_at,
                greatest(0,extract(epoch FROM statement_timestamp()-
                    CASE WHEN $2 IS NULL THEN (SELECT created_at FROM public.work WHERE id=$1) ELSE activity.started END
                ))::double precision AS elapsed_seconds
           FROM activity CROSS JOIN ledger",
    ).bind(group.root).bind(group.goal).bind(replacing).fetch_one(db).await?;
    if !usage.cost.is_finite() {
        return Err(LaunchError::Inference(InferenceError::Storage));
    }
    Ok(usage)
}

/// A denied phase has neither a new lease nor a new operation. Reservations must
/// be taken in the caller's transaction, together with the actual Work lease.
pub(super) async fn admit(
    tx: &mut Transaction<'_, Postgres>,
    work: Uuid,
) -> Result<(), LaunchError> {
    let values = params::lock_stored_values(tx, params::WORK_BUDGET_NAMES).await?;
    admit_with_values(tx, work, &values).await
}

/// Capacity and budget share the same ordered setting locks at admission.
pub(super) async fn admit_with_values(
    tx: &mut Transaction<'_, Postgres>,
    work: Uuid,
    values: &BTreeMap<String, Option<String>>,
) -> Result<(), LaunchError> {
    let limits = Limits::parse(values)?;
    if !limits.enabled() {
        return Ok(());
    }
    let lineage = group(tx, work, limits.share_goal).await?;
    // Share the advisory lock namespace with the historical scheduler. Do not
    // wait for another root transition while holding a specific Work row lock.
    let id = (lineage.goal.unwrap_or(lineage.root).as_u128() & i64::MAX as u128) as i64;
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
        .bind(id ^ 0x4255_4447_4554_i64)
        .fetch_one(&mut **tx)
        .await?;
    if !locked || lineage != group(tx, work, limits.share_goal).await? {
        return Err(LaunchError::Conflict);
    }
    if limits.permits(&usage(tx, lineage, Some(work)).await?) {
        Ok(())
    } else {
        Err(InferenceError::BudgetExhausted.into())
    }
}

#[derive(Serialize)]
pub(super) struct Snapshot {
    enabled: bool,
    scope: &'static str,
    provider_hard_cap: bool,
    recorded_tokens: i64,
    recorded_cost: f64,
    active_phases: i64,
    reserved_tokens: i64,
    reserved_cost: f64,
    elapsed_seconds: f64,
    max_tokens: Option<i64>,
    max_cost: Option<f64>,
    max_seconds: Option<i64>,
    remaining_tokens: Option<i64>,
    remaining_cost: Option<f64>,
    remaining_seconds: Option<f64>,
    observed_at: DateTime<Utc>,
}

/// Pin the Work and its live manager before traversing lineage or charges.
pub(super) async fn inspect_visible(
    db: &mut PgConnection,
    scope: super::native_read::Scope,
    work: Uuid,
) -> Result<Snapshot, LaunchError> {
    sqlx::query_scalar::<_, Uuid>(
        "SELECT w.id FROM public.work w JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         WHERE w.id=$1 AND w.deleted_at IS NULL AND (a.user_id=$2 OR $3) FOR SHARE OF w,a",
    )
    .bind(work)
    .bind(scope.user)
    .bind(scope.global)
    .fetch_optional(&mut *db)
    .await?
    .ok_or(LaunchError::NotFound)?;
    inspect(db, work).await
}

async fn inspect(db: &mut PgConnection, work: Uuid) -> Result<Snapshot, LaunchError> {
    let limits = Limits::parse(&params::lock_stored_values(db, params::WORK_BUDGET_NAMES).await?)?;
    let lineage = group(db, work, limits.share_goal).await?;
    let used = usage(db, lineage, None).await?;
    let reserved_tokens = used
        .active_phases
        .saturating_mul(limits.token_reservation());
    let reserved_cost = used.active_phases as f64 * limits.cost_reservation();
    let max_tokens = (limits.tokens > 0).then_some(limits.tokens);
    let max_cost = (limits.cost > 0.0).then_some(limits.cost);
    let max_seconds = (limits.seconds > 0).then_some(limits.seconds);
    Ok(Snapshot {
        enabled: limits.enabled(),
        scope: if lineage.goal.is_some() {
            "goal"
        } else {
            "work_tree"
        },
        provider_hard_cap: false,
        recorded_tokens: used.tokens,
        recorded_cost: used.cost,
        active_phases: used.active_phases,
        reserved_tokens,
        reserved_cost,
        elapsed_seconds: used.elapsed_seconds,
        max_tokens,
        max_cost,
        max_seconds,
        remaining_tokens: max_tokens.map(|n| {
            n.saturating_sub(used.tokens)
                .saturating_sub(reserved_tokens)
                .max(0)
        }),
        remaining_cost: max_cost.map(|n| (n - used.cost - reserved_cost).max(0.0)),
        remaining_seconds: max_seconds.map(|n| (n as f64 - used.elapsed_seconds).max(0.0)),
        observed_at: used.observed_at,
    })
}
