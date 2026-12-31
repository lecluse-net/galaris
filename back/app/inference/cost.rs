//! Physical inference receipts shared by Work and Lab. Never infer a zero price from a missing receipt.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) async fn inference_summary(pool: &sqlx::PgPool, id: Uuid) -> Result<Value, sqlx::Error> {
    let rows = sqlx::query_as::<_, CostRow>(
        "SELECT c.id AS call_id,c.purpose,c.status,c.cost,c.inference_cost,
         c.cost_estimated,c.is_subscription,c.usage->'_galaris_cost' AS evidence
         FROM public.llm_inference_attempts a
         JOIN public.llm_calls c ON c.inference_attempt_id=a.id
         WHERE a.inference_id=$1 ORDER BY a.number,c.started_at,c.id",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    let entries = rows.into_iter().filter_map(call).collect::<Vec<_>>();
    Ok(summary(&entries.iter().collect::<Vec<_>>()))
}

#[derive(sqlx::FromRow)]
pub(crate) struct CostRow {
    pub(crate) call_id: Option<Uuid>,
    pub(crate) purpose: Option<String>,
    pub(crate) status: Option<String>,
    pub(crate) cost: Option<f64>,
    pub(crate) inference_cost: Option<f64>,
    pub(crate) cost_estimated: Option<bool>,
    pub(crate) is_subscription: Option<bool>,
    pub(crate) evidence: Option<Value>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Call {
    pub(crate) call_id: Uuid,
    pub(crate) purpose: Option<String>,
    pub(crate) status: String,
    pub(crate) cost: Option<f64>,
    pub(crate) inference_cost: Option<f64>,
    pub(crate) quality: String,
    pub(crate) inference_quality: String,
    pub(crate) source: String,
}

fn valid_cost(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite() && *value >= 0.0)
}

pub(crate) fn call(row: CostRow) -> Option<Call> {
    let call_id = row.call_id?;
    let billed = valid_cost(row.cost);
    let mut inference = valid_cost(row.inference_cost);
    let evidence = row.evidence.as_ref();
    let (source, mut quality) =
        if let Some(evidence) = evidence.filter(|data| data["version"] == "llm-cost/v1") {
            let source = evidence["source"].as_str().unwrap_or("unknown");
            (
                source,
                match source {
                    "provider" => "exact",
                    "pricing" => "estimated",
                    _ => "unknown",
                },
            )
        } else {
            (
                "legacy",
                if row.cost_estimated == Some(false) {
                    "exact"
                } else if inference.is_some_and(|cost| cost > 0.0) {
                    "estimated"
                } else {
                    "unknown"
                },
            )
        };
    if inference.is_none() {
        quality = "unknown";
    }
    let subscription = row.is_subscription == Some(true);
    let mut inference_quality = quality;
    if source == "legacy"
        && inference == Some(0.0)
        && billed.is_some_and(|cost| cost > 0.0)
        && !subscription
    {
        inference = None;
        inference_quality = "unknown";
    }
    Some(Call {
        call_id,
        purpose: row.purpose,
        status: row.status.unwrap_or_default(),
        cost: if subscription { Some(0.0) } else { billed },
        inference_cost: inference.filter(|_| quality != "unknown"),
        quality: if subscription {
            "exact"
        } else if billed.is_some() {
            quality
        } else {
            "unknown"
        }
        .to_owned(),
        inference_quality: inference_quality.to_owned(),
        source: if subscription { "subscription" } else { source }.into(),
    })
}

pub(crate) fn summary(entries: &[&Call]) -> Value {
    let exact = entries.iter().filter(|row| row.quality == "exact").count();
    let estimated = entries
        .iter()
        .filter(|row| row.quality == "estimated")
        .count();
    let unknown = entries.len() - exact - estimated;
    let running = entries.iter().filter(|row| row.status == "running").count();
    let recorded_cost = entries.iter().filter_map(|row| row.cost).sum::<f64>();
    let complete = !entries.is_empty() && unknown == 0 && running == 0;
    let inference_cost = (!entries.is_empty()
        && running == 0
        && entries.iter().all(|row| row.inference_cost.is_some()))
    .then(|| {
        entries
            .iter()
            .filter_map(|row| row.inference_cost)
            .sum::<f64>()
    });
    let quality = if complete {
        if estimated == 0 { "exact" } else { "estimated" }
    } else if exact + estimated == 0 {
        "unknown"
    } else {
        "partial"
    };
    json!({"version":"llm-cost-summary/v1", "currency":"USD", "calls":entries.len(), "exact_calls":exact,
        "estimated_calls":estimated, "unknown_calls":unknown, "running_calls":running,
        "failed_calls":entries.iter().filter(|row| !matches!(row.status.as_str(), "running"|"completed")).count(),
        "subscription_calls":entries.iter().filter(|row| row.source == "subscription").count(),
        "recorded_cost":recorded_cost,"total_cost":complete.then_some(recorded_cost),"inference_cost":inference_cost,
        "quality":quality,"entries":entries})
}

type Snapshot = (Uuid, f64, String, Option<Value>);

fn captured(snapshots: Vec<Snapshot>) -> std::collections::BTreeMap<Uuid, Call> {
    let mut entries = std::collections::BTreeMap::new();
    for (id, amount, status, snapshot) in snapshots {
        let mut quality = "unknown";
        if let Some(data) = snapshot
            && data["version"] == "llm-cost-summary/v1"
            && data["recorded_cost"]
                .as_f64()
                .is_some_and(|cost| (cost - amount).abs() <= 1e-12_f64.max(amount.abs() * 1e-9))
            && let Ok(rows) = serde_json::from_value::<Vec<Call>>(data["entries"].clone())
            && rows.iter().all(|row| {
                matches!(
                    row.quality.as_str(),
                    "exact" | "estimated" | "unknown" | "partial"
                ) && row.cost.is_none_or(|v| v >= 0.0)
            })
        {
            if !rows.is_empty() {
                for row in rows {
                    entries.insert(row.call_id, row);
                }
                continue;
            }
            if data["total_cost"].as_f64() == Some(0.0) {
                quality = match data["quality"].as_str() {
                    Some("exact") => "exact",
                    Some("estimated") => "estimated",
                    _ => "unknown",
                };
            }
        }
        entries.insert(
            id,
            Call {
                call_id: id,
                status,
                purpose: None,
                cost: Some(amount),
                inference_cost: None,
                quality: quality.to_owned(),
                inference_quality: "unknown".into(),
                source: "result_snapshot".into(),
            },
        );
    }
    entries
}

/// Replace captured amounts by any newer authoritative charge, including an
/// attempt that lost its publishing lease after contacting the provider.
/// A prefix may repeat or overlap another group. Keep each output independent.
pub(crate) async fn correlated_batch(
    db: &mut sqlx::PgConnection,
    groups: Vec<(String, Vec<Snapshot>)>,
) -> Result<Vec<Value>, sqlx::Error> {
    #[derive(sqlx::FromRow)]
    struct Charge {
        ordinal: i64,
        #[sqlx(flatten)]
        row: CostRow,
    }

    if groups.is_empty() {
        return Ok(Vec::new());
    }
    let (prefixes, mut entries): (Vec<_>, Vec<_>) = groups.into_iter()
        .map(|(prefix, snapshots)| (prefix, captured(snapshots)))
        .unzip();
    use futures_util::TryStreamExt;
    let mut charges = sqlx::query_as::<_, Charge>(
        "SELECT g.ordinal,c.id AS call_id,c.purpose,c.status,c.cost,c.inference_cost,
                c.cost_estimated,c.is_subscription,c.usage->'_galaris_cost' AS evidence
         FROM unnest($1::text[]) WITH ORDINALITY AS g(prefix,ordinal)
         JOIN public.llm_calls c ON starts_with(c.correlation_ref,g.prefix)",
    )
    .bind(prefixes)
    .fetch(db);
    while let Some(Charge { ordinal, row }) = charges.try_next().await? {
        if let Some(row) = call(row) {
            entries[ordinal as usize - 1].insert(row.call_id, row);
        }
    }
    Ok(entries.into_iter().map(|group| summary(&group.values().collect::<Vec<_>>())).collect())
}
