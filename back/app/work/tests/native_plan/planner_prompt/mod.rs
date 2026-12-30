use super::*;
use serde_json::json;

fn root_scope(root: &str, requirements: Value) -> Value {
    json!({
        "grants": [],
        "requirements": requirements,
        "delivery_owner_work_id": root,
        "source_work_id": root,
        "revision": 3,
        "schema_version": "galaris.execution-scope/v1",
    })
}

#[test]
fn native_planner_preserves_custom_instructions_and_structured_scope() {
    let french_root = "11111111-1111-4111-8111-111111111111";
    let french_scope = root_scope(
        french_root,
        json!([
            {
                "source_reference": format!("galaris://work/{french_root}"),
                "instruction": "Écrire « oui » puis citer \"R&D\".",
                "key": "write",
            },
            {
                "key": "review",
                "source_reference": format!("galaris://work/{french_root}"),
                "instruction": "Review\nagainst the synthetic input.",
            },
        ]),
    );
    let plain_root = "22222222-2222-4222-8222-222222222222";
    let plain_scope = root_scope(
        plain_root,
        json!([{
            "source_reference": format!("galaris://work/{plain_root}"),
            "key": "demand",
            "instruction": "<p>Review the synthetic draft.</p>",
        }]),
    );
    for (input, normalized_language) in [
        (
            PlannerPrompt {
                label: "Résumé synthétique",
                objective: "<p>Vérifier R&amp;D et « équipe ».</p>",
                language: " FR ",
                scope: &french_scope,
                limits: PlanLimits {
                    max_depth: 3,
                    max_leaves: 5,
                    parent_depth: 0,
                },
                base: "  Editable planner.\nUse the supplied evidence.  ",
            },
            "fr",
        ),
        (
            PlannerPrompt {
                label: "Synthetic root",
                objective: "<p>Review the synthetic draft.</p>",
                language: "unsupported",
                scope: &plain_scope,
                limits: PlanLimits {
                    max_depth: 1,
                    max_leaves: 1,
                    parent_depth: 0,
                },
                base: "Default planner.\n",
            },
            "en",
        ),
    ] {
        let scope = input.scope.clone();
        let base = input.base.trim();
        let limits = input.limits;
        let (prompt, system) = planner_prompts(input).expect("admitted text root");
        assert!(prompt.contains(&format!("\nLanguage: {normalized_language}\n")));
        let encoded = prompt.lines().last().unwrap();
        assert_eq!(serde_json::from_str::<Value>(encoded).unwrap(), scope);
        assert_eq!(system, format!("{base}\n\nmax_depth: {}\nmax_leaves: {}", limits.max_depth, limits.max_leaves));
    }
}
