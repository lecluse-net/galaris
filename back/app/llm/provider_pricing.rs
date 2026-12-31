//! Nightly provider-rate refresh. Claims and writes are separate from network I/O.
use std::{collections::BTreeMap, time::Duration};

use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};
use sqlx::FromRow;
use tokio::time::Instant;

use super::{
    provider_admin::{self, CHATGPT, Provider},
    provider_resources::{discover_live, number},
};
use crate::{bridge::models_dev, core::http::AppState};

const RATES: &[&str] = &["input", "cached_input", "output"];
type Prices = BTreeMap<String, (f64, &'static str)>;

#[derive(FromRow)]
struct Claim {
    id: i32,
    llm_provider_id: i32,
    llm_name: String,
    primary_capability: String,
    updated_at: Option<DateTime<Utc>>,
    attempted_at: DateTime<Utc>,
    provider_revision: Option<DateTime<Utc>>,
}

pub(crate) async fn serve(state: AppState) {
    let cadence = Duration::from_secs(60);
    let mut ticker = crate::app::signals::PRICING.clock(cadence);
    let mut zone = None;
    loop {
        tokio::select! {
            biased;
            _ = state.shutdown.cancelled() => return,
            _ = ticker.tick() => (),
        }
        let _permit = tokio::select! {
            biased;
            _ = state.shutdown.cancelled() => return,
            permit = crate::core::health::rollout::admitted() => permit,
        };
        // A burst of configuration edits must not accelerate public API
        // requests. Preserve the previous maximum of one batch per minute.
        let earliest = Instant::now() + cadence;
        ticker.not_before(earliest);
        tokio::select! {
            biased;
            _ = state.shutdown.cancelled() => return,
            result = cycle(&state, &mut zone) => match result {
                Ok(delay) => ticker.at(Instant::now() + delay),
                Err(error) => {
                    ticker.at(earliest);
                    tracing::warn!(cause=%crate::core::dbadmin::DbAdminError::from(error),"Model pricing refresh failed");
                }
            },
        }
    }
}

async fn cycle(
    state: &AppState,
    zone: &mut Option<(String, String)>,
) -> Result<Duration, sqlx::Error> {
    let requested = std::env::var("TZ").unwrap_or_else(|_| "UTC".into());
    // Keep PostgreSQL's own names and historical UTC fallback. Consult its
    // timezone catalogue only on first use and after a timezone change.
    if zone.as_ref().is_none_or(|(old, _)| old != &requested) {
        let valid = sqlx::query_scalar(
            "SELECT coalesce((SELECT name FROM pg_timezone_names WHERE name=$1),'UTC')",
        )
        .bind(&requested)
        .fetch_one(&state.pool)
        .await?;
        *zone = Some((requested, valid));
    }
    let name = &zone.as_ref().expect("validated timezone").1;
    let delay = next_delay(state, name, None).await?;
    if !delay.is_zero() {
        return Ok(delay);
    }
    refresh(state, name).await?;
    next_delay(state, name, None).await
}

// Both cutoffs are local wall times. Adding 24 hours to an absolute instant
// would move the next refresh across the spring and autumn transitions.
const BOUNDS: &str = "WITH wall AS (
    SELECT coalesce($2::timestamptz,now()) AS at, $1::text AS zone
), local_day AS (
    SELECT at,zone,date_trunc('day',(at AT TIME ZONE zone)-interval '3 hours')
        +interval '3 hours' AS start_at FROM wall
), bounds AS (
    SELECT at,start_at AT TIME ZONE zone AS night,
        (start_at+interval '1 day') AT TIME ZONE zone AS next_night FROM local_day
)";

const PENDING: &str = "FROM public.llms l JOIN public.llm_providers p ON p.id=l.llm_provider_id
    CROSS JOIN bounds b WHERE l.deleted_at IS NULL AND p.deleted_at IS NULL
    AND l.pricing_auto_update AND l.resource_type='model' AND p.is_active
    AND p.provider_type <> ALL($3)
    AND (l.pricing_updated_at IS NULL OR l.pricing_updated_at<b.night)";

async fn next_delay(
    state: &AppState,
    zone: &str,
    reference: Option<DateTime<Utc>>,
) -> Result<Duration, sqlx::Error> {
    // Recompute after applying prices. A failed or interrupted claim keeps
    // its durable 30-minute retry. A skipped lock or full page may be due now.
    let ms: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "{BOUNDS}, retries AS (
            SELECT min(coalesce(l.pricing_last_attempt_at+interval '30 minutes',b.at)) AS due
            {PENDING}
        )
        SELECT ceil(1000*extract(epoch FROM least(next_night,due)-at))::bigint
        FROM bounds CROSS JOIN retries",
    )))
    .bind(zone)
    .bind(reference)
    .bind(super::provider_catalog::MANAGED_TYPES.as_slice())
    .fetch_one(&state.pool)
    .await?;
    Ok(Duration::from_millis(ms.max(0) as u64))
}

async fn claim(state: &AppState, zone: &str) -> Result<Vec<Claim>, sqlx::Error> {
    claim_at(state, zone, None).await
}

async fn claim_at(
    state: &AppState,
    zone: &str,
    reference: Option<DateTime<Utc>>,
) -> Result<Vec<Claim>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{BOUNDS}, selected AS (
            SELECT l.id,p.updated_at AS provider_revision,b.at
            {PENDING}
            AND (l.pricing_last_attempt_at IS NULL OR l.pricing_last_attempt_at<=b.at-interval '30 minutes')
            ORDER BY l.pricing_last_attempt_at NULLS FIRST,l.id LIMIT 100
            FOR UPDATE OF l SKIP LOCKED
        ) UPDATE public.llms l SET pricing_last_attempt_at=s.at FROM selected s WHERE l.id=s.id
          RETURNING l.id,l.llm_provider_id,l.llm_name,l.primary_capability,l.updated_at,
                    l.pricing_last_attempt_at AS attempted_at,s.provider_revision",
    ))).bind(zone).bind(reference)
        .bind(super::provider_catalog::MANAGED_TYPES.as_slice()).fetch_all(&state.pool).await
}

async fn refresh(state: &AppState, zone: &str) -> Result<(), sqlx::Error> {
    let mut jobs = BTreeMap::<i32, Vec<Claim>>::new();
    for claim in claim(state, zone).await? {
        jobs.entry(claim.llm_provider_id).or_default().push(claim);
    }
    if !jobs.is_empty() {
        models_dev::CATALOG.clear().await;
    }
    for (id, claims) in jobs {
        let Ok(provider) = provider_admin::read(&state.pool, id).await else {
            continue;
        };
        let prices = collect(state, &provider, &claims, &models_dev::CATALOG).await;
        apply(state, &provider, &claims, &prices).await?;
    }
    Ok(())
}

async fn collect(
    state: &AppState,
    provider: &Provider,
    claims: &[Claim],
    catalog: &models_dev::Catalog<'_>,
) -> BTreeMap<i32, Prices> {
    let mut result = BTreeMap::<i32, Prices>::new();
    if let Some(id) = provider
        .legacy_profile()
        .and_then(|profile| profile.models_dev_id)
    {
        let names = claims
            .iter()
            .map(|claim| claim.llm_name.as_str())
            .collect::<Vec<_>>();
        if let Ok(prices) = catalog.prices(id, &names).await
        {
            for claim in claims {
                if let Some(model_prices) = prices.get(&claim.llm_name) {
                    merge_rates(
                        result.entry(claim.id).or_default(),
                        model_prices,
                        "models.dev",
                    );
                }
            }
        }
    }
    // Subscription catalog credentials are not needed to refresh public valuations.
    if provider.catalog_code.as_deref() == Some(CHATGPT) {
        return result;
    }
    let mut usages = BTreeMap::<&str, Vec<&Claim>>::new();
    for claim in claims {
        usages
            .entry(&claim.primary_capability)
            .or_default()
            .push(claim);
    }
    for (capability, claims) in usages {
        if let Ok(models) = discover_live(state, provider, capability).await {
            let live: BTreeMap<_, _> = models
                .iter()
                .filter(|row| row["resource_type"] == "model")
                .filter_map(|row| Some((row["id"].as_str()?, &row["pricing"])))
                .collect();
            for claim in claims {
                if let Some(prices) = live.get(claim.llm_name.as_str()) {
                    merge_rates(result.entry(claim.id).or_default(), prices, "provider");
                }
            }
        }
    }
    result
}

fn merge_rates(prices: &mut Prices, input: &Value, source: &'static str) {
    for &rate in RATES {
        if let Some(value) = number(&input[rate]).filter(|n| *n >= 0.0) {
            prices.insert(rate.to_owned(), (value, source));
        }
    }
}

async fn apply(
    state: &AppState,
    p: &Provider,
    claims: &[Claim],
    prices: &BTreeMap<i32, Prices>,
) -> Result<(), sqlx::Error> {
    let mut tx = state.pool.begin().await?;
    let current = sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.llm_providers WHERE id=$1 AND is_active AND deleted_at IS NULL
        AND updated_at IS NOT DISTINCT FROM $2 FOR SHARE",
    )
    .bind(p.id)
    .bind(p.updated_at)
    .fetch_optional(&mut *tx)
    .await?;
    if current.is_none() {
        return Ok(());
    }
    for claim in claims
        .iter()
        .filter(|claim| claim.provider_revision == p.updated_at)
    {
        let rates = prices.get(&claim.id);
        let now = Utc::now();
        let data: Map<String, Value> = rates
            .into_iter()
            .flatten()
            .map(|(key, (value, _))| (key.clone(), json!(value)))
            .collect();
        let provenance: Map<String, Value> = rates
            .into_iter()
            .flatten()
            .map(|(key, (_, source))| {
                (
                    key.clone(),
                    json!({"source":source,"updated_at":now.to_rfc3339()}),
                )
            })
            .collect();
        sqlx::query(
            "UPDATE public.llms SET pricing=pricing || $5, pricing_provenance=pricing_provenance || $6,
            cost_per_input_token=COALESCE(($5->>'input')::float,cost_per_input_token),
            cost_per_cached_input_token=COALESCE(($5->>'cached_input')::float,cost_per_cached_input_token),
            cost_per_output_token=COALESCE(($5->>'output')::float,cost_per_output_token),
            pricing_updated_at=CASE WHEN $5='{}'::jsonb THEN pricing_updated_at ELSE $7 END,
            pricing_refresh_error=CASE WHEN $5='{}'::jsonb THEN 'unavailable' ELSE NULL END
            WHERE id=$1 AND llm_provider_id=$2 AND updated_at IS NOT DISTINCT FROM $3
            AND pricing_last_attempt_at=$4 AND pricing_auto_update AND deleted_at IS NULL",
        ).bind(claim.id).bind(p.id).bind(claim.updated_at).bind(claim.attempted_at)
            .bind(Value::Object(data)).bind(Value::Object(provenance)).bind(now).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
#[path = "tests/provider_pricing/mod.rs"]
mod tests;
