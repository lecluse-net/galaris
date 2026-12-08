//! Work cost evidence comes from physical calls, never parent rollups.
use std::collections::{BTreeMap, HashSet};

use serde::Serialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use super::native_read::Scope;

#[derive(sqlx::FromRow)]
struct CostRow {
    work_id: Uuid,
    call_id: Option<Uuid>,
    purpose: Option<String>,
    status: Option<String>,
    cost: Option<f64>,
    inference_cost: Option<f64>,
    cost_estimated: Option<bool>,
    is_subscription: Option<bool>,
    evidence: Option<Value>,
    restricted: bool,
}

#[derive(Serialize)]
struct Call {
    call_id: Uuid,
    purpose: Option<String>,
    status: String,
    cost: Option<f64>,
    inference_cost: Option<f64>,
    quality: &'static str,
    inference_quality: &'static str,
    source: String,
}

fn valid_cost(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite() && *value >= 0.0)
}

fn call(row: CostRow) -> Option<Call> {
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
        },
        inference_quality,
        source: if subscription { "subscription" } else { source }.into(),
    })
}

fn summary(entries: &[&Call]) -> Value {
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

pub(super) async fn report(
    db: &mut PgConnection,
    actor: Scope,
    id: Uuid,
) -> Result<Option<Value>, sqlx::Error> {
    let rows = sqlx::query_as::<_, CostRow>(
        "WITH RECURSIVE lineage(id) AS (
            SELECT w.id FROM public.work w JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
             WHERE w.id=$1 AND w.deleted_at IS NULL AND ($2 OR a.user_id=$3)
            UNION
            SELECT w.id FROM public.work w JOIN lineage l ON w.parent_id=l.id OR w.source_work_id=l.id
        ), allowed AS (
            SELECT l.id FROM lineage l JOIN public.work w ON w.id=l.id
            LEFT JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
            WHERE $2 OR a.user_id=$3
        ), links AS (
            SELECT DISTINCT link.round_id,link.work_id FROM public.conversation_work_links link
            JOIN allowed w ON w.id=link.work_id
            WHERE NOT EXISTS (SELECT FROM public.conversation_work_links other
                              WHERE other.round_id=link.round_id AND other.work_id<>link.work_id)
        ), mapped AS (
            SELECT a.id AS work_id,c.id AS call_id FROM allowed a JOIN public.llm_calls c ON c.work_id=a.id
            UNION ALL
            SELECT l.work_id,c.id FROM links l JOIN public.llm_calls c ON c.conversation_round_id=l.round_id
             WHERE c.work_id IS NULL AND c.purpose IN ('conversation.work_objective','conversation.task_objective')
        )
        SELECT a.id AS work_id, c.id AS call_id,c.purpose,c.status,c.cost,c.inference_cost,
            c.cost_estimated,c.is_subscription,c.usage->'_galaris_cost' AS evidence,
            (SELECT count(*) FROM allowed) <> (SELECT count(*) FROM lineage) AS restricted
        FROM allowed a LEFT JOIN mapped m ON m.work_id=a.id LEFT JOIN public.llm_calls c ON c.id=m.call_id
        ORDER BY c.started_at,c.id,a.id")
        .bind(id).bind(actor.global).bind(actor.user).fetch_all(db).await?;
    if rows.is_empty() {
        return Ok(None);
    }
    let restricted = rows[0].restricted;
    let work_items = rows
        .iter()
        .map(|row| row.work_id)
        .collect::<HashSet<_>>()
        .len();
    let work_items_without_calls = rows.iter().filter(|row| row.call_id.is_none()).count();
    let calls = rows.into_iter().filter_map(call).collect::<Vec<_>>();
    let mut groups = BTreeMap::<&str, Vec<&Call>>::new();
    for row in &calls {
        groups
            .entry(row.purpose.as_deref().unwrap_or("unknown"))
            .or_default()
            .push(row);
    }
    let by_purpose: BTreeMap<_, _> = groups
        .into_iter()
        .map(|(key, group)| (key, summary(&group)))
        .collect();
    Ok(Some(
        json!({"scope":"recorded_calls","work_uri":format!("galaris://work/{id}"),"work_items":work_items,
        "work_items_without_calls":work_items_without_calls,"restricted":restricted,"summary":summary(&calls.iter().collect::<Vec<_>>()),
        "by_purpose":by_purpose,"verified_success":null,"cost_per_success":null}),
    ))
}
