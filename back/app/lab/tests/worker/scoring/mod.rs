use super::*;

#[test]
fn reference_similarity_handles_unicode_empty_containers_and_missing_nulls() {
    let expected =
        json!({"brief":{"objective":"  Straße\n A"},"steps":[{},[],null,true,1.0],"z":null});
    let actual = json!({"brief":{"objective":"STRASSE a"},"steps":[[],{},null,1,1],"extra":1});
    assert_eq!(
        structured_score(&expected, &actual),
        (
            71.42857142857143,
            json!({
                "expected_fields":7, "matched_fields":5,
                "missing_or_different_fields":["$.steps[0]","$.steps[1]"]
            })
        )
    );
    let expected = json!([9007199254740993_u64, false]);
    assert_eq!(
        structured_score(&expected, &json!([9007199254740992.0, 0])).0,
        50.0
    );
}

#[test]
fn diagnostics_cap_paths_in_array_order_without_truncating_the_score() {
    let mut candidate = vec![0; 105];
    candidate[104] = 1;
    let (score, details) = structured_score(&json!(vec![1; 105]), &json!(candidate));
    assert_eq!(score, 1.0 / 105.0 * 100.0);
    let paths = details["missing_or_different_fields"].as_array().unwrap();
    assert_eq!(paths.len(), 100);
    assert_eq!(paths[99], "$[99]");
}

#[test]
fn planner_scores_by_dimension_code_and_caps_critical_failures() {
    let rubric = json!({"critical_failure_cap_percent":50,"dimensions":[
        {"code":"objective_fidelity","weight_percent":20},
        {"code":"decomposition_coverage","weight_percent":25},
        {"code":"feasibility_dependencies","weight_percent":20},
        {"code":"resource_strategy","weight_percent":15},
        {"code":"verification_deliverables","weight_percent":20}
    ]});
    let mut judged = json!({"dimensions":[
        {"code":"verification_deliverables","score_percent":60},
        {"code":"objective_fidelity","score_percent":100},
        {"code":"decomposition_coverage","score_percent":80},
        {"code":"feasibility_dependencies","score_percent":90},
        {"code":"resource_strategy","score_percent":70}
    ]});
    assert_eq!(semantic_score(&rubric, &judged), Some(80.5));
    judged["critical_failures"] = json!(["A critical constraint was violated."]);
    assert_eq!(semantic_score(&rubric, &judged), Some(50.0));
    judged["dimensions"][0]["code"] = json!("objective_fidelity");
    assert_eq!(semantic_score(&rubric, &judged), None);
    judged["dimensions"].as_array_mut().unwrap().remove(0);
    assert_eq!(semantic_score(&rubric, &judged), None);
}

#[test]
fn retrieval_preserves_ranks_and_counts_only_distinct_false_links() {
    let expected = json!({"operations":[{"action":"LINK","target_memory_id":"a"}],
        "relevant_memory_ids":["a","b","c","a"]});
    let actual = json!({"operations":[
        {"action":"LINK","target_memory_id":"a"},
        {"action":"LINK","target_memory_id":"z"},
        {"action":"LINK","target_memory_id":"z"},
        {"action":"LINK","target_memory_id":"d"},
        {"action":"CREATE"},
        {"action":"ENRICH","target_memory_id":"e","expected_revision":1},
        {"action":"CONTRADICT","target_memory_id":"f"}
    ],"ranked_memory_ids":["x","y","c","c","b","a"]});
    assert_eq!(
        memory_extraction_metrics(&expected, &actual),
        Some(json!({
            "decision":"CONTRADICT+CREATE+ENRICH+LINK","expected_decision":"LINK",
            "create_count":1,"link_count":4,"enrich_count":1,"contradict_count":1,
            "ignore":false,"false_link_count":2,"false_link_ids":["d","z"],
            "retrieval_recall_at_5":0.666667,"retrieval_mrr":0.333333,"relevant_memory_count":3
        }))
    );
}

#[test]
fn ignore_distinguishes_empty_reference_from_failed_retrieval() {
    for (reference, score) in [
        (json!({}), 1.0),
        (json!({"relevant_memory_ids":["a"]}), 0.0),
    ] {
        let metrics = memory_extraction_metrics(&reference, &json!({})).unwrap();
        assert_eq!(metrics["ignore"], true);
        assert_eq!(metrics["decision"], "IGNORE");
        assert_eq!(metrics["retrieval_recall_at_5"], score);
        assert_eq!(metrics["retrieval_mrr"], score);
    }
    let invalid = json!({"operations":[{"action":"LINK"}]});
    assert!(memory_extraction_metrics(&json!({}), &invalid).is_none());
}
