use super::*;


#[test]
fn renders_a_french_brief_and_stored_leaf_result() {
    let brief = PlanBrief {
        objective: "  Rédiger la conclusion  ".into(),
        success_criteria: vec![
            "  Citer l’élément β ".into(),
            String::new(),
            " Répondre brièvement ".into(),
        ],
        ..PlanBrief::default()
    };
    let block = one_leaf_text(
        SynthesisLeaf {
            id: Uuid::from_u128(1),
            label: "Étape α",
            failed: false,
            feedback: Some("   "),
            execution_result: Some("  Café et β\nFin  "),
        },
        " FR ",
        "en",
    );
    let (system, prompt) = synthesis_prompts(
        "Custom synthesis",
        " FR ",
        Some("<p>Objectif durable</p>"),
        "Secours",
        Some(&brief),
        &block,
        false,
    );
    assert_eq!(block, "### Étape α\nCafé et β\nFin");
    assert_eq!(system, "Custom synthesis");
    assert_eq!(
        prompt,
        "Language: fr\n\nObjective:\nRédiger la conclusion\n\nSuccess criteria:\n- Citer l’élément β\n- Répondre brièvement\n\nStep results:\n### Étape α\nCafé et β\nFin"
    );
}

#[test]
fn renders_a_failed_leaf_without_a_result_in_the_work_language() {
    let brief = PlanBrief {
        objective: "   ".into(),
        success_criteria: vec!["  ".into()],
        ..PlanBrief::default()
    };
    let block = one_leaf_text(
        SynthesisLeaf {
            id: Uuid::from_u128(2),
            label: "Étape héritée",
            failed: true,
            feedback: None,
            execution_result: None,
        },
        "zh",
        "fr",
    );
    let (system, prompt) = synthesis_prompts(
        "Custom synthesis",
        "zh",
        None,
        "Objectif de secours",
        Some(&brief),
        &block,
        true,
    );
    assert_eq!(
        block,
        "### Étape héritée (galaris://work/00000000-0000-0000-0000-000000000002)\n(aucun résultat)"
    );
    assert_eq!(system, "Custom synthesis");
    assert_eq!(
        prompt,
        "Language: zh\n\nPlan status: failed\n\nObjective:\nObjectif de secours\n\nStep results:\n### Étape héritée (galaris://work/00000000-0000-0000-0000-000000000002)\n(aucun résultat)"
    );
}

#[test]
fn preserves_raw_work_objective_and_complete_step_results() {
    let expected = "é".repeat(12_000);
    let steps = format!("{expected}尾");
    let (_, prompt) = synthesis_prompts(
        "Custom synthesis",
        "fr-CA",
        Some("<p>Objectif</p>"),
        "Fallback",
        None,
        &steps,
        false,
    );
    assert_eq!(
        prompt,
        format!(
            "Language: en\n\nObjective:\n<p>Objectif</p>\n\nStep results:\n{steps}"
        )
    );
}
