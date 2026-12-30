#[test]
fn long_collection_report_keeps_its_label_in_the_plan_on_both_paths() {
    let root = Uuid::new_v4();
    let label = "あ".repeat(401);
    let discovery = json!({"objective":"<p>Discover</p>","label":"Inventory"});
    let report = json!({"objective":"<p>Summarize</p>","label":label,"run_after_failure":true});
    let prepared = || PreparedPlan {
        plan: json!({"collection":{"objective":"<p>Apply</p>"},
            "steps":[discovery],"collection_followups":[report]}),
        leaves: vec![PlanStep::deserialize(&discovery).unwrap()],
    };
    let mut normal = prepared();
    let mut early = prepared();
    let record = json!({"inventory":{"schema_version":"galaris.collection/v1",
        "collection_work":format!("galaris://work/{root}"),"complete":true,
        "item_count":0,"items":[]},"allocated":1});
    let limits = PlanLimits {
        max_depth: 2,
        max_leaves: 2,
        parent_depth: 0,
    };
    expand(&mut normal, root, &record, limits).unwrap();
    assert_eq!(append_reports(&mut early).unwrap(), 1);
    for prepared in [normal, early] {
        assert_eq!(prepared.plan["steps"][1]["label"], label);
        assert_eq!(prepared.leaves[1].label, "あ".repeat(400));
    }
}
