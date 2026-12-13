use serde_json::json;

use super::*;

fn configuration() -> Value {
    json!({
        "model": {"code": "synthetic-judge", "binding": "synthetic-model-binding"},
        "rubric": {"version": "synthetic/v1", "dimensions": [{"code": "grounding", "weight": 1}]},
        "pass_threshold": 75,
        "reasoning_effort": null,
    })
}

fn campaign(configuration: Value) -> Campaign {
    Campaign { id: Uuid::new_v4(), configuration }
}

fn judgment(campaign_id: Uuid, output_id: Uuid, case_key: &str, score: f64) -> Observation {
    Observation {
        output_id,
        campaign_id: Some(campaign_id),
        case_key: case_key.to_owned(),
        candidate_status: Some("completed".into()),
        judgment_status: Some("completed".into()),
        has_error: false,
        score_percent: Some(score),
        verdict: Some(if score >= 75.0 { "pass" } else { "fail" }.into()),
        rubric_version: Some("synthetic/v1".into()),
    }
}

#[test]
fn repeated_outputs_share_the_weight_of_the_same_source_case() {
    let campaigns: Vec<_> = (0..3).map(|_| campaign(configuration())).collect();
    let mut rows = Vec::new();
    for (count, scores, case_key) in [(20, [0.0, 0.0, 100.0], "case-a"), (1, [100.0; 3], "case-b")] {
        for _ in 0..count {
            let output = Uuid::new_v4();
            rows.extend(campaigns.iter().zip(scores).map(|(campaign, score)| {
                judgment(campaign.id, output, case_key, score)
            }));
        }
    }
    let report = summarize(Uuid::new_v4(), campaigns, rows);
    let group = &report.groups[0];
    assert_eq!(group.usable_judgments, 63);
    assert_eq!(group.expected_judgments, 63);
    assert_eq!(group.judgment_pairs, 63);
    assert_eq!(group.repeated_outputs, 21);
    for estimate in [&group.absolute_score_difference, &group.verdict_disagreement_percent] {
        assert_eq!(estimate.cases, 2);
        assert_eq!(estimate.observations, 21);
        assert!((estimate.mean.unwrap() - 100.0 / 3.0).abs() < 1e-10);
        assert!(!estimate.sufficient);
        assert!(estimate.lower.is_some() && estimate.upper.is_some());
    }
}

#[test]
fn isolates_configuration_and_does_not_invent_agreement_for_missing_or_unusable_judgments() {
    let mut different = configuration();
    different["reasoning_effort"] = json!("high");
    let campaigns = vec![campaign(configuration()), campaign(configuration()), campaign(different), campaign(json!({}))];
    let first = campaigns[0].id;
    let second = campaigns[1].id;
    let changed = campaigns[2].id;
    let unqualified = campaigns[3].id;
    let output = Uuid::new_v4();
    let other_output = Uuid::new_v4();
    let mut failed = judgment(second, output, "case", 90.0);
    failed.rubric_version = Some("synthetic/v2".into());
    let rows = vec![
        judgment(first, output, "case", 0.0),
        failed,
        judgment(second, other_output, "case", 90.0),
        judgment(changed, output, "case", 90.0),
        judgment(unqualified, output, "case", 90.0),
    ];
    let report = summarize(Uuid::new_v4(), campaigns, rows);
    assert_eq!(report.unqualified_campaign_ids, vec![unqualified]);
    assert_eq!(report.groups.len(), 2);
    let group = &report.groups[0];
    assert_eq!(group.campaign_ids, vec![first, second]);
    assert_eq!(group.expected_judgments, 4);
    assert_eq!(group.recorded_judgments, 3);
    assert_eq!(group.usable_judgments, 2);
    assert_eq!(group.missing_judgments, 1);
    assert_eq!(group.unusable_judgments, 1);
    assert_eq!(group.judgment_pairs, 0);
    assert!(group.absolute_score_difference.mean.is_none());
    assert!(group.verdict_disagreement_percent.mean.is_none());
    assert_ne!(group.configuration_digest, report.groups[1].configuration_digest);
}

#[test]
fn perfect_observed_agreement_retains_uncertainty() {
    let campaigns = vec![campaign(configuration()), campaign(configuration())];
    let mut rows = Vec::new();
    for i in 0..20 {
        let output = Uuid::new_v4();
        let case_key = format!("case {i}");
        for campaign in &campaigns {
            rows.push(judgment(campaign.id, output, &case_key, 0.0));
        }
    }
    let report = summarize(Uuid::new_v4(), campaigns, rows);
    let estimate = &report.groups[0].verdict_disagreement_percent;
    assert_eq!(estimate.mean, Some(0.0));
    assert!(estimate.upper.unwrap() > 0.0);
    assert!(estimate.sufficient);
    assert_eq!(estimate.cases, 20);
}
