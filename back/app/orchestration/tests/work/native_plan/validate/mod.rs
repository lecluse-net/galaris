use super::*;

const LIMITS: PlanLimits = PlanLimits {
    max_depth: 2,
    max_leaves: 3,
    parent_depth: 0,
};

fn scope(root: Uuid) -> Value {
    json!({
        "schema_version": "galaris.execution-scope/v1",
        "revision": 1,
        "source_work_id": root,
        "delivery_owner_work_id": root,
        "requirements":[
            {"key":"answer","instruction":"Answer the synthetic question.", "source_reference":format!("galaris://work/{root}")},
            {"key":"review","instruction":"Review the synthetic answer.", "source_reference":format!("galaris://work/{root}")},
        ],
        "grants":[],
    })
}

fn output() -> Value {
    json!({
        "brief":{"objective":"Answer and review.", "context":"Synthetic fixture."},
        "tool_catalog_version":"",
        "steps":[
            {"label":"  Answer  ","objective":"o1","requirement_ids":["answer"]},
            {"label":"Review","objective":"<P>R&amp;D<br />Suite</P>","requirement_ids":["review"]},
        ]
    })
}

#[test]
fn inventory_and_item_tools_are_bound_separately_to_live_accounts() {
    let root = Uuid::new_v4();
    let mut plan = json!({"steps":[{"requirement_ids":["answer","review"],"label":"Inventory","objective":"<p>Review items.</p>",
            "tools":[],"steps":[],"effort":"standard","item_count":null,"item_work":"substantial",
            "collection":{"inventory_objective":"<p>Enumerate the two synthetic items.</p>",
                "inventory_tools":["file_read","file_create"],"item_objective":"<p>Summarize this item.</p>"}}]});
    let mut catalogue: BTreeSet<String> = ["file_read".into()].into();
    assert!(
        prepare_with_catalogue(plan.clone(), root, &scope(root), LIMITS, &catalogue).is_err()
    );
    catalogue.insert("file_create".into());
    let prepared =
        prepare_with_catalogue(plan.clone(), root, &scope(root), LIMITS, &catalogue).unwrap();
    assert_eq!(prepared.leaves[0].tools, ["file_read", "file_create"]);
    assert_eq!(prepared.plan["collection"]["tools"], json!([]));
    plan["steps"][0]["tools"] = json!(["file_create"]);
    let prepared =
        prepare_with_catalogue(plan, root, &scope(root), LIMITS, &catalogue).unwrap();
    assert_eq!(prepared.plan["collection"]["tools"], json!(["file_create"]));
    assert_eq!(
        prepared.plan["collection"]["artifact_policy"],
        "intermediate"
    );
}

#[test]
fn native_plan_preserves_the_plan_snapshot_and_normalizes_child_objectives() {
    let root = Uuid::new_v4();
    let mut mixed = output();
    mixed["steps"][0]["item_count"] = json!(5);
    mixed["steps"][0]["item_work"] = json!("mechanical");
    mixed["steps"][1]["organization"] = json!("tracked");
    mixed["steps"][1]["effort"] = json!("high");
    let prepared = prepare_plan(mixed, root, &scope(root), LIMITS)
        .ok()
        .expect("valid text plan");
    assert_eq!(prepared.plan["cursor"], 0);
    assert_eq!(prepared.plan["steps"][0]["objective"], "o1");
    assert_eq!(
        prepared.plan["steps"][1]["objective"],
        "<P>R&amp;D<br />Suite</P>"
    );
    assert_eq!(prepared.leaves[0].label, "Answer");
    assert_eq!(prepared.leaves.len(), 2);
    assert_eq!(prepared.leaves[0].item_count, Some(5));
    assert_eq!(json!(prepared.leaves[0].effort), "standard");
    assert_eq!(json!(prepared.leaves[1].effort), "high");
    assert_eq!(json!(prepared.leaves[1].organization), "tracked");
    assert_eq!(prepared.leaves[0].objective, "<p>o1</p>");
    assert_eq!(prepared.leaves[1].objective, "<p>R&amp;D<br>Suite</p>");
    assert_eq!(prepared.plan["brief"]["objective"], "Answer and review.");
    assert_eq!(prepared.plan["brief"]["context"], "Synthetic fixture.");
    assert!(prepared.plan.get("tool_catalog_version").is_none());
}

#[test]
fn nested_closing_and_artifact_targets_keep_their_grants_and_full_titles() {
    let root = Uuid::new_v4();
    let mut granted = scope(root);
    granted["grants"] = json!([{"target":"document://synthetic","capability":"*",
        "requirement_key":"answer","source_reference":format!("galaris://work/{root}")}]);
    let tools = BTreeSet::from(["file_create".to_owned()]);
    let label = "é".repeat(405);
    let mut nested = output();
    nested["steps"][0]["label"] = json!(label);
    nested["steps"][0]["tools"] = json!(["file_create", "file_create"]);
    nested["steps"][0]["target_refs"] = json!(["document://synthetic"]);
    nested["steps"][1]["run_after_failure"] = json!(true);
    let plan = json!({"steps":[{"label":label,"tools":["file_create"],
        "objective":"Review items","steps":nested["steps"]}]});
    let prepared = prepare_with_catalogue(plan, root, &granted, LIMITS, &tools).unwrap();
    assert_eq!(prepared.plan["step_tree"][0]["label"], label);
    assert_eq!(prepared.plan["steps"][0]["label"], label);
    assert_eq!(prepared.leaves[0].label.chars().count(), 400);
    assert_eq!(prepared.leaves[0].tools, ["file_create"]);
    assert!(prepared.leaves[1].run_after_failure);
    assert_eq!(prepared.leaves[0].target_refs, ["document://synthetic"]);
}

#[test]
fn native_plan_rejects_work_outside_its_closed_text_scope() {
    let root = Uuid::new_v4();
    for (field, value) in [
        (
            "steps",
            json!([{"label":"Nested","objective":"o3","requirement_ids":["review"]}]),
        ),
        (
            "collection",
            json!({"inventory_objective":"A","item_objective":"B","inventory_tools":["file_read","file_create"]}),
        ),
        ("tools", json!(["file_create"])),
        ("target_refs", json!(["document://synthetic"])),
        ("artifact_policy", json!("final")),
        ("delivery_policy", json!("required")),
        ("run_after_failure", json!(true)),
        ("requirement_ids", json!(["review"])),
        ("external_workflow", json!("synthetic")),
    ] {
        let mut input = output();
        input["steps"][0][field] = value;
        assert!(
            matches!(
                prepare_plan(input, root, &scope(root), LIMITS),
                Err(PlanPublishError::Unsupported)
            ),
            "{field}"
        );
    }
    for (field, value) in [
        ("steps", json!([])),
        ("clarification_questions", json!(["What scope?"])),
    ] {
        let mut input = output();
        input[field] = value;
        assert!(
            matches!(
                prepare_plan(input, root, &scope(root), LIMITS),
                Err(PlanPublishError::Unsupported)
            ),
            "{field}"
        );
    }
    let mut malformed = output();
    malformed["steps"][0]["item_count"] = json!(-1);
    assert!(prepare_plan(malformed, root, &scope(root), LIMITS).is_err());
    let count_schema = |schema: &Value| {
        schema["$defs"]["PlanStep"]["properties"]["item_count"]["anyOf"][0]["minimum"].as_u64()
    };
    assert_eq!(count_schema(super::super::plan_schema()), Some(0));
    assert_eq!(count_schema(super::super::legacy_plan_schema()), Some(1));
    for count in [
        json!(0),
        json!(2),
        json!(6),
        json!(1001),
        json!(u64::from(u32::MAX) + 1),
        Value::Null,
    ] {
        let mut batch = output();
        batch["steps"][0]["item_work"] = json!("mechanical");
        batch["steps"][0]["item_count"] = count.clone();
        batch["steps"][0]["label"] = json!("  ");
        batch["steps"][0]["objective"] =
            json!("<p><a href='https://example.invalid'>link</a></p>");
        batch["tool_catalog_version"] = json!("supplied");
        let plan = prepare_plan(batch, root, &scope(root), LIMITS).unwrap();
        assert_eq!(json!(plan.leaves[0].item_count), count);
        assert!(plan.plan.get("tool_catalog_version").is_none());
        assert!(plan.leaves[0].label.contains("https://example.invalid"));
    }
    for (field, value) in [
        ("schema_version", json!("galaris.execution-scope/v2")),
        ("source_work_id", json!(Uuid::new_v4())),
        ("delivery_owner_work_id", json!(Uuid::new_v4())),
        ("grants", json!([{"target":"document://synthetic"}])),
        ("requirements", json!([])),
    ] {
        let mut admission = scope(root);
        admission[field] = value;
        assert!(
            matches!(
                prepare_plan(output(), root, &admission, LIMITS),
                Err(PlanPublishError::Unsupported)
            ),
            "{field}"
        );
    }
}
