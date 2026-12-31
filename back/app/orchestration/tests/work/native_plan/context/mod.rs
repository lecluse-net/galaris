use super::*;
use serde_json::json;
use uuid::Uuid;

fn two_step_plan(cursor: usize) -> Value {
    json!({
        "cursor": cursor,
        "brief":{
            "objective":" <p>Answer.</p> ", "context":" Known input. ",
            "strategy":" First answer, then review. ", "rationale":" Independent review. ",
            "constraints":[" Keep it brief. ",""], "success_criteria":[" Correct answer. "],
            "deliverables":[" Text only. "],
        },
        "steps":[
            {"label":"Answer","objective":"o1"},
            {"label":"Review","objective":"<p>Verify.</p>"},
        ],
    })
}

fn report(id: u128, label: &str, feedback: Option<&str>, result: &str) -> TerminalLeaf {
    TerminalLeaf {
        work_id: Uuid::from_u128(id),
        attempt_id: Uuid::nil(),
        run_id: Uuid::nil(),
        inference_id: Uuid::nil(),
        lease_token: Uuid::nil(),
        label: label.into(),
        feedback: feedback.map(str::to_owned),
        result: result.into(),
        cost: 0.0,
    }
}

// The executor needs one bounded step and the block marker consumed by
// advance. Instructions about recovery can evolve without changing either.
fn assert_step(context: &LeafContext, number: usize, label: &str, objective: &str) {
    let text = &context.plan_context;
    // The instructions refer to the tag in prose. Only a standalone
    // opening tag starts a step for the executor.
    let (before, current) = text.split_once("\n<current_step>\n").unwrap();
    let (_, contract) = before.split_once("<execution_contract>").unwrap();
    let contract = contract
        .trim_end()
        .strip_suffix("</execution_contract>")
        .unwrap();
    assert!(contract.contains("BLOCKED:"));
    let fields = current.strip_suffix("</current_step>").unwrap().trim();
    assert_eq!(
        fields,
        format!(
            "Number: {number}\nLabel: {label}\nObjective: {objective}\nArtifact policy: none\nDelivery policy: forbidden"
        )
    );
}

#[test]
fn first_leaf_gets_the_mission_and_position_without_prior_results() {
    let plan = two_step_plan(0);
    let result = first_leaf_context(&plan).expect("published flat plan");
    assert_eq!(
        result.mission,
        concat!(
            "<mission>\nObjective: <p>Answer.</p>\nContext: Known input.\n",
            "Strategy: First answer, then review.\nPlan rationale: Independent review.\n",
            "Constraints:\n- Keep it brief.\nSuccess criteria:\n- Correct answer.\n",
            "Deliverables:\n- Text only.\n</mission>",
        )
    );
    assert!(result.plan_context.contains(
        "<plan>\n1. Answer   <- you are executing this step\n2. Review\n</plan>",
    ));
    assert!(result.plan_context.starts_with(&result.mission));
    assert!(result.results.is_empty());
    assert!(!result.plan_context.contains("<previous_steps_results>"));
    assert_step(&result, 1, "Answer", "o1");
}

#[test]
fn second_leaf_gets_verified_feedback_and_its_own_objective() {
    let plan = two_step_plan(1);
    let previous = [report(
        0x00000000_0000_4000_8000_000000000101,
        "Answer",
        Some("  Résumé vérifié 🧪\n第二行  "),
        "Unused model result",
    )];
    let context =
        leaf_context(&plan, 1, &previous, &[], "fr", "en", &step_instructions()).expect("published second leaf");
    assert_eq!(
        context.results,
        "### Answer (galaris://work/00000000-0000-4000-8000-000000000101; SUCCESS)\nRésumé vérifié 🧪\n第二行",
    );
    assert!(context.plan_context.starts_with("<mission>"));
    assert!(context.plan_context.contains(
        "<plan>\n1. Answer\n2. Review   <- you are executing this step\n</plan>",
    ));
    assert!(context.plan_context.contains(&format!(
        "<previous_steps_results>\n{}\n</previous_steps_results>",
        context.results
    )));
    assert!(!context.plan_context.contains("Unused model result"));
    assert_step(&context, 2, "Review", "<p>Verify.</p>");
    assert!(leaf_context(&plan, 1, &[], &[], "fr", "en", &step_instructions()).is_err());
}

#[test]
fn previous_results_keep_all_reports_and_their_unicode_suffixes() {
    let long = format!("{}  🧪界", "é".repeat(3998));
    let previous = [
        report(1, "First", Some(" \u{1c} "), &long),
        report(2, "Second", None, &long),
        report(3, "Third", Some(&long), "Unused"),
    ];
    let context = render_results(&previous, &[], "zh", "fr");
    assert!(context.chars().count() > 12_000);
    assert!(context.contains("### First"));
    assert!(context.contains("### Third"));
    assert_eq!(context.matches(&long).count(), 3);
    assert!(context.ends_with("🧪界"));
}

#[test]
fn single_first_leaf_without_a_brief_has_no_mission_or_position() {
    let plan = json!({
        "cursor":0,
        "steps":[{"label":"Réponse", "objective":"<p>Écrire.</p>"}],
    });
    let result = first_leaf_context(&plan).expect("published flat plan");
    assert!(result.mission.is_empty());
    assert!(result.plan_context.starts_with("<execution_contract>\n"));
    assert!(!result.plan_context.contains("\n<plan>\n"));
    assert!(!result.plan_context.contains("\n<previous_steps_results>\n"));
    assert_step(&result, 1, "Réponse", "<p>Écrire.</p>");
    let mut advanced = plan;
    advanced["cursor"] = json!(1);
    assert!(matches!(
        first_leaf_context(&advanced),
        Err(PlanPublishError::Unsupported)
    ));
}
