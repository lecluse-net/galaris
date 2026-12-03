//! Cost evidence over the physical call journal. Never load provider payloads.

use std::collections::{BTreeMap, BTreeSet};

use galaris_database::{Error, PgConnection, PgRow, Row, query};
use serde::Serialize;

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Quality {
    Exact,
    Estimated,
    Partial,
    Unknown,
}

#[derive(Clone, Serialize)]
struct CallCost {
    call_id: String,
    status: String,
    purpose: Option<String>,
    cost: Option<f64>,
    inference_cost: Option<f64>,
    quality: Quality,
    inference_quality: Quality,
    source: String,
}

#[derive(Serialize)]
pub struct CostSummary {
    version: &'static str,
    currency: &'static str,
    calls: usize,
    exact_calls: usize,
    estimated_calls: usize,
    unknown_calls: usize,
    running_calls: usize,
    failed_calls: usize,
    subscription_calls: usize,
    recorded_cost: f64,
    total_cost: Option<f64>,
    inference_cost: Option<f64>,
    quality: Quality,
    entries: Vec<CallCost>,
}

pub struct TaskCostEvidence {
    pub tasks_with_calls: usize,
    pub summary: CostSummary,
    pub by_purpose: BTreeMap<String, CostSummary>,
}

/// Attribute physical evidence to permitted tasks. An unclaimed preparation
/// call belongs to a Task only if its round is linked to exactly one Task in
/// the entire database, not just one in the caller's visible portion.
pub async fn task_costs(
    connection: &mut PgConnection,
    tasks: &[String],
) -> Result<TaskCostEvidence, Error> {
    let rows = if tasks.is_empty() {
        Vec::new()
    } else {
        query(TASK_COSTS).bind(tasks).fetch_all(connection).await?
    };
    let mut group = BTreeMap::<String, Vec<CallCost>>::new();
    let mut covered = BTreeSet::<String>::new();
    let mut entries = Vec::with_capacity(rows.len());
    for row in rows {
        covered.insert(row.try_get("attributed_task")?);
        let call = evidence(&row)?;
        let purpose = call
            .purpose
            .as_deref()
            .filter(|purpose| !purpose.is_empty())
            .unwrap_or("unknown");
        group
            .entry(purpose.to_owned())
            .or_default()
            .push(call.clone());
        entries.push(call);
    }
    Ok(TaskCostEvidence {
        tasks_with_calls: covered.len(),
        summary: summarize(entries)?,
        by_purpose: group
            .into_iter()
            .map(|(purpose, entries)| summarize(entries).map(|report| (purpose, report)))
            .collect::<Result<_, _>>()?,
    })
}

const TASK_COSTS: &str = "
    WITH allowed(task_id) AS MATERIALIZED (SELECT unnest($1::text[]::uuid[])),
    linked AS (
        SELECT l.task_id, l.round_id FROM public.conversation_task_links AS l JOIN allowed USING (task_id)
    ),
    unambiguous AS (
        SELECT l.round_id FROM public.conversation_task_links AS l
        JOIN (SELECT DISTINCT round_id FROM linked) AS candidate USING (round_id)
        GROUP BY l.round_id HAVING count(DISTINCT l.task_id) = 1
    ),
    calls AS (
        SELECT c.task_id AS attributed_task, c.id AS call_id
        FROM public.llm_calls AS c JOIN allowed USING (task_id)
        UNION ALL
        SELECT DISTINCT linked.task_id, call.id
        FROM linked JOIN unambiguous USING (round_id)
        JOIN public.llm_calls AS call ON call.conversation_round_id = linked.round_id
        WHERE call.task_id IS NULL AND call.purpose = 'conversation.task_objective'
    )
    SELECT calls.attributed_task::text AS attributed_task, calls.call_id::text AS call_id,
           c.status, c.purpose, c.cost, c.inference_cost, c.cost_estimated, c.is_subscription,
           c.usage->'_galaris_cost'->>'version' AS version,
           c.usage->'_galaris_cost'->>'source' AS source
    FROM calls JOIN public.llm_calls AS c ON c.id = calls.call_id";

fn amount(value: f64) -> Option<f64> {
    (value.is_finite() && value >= 0.0).then_some(value)
}

fn evidence(row: &PgRow) -> Result<CallCost, Error> {
    let billed = amount(row.try_get("cost")?);
    let mut inferred = amount(row.try_get("inference_cost")?);
    let subscription: bool = row.try_get("is_subscription")?;
    let (source, mut quality) = match row.try_get::<Option<&str>, _>("version")? {
        Some("llm-cost/v1") => {
            let source = row
                .try_get::<Option<&str>, _>("source")?
                .unwrap_or("unknown");
            let quality = match source {
                "provider" => Quality::Exact,
                "pricing" => Quality::Estimated,
                _ => Quality::Unknown,
            };
            (source, quality)
        }
        _ => {
            let quality = if !row.try_get::<bool, _>("cost_estimated")? {
                Quality::Exact
            } else if inferred.is_some_and(|cost| cost != 0.0) {
                Quality::Estimated
            } else {
                Quality::Unknown
            };
            ("legacy", quality)
        }
    };
    if inferred.is_none() {
        quality = Quality::Unknown;
    }
    let mut inference_quality = quality;
    if source == "legacy"
        && inferred == Some(0.0)
        && billed.is_some_and(|cost| cost > 0.0)
        && !subscription
    {
        inferred = None;
        inference_quality = Quality::Unknown;
    }
    Ok(CallCost {
        call_id: row.try_get("call_id")?,
        status: row.try_get("status")?,
        purpose: row.try_get("purpose")?,
        cost: if subscription { Some(0.0) } else { billed },
        inference_cost: if quality == Quality::Unknown {
            None
        } else {
            inferred
        },
        quality: if subscription {
            Quality::Exact
        } else if billed.is_some() {
            quality
        } else {
            Quality::Unknown
        },
        inference_quality,
        source: if subscription { "subscription" } else { source }.to_owned(),
    })
}

fn summarize(entries: Vec<CallCost>) -> Result<CostSummary, Error> {
    let calls = entries.len();
    let exact = entries
        .iter()
        .filter(|row| row.quality == Quality::Exact)
        .count();
    let estimated = entries
        .iter()
        .filter(|row| row.quality == Quality::Estimated)
        .count();
    let unknown = calls - exact - estimated;
    let running = entries.iter().filter(|row| row.status == "running").count();
    let sum = accurate_sum(entries.iter().filter_map(|row| row.cost))?;
    let complete = calls != 0 && unknown == 0 && running == 0;
    let inference =
        if calls != 0 && running == 0 && entries.iter().all(|row| row.inference_cost.is_some()) {
            Some(accurate_sum(
                entries.iter().filter_map(|row| row.inference_cost),
            )?)
        } else {
            None
        };
    Ok(CostSummary {
        version: "llm-cost-summary/v1",
        currency: "USD",
        calls,
        exact_calls: exact,
        estimated_calls: estimated,
        unknown_calls: unknown,
        running_calls: running,
        failed_calls: entries
            .iter()
            .filter(|row| !matches!(row.status.as_str(), "completed" | "running"))
            .count(),
        subscription_calls: entries
            .iter()
            .filter(|row| row.source == "subscription")
            .count(),
        recorded_cost: sum,
        total_cost: complete.then_some(sum),
        inference_cost: inference,
        quality: if complete && estimated != 0 {
            Quality::Estimated
        } else if complete {
            Quality::Exact
        } else if exact + estimated != 0 {
            Quality::Partial
        } else {
            Quality::Unknown
        },
        entries,
    })
}

/// Non-overlapping compensated partials, with the same final rounding as the
/// Python fsum used by the legacy report. A few large charges must not swallow
/// fractional charges simply because SQL returned them in a different order.
fn accurate_sum(amounts: impl Iterator<Item = f64>) -> Result<f64, Error> {
    let mut partials: Vec<f64> = Vec::new();
    for mut x in amounts {
        let mut next = 0;
        for index in 0..partials.len() {
            let mut y = partials[index];
            if x.abs() < y.abs() {
                std::mem::swap(&mut x, &mut y);
            }
            let hi = x + y;
            let lo = y - (hi - x);
            if lo != 0.0 {
                partials[next] = lo;
                next += 1;
            }
            x = hi;
        }
        if !x.is_finite() {
            return Err(Error::Protocol("LLM cost summary overflow".into()));
        }
        partials.truncate(next);
        if x != 0.0 {
            partials.push(x);
        }
    }
    let mut hi = partials.pop().unwrap_or(0.0);
    while let Some(y) = partials.pop() {
        let x = hi;
        hi = x + y;
        let lo = y - (hi - x);
        if lo != 0.0 {
            if partials
                .last()
                .is_some_and(|next| next.is_sign_positive() == lo.is_sign_positive())
            {
                let double = lo * 2.0;
                let rounded = hi + double;
                if rounded - hi == double {
                    hi = rounded;
                }
            }
            break;
        }
    }
    if hi.is_finite() {
        Ok(hi)
    } else {
        Err(Error::Protocol("LLM cost summary overflow".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::accurate_sum;

    #[test]
    fn aggregate_retains_fractional_amounts_independent_of_order() {
        let amounts = [1.0e16, 1.0, 1.0];
        assert_eq!(
            accurate_sum(amounts.into_iter()).unwrap(),
            10_000_000_000_000_002.0
        );
        assert_eq!(
            accurate_sum(amounts.into_iter().rev()).unwrap(),
            10_000_000_000_000_002.0
        );
        assert!(accurate_sum([f64::MAX, f64::MAX].into_iter()).is_err());
    }
}
