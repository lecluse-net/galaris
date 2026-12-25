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
    AND p.provider_type <> 'ollama'
    AND (l.pricing_updated_at IS NULL OR l.pricing_updated_at<b.night)";

async fn next_delay(
    state: &AppState,
    zone: &str,
    reference: Option<DateTime<Utc>>,
) -> Result<Duration, sqlx::Error> {
    // Recompute after applying prices. A failed or interrupted claim keeps
    // its durable 30-minute retry. A skipped lock or full page may be due now.
    let ms: i64 = sqlx::query_scalar(&format!(
        "{BOUNDS}, retries AS (
            SELECT min(coalesce(l.pricing_last_attempt_at+interval '30 minutes',b.at)) AS due
            {PENDING}
        )
        SELECT ceil(1000*extract(epoch FROM least(next_night,due)-at))::bigint
        FROM bounds CROSS JOIN retries",
    ))
    .bind(zone)
    .bind(reference)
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
    sqlx::query_as(&format!(
        "{BOUNDS}, selected AS (
            SELECT l.id,p.updated_at AS provider_revision,b.at
            {PENDING}
            AND (l.pricing_last_attempt_at IS NULL OR l.pricing_last_attempt_at<=b.at-interval '30 minutes')
            ORDER BY l.pricing_last_attempt_at NULLS FIRST,l.id LIMIT 100
            FOR UPDATE OF l SKIP LOCKED
        ) UPDATE public.llms l SET pricing_last_attempt_at=s.at FROM selected s WHERE l.id=s.id
          RETURNING l.id,l.llm_provider_id,l.llm_name,l.primary_capability,l.updated_at,
                    l.pricing_last_attempt_at AS attempted_at,s.provider_revision",
    )).bind(zone).bind(reference).fetch_all(&state.pool).await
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
        let duration = Duration::from_secs(120);
        let prices = tokio::time::timeout(
            duration,
            collect(state, &provider, &claims, &models_dev::CATALOG),
        )
        .await
        .unwrap_or_default();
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
        if let Ok(Ok(prices)) =
            tokio::time::timeout(Duration::from_secs(30), catalog.prices(id, &names)).await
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
        if let Ok(Ok(models)) = tokio::time::timeout(
            Duration::from_secs(45),
            discover_live(state, provider, capability),
        )
        .await
        {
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
mod tests {
    use super::*;
    use crate::app::harness::contracts::{
        InferenceOrigin, InferenceRequest, ModelParameters, Output,
    };
    use crate::app::llm::{
        inference_router::ownership_tests::token,
        store::{InferenceAuthority, InferenceStore},
        worker::{execute, tests::stream_answer},
    };
    use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::get};
    use futures_util::FutureExt;
    use sqlx::PgPool;
    use std::panic::{AssertUnwindSafe, resume_unwind};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    async fn priced_call(state: &AppState, user: i32, llm_id: i32) {
        let run_id = Uuid::new_v4();
        let request = InferenceRequest {
            run_id,
            llm_id,
            origin: InferenceOrigin::Standalone,
            prompt: "Synthetic price check".into(),
            system_prompt: String::new(),
            history: vec![],
            parameters: ModelParameters::default(),
            output: Output::Text,
            purpose: "inference.fixture".into(),
            deadline_seconds: Some(10.0),
        };
        let authority = InferenceAuthority {
            requester_user_id: Some(user),
            authenticated_direct: true,
            ..Default::default()
        };
        let store = InferenceStore::new(state.pool.clone());
        crate::app::agent::execution::submit_owned(&store, run_id, &json!(request), &authority, false)
            .await
            .unwrap();
        execute(run_id, &store, &state.pool, None, &state.shutdown)
            .await
            .unwrap();
    }

    #[test]
    fn public_rates_are_only_replaced_by_valid_live_rates() {
        let mut rates = Prices::new();
        merge_rates(
            &mut rates,
            &json!({"input":2.0,"cached_input":1.0,"output":6.0}),
            "models.dev",
        );
        merge_rates(
            &mut rates,
            &json!({"input":"0","cached_input":-2,"output":true,"request":3}),
            "provider",
        );
        assert_eq!(
            rates,
            BTreeMap::from([
                ("input".into(), (0.0, "provider")),
                ("cached_input".into(), (1.0, "models.dev")),
                ("output".into(), (6.0, "models.dev")),
            ])
        );
    }

    #[tokio::test]
    #[ignore = "requires the synchronized disposable Rust integration database"]
    async fn postgres_provider_pricing_does_not_overwrite_a_newer_model_edit() {
        let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT current_database()")
                .fetch_one(&pool)
                .await
                .unwrap(),
            "rust_test"
        );
        let state = AppState {
            pool,
            encryption: None,
            secure_cookies: false,
            shutdown: CancellationToken::new(),
        };
        let marker = Uuid::new_v4();
        let (user, _) = token(&state.pool, "price-check", false).await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let api = Router::new()
            .route(
                "/v1/chat/completions",
                axum::routing::post(|| async { stream_answer("current", "Price check") }),
            )
            .route(
                "/v1/models",
                get(|| async {
                    Json(json!({"data":[
                        {"id":"current","pricing":{"prompt":"0.000002","completion":"0.000001"}},
                        {"id":"edited","pricing":{"prompt":"0.000002","completion":"0.000001"}}
                    ]}))
                }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
        let provider: i32 = sqlx::query_scalar(
            "INSERT INTO public.llm_providers(name,base_url,provider_type,api_key)
            VALUES($1,$2,'openai_compatible','synthetic') RETURNING id",
        )
        .bind(format!("Synthetic price provider {marker}"))
        .bind(&base)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        let mut ids = Vec::new();
        for variant in ["edited", "current"] {
            let id: i32 = sqlx::query_scalar(
                "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,
                cost_per_input_token,cost_per_output_token,pricing) VALUES($1,$2,$3,$3,1,1,'{\"input\":1}') RETURNING id",
            )
            .bind(provider)
            .bind(format!("{variant}-{marker}"))
            .bind(variant)
            .fetch_one(&state.pool)
            .await
            .unwrap();
            ids.push(id);
        }
        priced_call(&state, user, ids[1]).await;
        let jobs: Vec<_> = claim(&state, "Europe/Paris")
            .await
            .unwrap()
            .into_iter()
            .filter(|claim| ids.contains(&claim.id))
            .collect();
        assert_eq!(jobs.len(), 2);
        assert!(
            !claim(&state, "Europe/Paris")
                .await
                .unwrap()
                .iter()
                .any(|claim| ids.contains(&claim.id))
        );
        sqlx::query(
            "UPDATE public.llms SET cost_per_input_token=7,pricing='{\"input\":7}',updated_at=now()
            WHERE id=$1",
        )
        .bind(ids[0])
        .execute(&state.pool)
        .await
        .unwrap();
        let connection = provider_admin::read(&state.pool, provider)
            .await
            .ok()
            .unwrap();
        let catalog = models_dev::Catalog::for_test(&base);
        let rates = collect(&state, &connection, &jobs, &catalog).await;
        assert_eq!(
            rates.len(),
            2,
            "both HTTP rates must exist before testing stale edits"
        );
        apply(&state, &connection, &jobs, &rates).await.unwrap();
        let rows: Vec<(Option<f64>, Value, Value)> = sqlx::query_as(
            "SELECT cost_per_input_token,pricing,pricing_provenance
            FROM public.llms WHERE id=ANY($1) ORDER BY id",
        )
        .bind(&ids)
        .fetch_all(&state.pool)
        .await
        .unwrap();
        assert_eq!(rows[0], (Some(7.0), json!({"input":7}), json!({})));
        assert_eq!(rows[1].0, Some(2.0));
        assert_eq!(rows[1].1["input"], 2.0);
        assert_eq!(rows[1].2["input"]["source"], "provider");
        priced_call(&state, user, ids[1]).await;
        let paid:Vec<(i32, f64, f64)>=sqlx::query_as(
            "SELECT total_tokens, round(cost::numeric,9)::float8, (usage#>>'{_galaris_cost,input_rate}')::float8
             FROM public.llm_calls WHERE llm_id=$1 AND status='completed' ORDER BY started_at"
        ).bind(ids[1]).fetch_all(&state.pool).await.unwrap();
        assert_eq!(paid, vec![(10, 0.000010, 1.0), (10, 0.000017, 2.0)]);
        server.abort();
        // A restart before the next 03:00 local cutoff does not reprice the
        // same model. Spring and autumn transitions use different UTC cutoffs.
        for (previous, before, due) in [
            (
                "2026-03-28T02:00:00Z",
                "2026-03-29T00:59:59Z",
                "2026-03-29T01:00:00Z",
            ),
            (
                "2026-10-24T01:00:00Z",
                "2026-10-25T01:59:59Z",
                "2026-10-25T02:00:00Z",
            ),
        ] {
            sqlx::query(
                "UPDATE public.llms SET pricing_updated_at=$1, pricing_last_attempt_at=NULL,
                pricing_auto_update=(id=$2) WHERE id=ANY($3)",
            )
            .bind(previous.parse::<DateTime<Utc>>().unwrap())
            .bind(ids[1])
            .bind(&ids)
            .execute(&state.pool)
            .await
            .unwrap();
            for (at, count, delay) in [(before, 0, 1), (due, 1, 1800), (due, 0, 1800)] {
                let reference = Some(at.parse().unwrap());
                let ready = claim_at(&state, "Europe/Paris", reference)
                    .await
                    .unwrap();
                let selected: Vec<_> = ready.iter().filter(|row| ids.contains(&row.id)).collect();
                assert_eq!(selected.len(), count, "price refresh at {at}");
                assert!(
                    selected.iter().all(|row| row.id == ids[1]),
                    "manual prices are excluded"
                );
                // A restart uses the database's local cutoff, then the
                // persisted retry deadline if a claim did not finish.
                assert_eq!(
                    next_delay(&state, "Europe/Paris", reference).await.unwrap(),
                    Duration::from_secs(delay),
                    "next price refresh after {at}"
                );
            }
        }
    }

    #[tokio::test]
    #[ignore = "requires the synchronized disposable Rust integration database"]
    async fn postgres_provider_pricing_cannot_persist_catalog_aliases_or_failed_refreshes() {
        let _fixture = crate::bridge::openai::codex::FIXTURE_LOCK.lock().await;
        let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT current_database()")
                .fetch_one(&pool)
                .await
                .unwrap(),
            "rust_test"
        );
        let state = AppState {
            pool,
            encryption: None,
            secure_cookies: false,
            shutdown: CancellationToken::new(),
        };
        let marker = Uuid::new_v4().simple().to_string();
        // The Codex pricing worker admits public rates without contacting a user subscription.
        let provider: i32 = sqlx::query_scalar(
            "INSERT INTO public.llm_providers(name,catalog_code,provider_type,base_url)
             VALUES($1,'openai-chatgpt','openai_chatgpt','https://chatgpt.com/backend-api/codex') RETURNING id",
        )
        .bind(format!("Synthetic catalogue pricing {marker}"))
        .fetch_one(&state.pool)
        .await
        .unwrap();
        let result = AssertUnwindSafe(exercise_catalogue_prices(&state, provider, &marker))
            .catch_unwind()
            .await;
        // Release the unique built-in connection even when a fixture assertion
        // panics. The shared PostgreSQL runner tests managed Codex after this.
        let cleanup = sqlx::query(
            "UPDATE public.llm_providers SET deleted_at=clock_timestamp(),is_active=false WHERE id=$1",
        )
        .bind(provider)
        .execute(&state.pool)
        .await;
        if let Err(panic) = result {
            if let Err(error) = cleanup {
                tracing::error!(%error, "Could not release the Codex pricing fixture");
            }
            resume_unwind(panic);
        }
        assert_eq!(cleanup.unwrap().rows_affected(), 1);
    }

    async fn exercise_catalogue_prices(state: &AppState, provider: i32, marker: &str) {
        let mut ids = Vec::new();
        for (prefix, model) in [("exact", "catalog/model"), ("other", "other/model")] {
            let id: i32 = sqlx::query_scalar(
                "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,cost_per_input_token,pricing)
                 VALUES($1,$2,$3,$3,9,'{\"input\":9}') RETURNING id",
            )
            .bind(provider)
            .bind(format!("{prefix}-{marker}"))
            .bind(model)
            .fetch_one(&state.pool)
            .await
            .unwrap();
            ids.push(id);
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/api.json", listener.local_addr().unwrap());
        let unavailable = Arc::new(AtomicBool::new(false));
        let toggle = unavailable.clone();
        let router = Router::new().route(
            "/api.json",
            get(move || {
                let failed = toggle.load(Ordering::SeqCst);
                async move {
                    if failed {
                        StatusCode::SERVICE_UNAVAILABLE.into_response()
                    } else {
                        Json(json!({"openai":{"models":{
                            "catalog/model":{"cost":{"input":2,"output":4}},
                            "model":{"cost":{"input":999}},
                        }}}))
                        .into_response()
                    }
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let catalog = models_dev::Catalog::for_test(&endpoint);
        let connection = provider_admin::read(&state.pool, provider).await.unwrap();
        let jobs: Vec<_> = claim(state, "UTC")
            .await
            .unwrap()
            .into_iter()
            .filter(|claim| ids.contains(&claim.id))
            .collect();
        assert_eq!(jobs.len(), 2);
        let rates = collect(state, &connection, &jobs, &catalog).await;
        apply(state, &connection, &jobs, &rates).await.unwrap();
        let first = read_rates(&state.pool, &ids).await;
        assert_eq!(first[0].0, Some(2.0));
        assert_eq!(first[0].1["input"]["source"], "models.dev");
        assert!(first[0].2.is_some() && first[0].3.is_none());
        assert_eq!(
            first[1],
            (Some(9.0), json!({}), None, Some("unavailable".into()))
        );

        // Simulate the next claimed run after explicit invalidation of the public catalogue.
        let previous: DateTime<Utc> = sqlx::query_scalar(
            "UPDATE public.llms SET pricing_updated_at=now()-interval '2 days',
                pricing_last_attempt_at=now()-interval '31 minutes' WHERE id=$1 RETURNING pricing_updated_at",
        )
        .bind(ids[0])
        .fetch_one(&state.pool)
        .await.unwrap();
        unavailable.store(true, Ordering::SeqCst);
        catalog.clear().await;
        let jobs: Vec<_> = claim(state, "UTC")
            .await
            .unwrap()
            .into_iter()
            .filter(|claim| ids.contains(&claim.id))
            .collect();
        assert_eq!(jobs.len(), 1);
        let rates = collect(state, &connection, &jobs, &catalog).await;
        assert!(rates.is_empty());
        apply(state, &connection, &jobs, &rates).await.unwrap();
        assert_eq!(
            read_rates(&state.pool, &ids).await[0],
            (
                Some(2.0),
                first[0].1.clone(),
                Some(previous),
                Some("unavailable".into())
            ),
        );
        server.abort();
    }

    type StoredRate = (Option<f64>, Value, Option<DateTime<Utc>>, Option<String>);

    async fn read_rates(pool: &PgPool, ids: &[i32]) -> Vec<StoredRate> {
        sqlx::query_as(
            "SELECT cost_per_input_token,pricing_provenance,pricing_updated_at,pricing_refresh_error
             FROM public.llms WHERE id=ANY($1) ORDER BY id",
        )
        .bind(ids)
        .fetch_all(pool)
        .await
        .unwrap()
    }
}
