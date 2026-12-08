//! Read and summarize historical judgments without re-running inference.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

#[derive(Serialize)]
pub(super) struct Report {
    run_id: Uuid,
    method: &'static str,
    groups: Vec<Group>,
    unqualified_campaign_ids: Vec<Uuid>,
}

#[derive(Serialize)]
struct Group {
    configuration_digest: String,
    configuration: Value,
    campaign_ids: Vec<Uuid>,
    outputs: usize,
    expected_judgments: usize,
    recorded_judgments: usize,
    usable_judgments: usize,
    missing_judgments: usize,
    unusable_judgments: usize,
    repeated_outputs: usize,
    judgment_pairs: usize,
    absolute_score_difference: Estimate,
    verdict_disagreement_percent: Estimate,
}

#[derive(Serialize)]
struct Estimate {
    cases: usize,
    observations: usize,
    mean: Option<f64>,
    lower: Option<f64>,
    upper: Option<f64>,
    confidence: f64,
    method: &'static str,
    resamples: usize,
    sufficient: bool,
}

type Cases<'a> = BTreeMap<&'a str, Vec<f64>>;

impl Estimate {
    fn bounded(samples: Cases<'_>) -> Self {
        let cases = samples.len();
        let observations = samples.values().map(Vec::len).sum();
        let mean = (cases > 0).then(|| {
            samples
                .values()
                .map(|case| case.iter().sum::<f64>() / case.len() as f64)
                .sum::<f64>()
                / cases as f64
        });
        let interval = mean.filter(|_| cases >= 2).map(|mean| {
            let radius = 100.0 * (40.0_f64.ln() / (2.0 * cases as f64)).sqrt();
            ((mean - radius).max(0.0), (mean + radius).min(100.0))
        });
        Self {
            cases,
            observations,
            mean,
            lower: interval.map(|(lower, _)| lower),
            upper: interval.map(|(_, upper)| upper),
            confidence: 0.95,
            method: "case-cluster-hoeffding/v1",
            resamples: 0,
            sufficient: cases >= 20,
        }
    }
}

#[derive(FromRow)]
struct Campaign {
    id: Uuid,
    configuration: Value,
}

#[derive(FromRow)]
struct Observation {
    output_id: Uuid,
    campaign_id: Option<Uuid>,
    case_key: String,
    candidate_status: Option<String>,
    judgment_status: Option<String>,
    has_error: bool,
    score_percent: Option<f64>,
    verdict: Option<String>,
    rubric_version: Option<String>,
}

impl Observation {
    fn usable(&self, rubric: &str) -> Option<(f64, bool)> {
        if self.candidate_status.as_deref() != Some("completed")
            || self.judgment_status.as_deref() != Some("completed")
            || self.has_error
            || self.rubric_version.as_deref() != Some(rubric)
        {
            return None;
        }
        let passed = match self.verdict.as_deref()? {
            "pass" => true,
            "fail" => false,
            _ => return None,
        };
        let score = self
            .score_percent
            .filter(|score| (0.0..=100.0).contains(score))?;
        Some((score, passed))
    }
}

fn rubric_version(configuration: &Value) -> Option<&str> {
    let binding = configuration["model"]["binding"].as_str()?;
    let version = configuration["rubric"]["version"].as_str()?;
    let dimensions = configuration["rubric"]["dimensions"].as_array()?;
    let threshold = configuration["pass_threshold"].as_f64()?;
    (!binding.is_empty()
        && !version.is_empty()
        && !dimensions.is_empty()
        && (0.0..=100.0).contains(&threshold)
        && configuration.get("reasoning_effort").is_some())
    .then_some(version)
}

struct Accumulator<'a> {
    configuration: &'a Value,
    configuration_digest: String,
    version: &'a str,
    campaign_ids: Vec<Uuid>,
    recorded: usize,
    usable: usize,
    by_output: BTreeMap<Uuid, (&'a str, Vec<(f64, bool)>)>,
}

impl Accumulator<'_> {
    fn finish(self, outputs: usize) -> Group {
        let (mut scores, mut verdicts) = (Cases::new(), Cases::new());
        let (mut repeated_outputs, mut judgment_pairs) = (0, 0);
        for (case_key, mut judgments) in self.by_output.into_values() {
            let count = judgments.len();
            if count < 2 {
                continue;
            }
            repeated_outputs += 1;
            let pairs = count * (count - 1) / 2;
            judgment_pairs += pairs;
            judgments.sort_unstable_by(|(left, _), (right, _)| left.total_cmp(right));
            // Each gap contributes to every pair spanning it. This avoids
            // enumerating pairs and never subtracts large, nearly equal sums.
            let difference = judgments
                .windows(2)
                .enumerate()
                .map(|(index, pair)| {
                    let left = index + 1;
                    (pair[1].0 - pair[0].0) * (left * (count - left)) as f64
                })
                .sum::<f64>()
                / pairs as f64;
            scores
                .entry(case_key)
                .or_default()
                .push(difference.clamp(0.0, 100.0));
            let passed = judgments.iter().filter(|(_, passed)| *passed).count();
            verdicts
                .entry(case_key)
                .or_default()
                .push(100.0 * (passed * (count - passed)) as f64 / pairs as f64);
        }
        let expected = outputs * self.campaign_ids.len();
        Group {
            configuration_digest: self.configuration_digest,
            configuration: self.configuration.clone(),
            campaign_ids: self.campaign_ids,
            outputs,
            expected_judgments: expected,
            recorded_judgments: self.recorded,
            usable_judgments: self.usable,
            missing_judgments: expected - self.recorded,
            unusable_judgments: self.recorded - self.usable,
            repeated_outputs,
            judgment_pairs,
            absolute_score_difference: Estimate::bounded(scores),
            verdict_disagreement_percent: Estimate::bounded(verdicts),
        }
    }
}

fn summarize(run_id: Uuid, campaigns: Vec<Campaign>, rows: Vec<Observation>) -> Report {
    let mut groups = Vec::<Accumulator<'_>>::new();
    let mut unqualified_campaign_ids = Vec::new();
    let mut configured_groups = HashMap::new();
    let mut by_campaign = HashMap::new();
    for campaign in &campaigns {
        let Some(version) = rubric_version(&campaign.configuration) else {
            unqualified_campaign_ids.push(campaign.id);
            continue;
        };
        // serde_json's object map is ordered in this crate, matching the
        // compact, sorted, UTF-8 campaign representation used by the report.
        let key = campaign.configuration.to_string();
        let group = *configured_groups.entry(key.clone()).or_insert_with(|| {
            groups.push(Accumulator {
                configuration: &campaign.configuration,
                configuration_digest: hex::encode(Sha256::digest(key.as_bytes())),
                version,
                campaign_ids: Vec::new(),
                recorded: 0,
                usable: 0,
                by_output: BTreeMap::new(),
            });
            groups.len() - 1
        });
        groups[group].campaign_ids.push(campaign.id);
        by_campaign.insert(campaign.id, group);
    }
    let mut outputs = HashSet::new();
    for row in &rows {
        outputs.insert(row.output_id);
        let Some(group) = row.campaign_id.and_then(|id| by_campaign.get(&id)) else {
            continue;
        };
        let group = &mut groups[*group];
        group.recorded += 1;
        if let Some(judgment) = row.usable(group.version) {
            group.usable += 1;
            group
                .by_output
                .entry(row.output_id)
                .or_insert_with(|| (row.case_key.as_str(), Vec::new()))
                .1
                .push(judgment);
        }
    }
    Report {
        run_id,
        method: "fixed-output-judge-repeatability/v1",
        groups: groups
            .into_iter()
            .map(|group| group.finish(outputs.len()))
            .collect(),
        unqualified_campaign_ids,
    }
}

pub(super) async fn read(
    pool: &PgPool,
    mechanism: &str,
    run_id: Uuid,
) -> Result<Option<Report>, sqlx::Error> {
    // Historical fixtures and some Lab clients saved these keys before the
    // Work rename. They identify the same Lab, not a second privilege scope.
    let historical = match mechanism {
        "work_executor" => "task_executor",
        "task_executor" => "work_executor",
        "work_analysis" => "task_analysis",
        "task_analysis" => "work_analysis",
        _ => mechanism,
    };
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM lab_evaluation_runs AS run
         JOIN lab_evaluation_datasets AS dataset ON dataset.id = run.dataset_id
         WHERE run.id = $1 AND dataset.mechanism IN ($2, $3)
           AND run.deleted_at IS NULL AND dataset.deleted_at IS NULL)",
    )
    .bind(run_id)
    .bind(mechanism)
    .bind(historical)
    .fetch_one(pool)
    .await?;
    if !exists {
        return Ok(None);
    }
    let campaigns: Vec<Campaign> = sqlx::query_as(
        "SELECT id, configuration FROM lab_judgment_campaigns
         WHERE run_id = $1 AND deleted_at IS NULL ORDER BY sequence, id",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    let ids: Vec<_> = campaigns.iter().map(|campaign| campaign.id).collect();
    // Include missing judgments in the very same statement as persisted
    // judgments. Neither candidate output nor judge prose is fetched.
    let observations: Vec<Observation> = sqlx::query_as(
        "SELECT result.id AS output_id, judgment.campaign_id,
                encode(sha256(convert_to(jsonb_build_array(result.case_snapshot->'input_data',
                      result.case_snapshot->'expected_output')::text, 'UTF8')), 'hex') AS case_key,
                result.score_details->>'candidate_status' AS candidate_status,
                judgment.status AS judgment_status,
                COALESCE(judgment.error <> '', false) AS has_error, judgment.score_percent,
                judgment.verdict, judgment.output->>'rubric_version' AS rubric_version
         FROM lab_evaluation_run_cases AS result
         LEFT JOIN lab_judgment_results AS judgment
           ON judgment.result_id = result.id AND judgment.campaign_id = ANY($2)
          AND judgment.deleted_at IS NULL
         WHERE result.run_id = $1 AND result.deleted_at IS NULL",
    )
    .bind(run_id)
    .bind(ids)
    .fetch_all(pool)
    .await?;
    tokio::task::spawn_blocking(move || summarize(run_id, campaigns, observations))
        .await
        .map(Some)
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))
}

#[cfg(test)]
mod tests;
