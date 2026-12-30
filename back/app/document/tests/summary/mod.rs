use std::future::{Ready, ready};

use super::*;

#[tokio::test]
async fn description_covers_the_tail_and_reduces_all_parts_in_source_order() {
    let title = "Inventaire synthétique";
    let source = format!(
        "{}{}Dernière valeur: 42",
        "é".repeat(24_000),
        "木".repeat(24_000)
    );
    let header = format!("Document: {title}\n\n");
    let mut calls = Vec::new();
    let description = generate_description(title, &source, "Custom summary", |prompt, system_prompt| {
        assert_eq!(system_prompt, "Custom summary");
        calls.push(prompt);
        ready(Ok(format!("  Résumé {}  ", calls.len())))
    })
    .await
    .unwrap();

    assert_eq!(description, "Résumé 4");
    assert_eq!(calls.len(), 4);
    assert_eq!(calls[0], format!("{header}{}", "é".repeat(24_000)));
    assert_eq!(calls[1], format!("{header}{}", "木".repeat(24_000)));
    assert_eq!(calls[2], format!("{header}Dernière valeur: 42"));
    assert_eq!(calls[3], format!("{header}Résumé 1\nRésumé 2\nRésumé 3"));
}

#[tokio::test]
async fn summary_rejects_empty_source_before_inference() {
    let result = generate_description("Empty", " \u{00a0}\u{001f}", "Custom summary", |_, _| -> Ready<_> {
        panic!("empty source must not reach inference")
    })
    .await;
    assert!(matches!(result, Err(InferenceError::InvalidRequest(_))));
}

#[tokio::test]
async fn long_summaries_and_non_shrinking_parts_remain_usable() {
    let long = "界".repeat(1_201);
    let result = generate_description("Synthetic", "Short source", "Custom summary", |_, _| {
        ready(Ok(long.clone()))
    })
    .await
    .unwrap();
    assert_eq!(result, long);
    let first = "ä".repeat(SEGMENT_CHARS);
    let mut calls = 0;
    let result = generate_description(
        "Synthetic",
        &format!("{first}β"),
        "Custom summary",
        |prompt, _| {
            calls += 1;
            assert!(calls <= 2);
            ready(Ok(prompt.split_once("\n\n").unwrap().1.to_owned()))
        },
    )
    .await
    .unwrap();
    assert_eq!(result, format!("{first}\nβ"));
    assert_eq!(calls, 2);
}

#[tokio::test]
async fn an_invalid_output_or_provider_failure_aborts_without_partial_summary() {
    let result = generate_description("Synthetic", "Short source", "Custom summary", |_, _| {
        ready(Ok(" \u{00a0}".into()))
    })
    .await;
    assert!(matches!(result, Err(InferenceError::InvalidOutput(_))));

    let source = "a".repeat(SEGMENT_CHARS + 1);
    let mut calls = 0;
    let failed = generate_description("Synthetic", &source, "Custom summary", |_, _| {
        calls += 1;
        if calls == 1 {
            ready(Ok("Partial description".into()))
        } else {
            ready(Err(InferenceError::Deadline))
        }
    })
    .await;
    assert_eq!(failed, Err(InferenceError::Deadline));
    assert_eq!(calls, 2);
}
