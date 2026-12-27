//! Editorial policy for explicit document summaries, independent of persistence.

use std::{borrow::Cow, future::Future};

use crate::{
    app::{harness::contracts::InferenceError, llm::document_summary::DocumentSummaryModel},
    core::http::AppState,
};

const SEGMENT_CHARS: usize = 24_000;

/// Infer the description of an already authorized and normalized Document snapshot.
/// The caller still owns live write access and optimistic revision checks when publishing it.
pub(crate) async fn generate_summary(
    state: &AppState,
    requester_user_id: i32,
    owner_agent_id: Option<i32>,
    title: &str,
    normalized_source: &str,
) -> Result<String, InferenceError> {
    validate_source(normalized_source)?;
    let model = DocumentSummaryModel::resolve(state, owner_agent_id).await?;
    let model = &model;
    let instructions = crate::app::agent::prompts::render(
        &mut *state.pool.acquire().await.map_err(|_| InferenceError::Storage)?,
        owner_agent_id, "document-summary", &[crate::app::agent::prompts::WORK],
    ).await.map_err(|_| InferenceError::Storage)?;
    generate_description(title, normalized_source, &instructions, move |prompt, system_prompt| {
        model.summarize(state, requester_user_id, prompt, system_prompt)
    })
    .await
}

fn strip(value: &str) -> &str {
    // Match the original str.strip behavior for existing document sources.
    value.trim_matches(|character: char| {
        character.is_whitespace() || matches!(character, '\u{001c}'..='\u{001f}')
    })
}

fn validate_source(source: &str) -> Result<(), InferenceError> {
    if strip(source).is_empty() {
        return Err(InferenceError::InvalidRequest("The document is empty"));
    }
    Ok(())
}

async fn generate_description<'a, Fut>(
    title: &str,
    source: &str,
    instructions: &'a str,
    mut summarize: impl FnMut(String, &'a str) -> Fut + Send,
) -> Result<String, InferenceError>
where
    Fut: Future<Output = Result<String, InferenceError>> + Send,
{
    validate_source(source)?;
    let mut text = Cow::Borrowed(source);
    loop {
        let mut parts = Vec::new();
        let mut tail = text.as_ref();
        while !tail.is_empty() {
            let boundary = tail
                .char_indices()
                .nth(SEGMENT_CHARS)
                .map_or(tail.len(), |(offset, _)| offset);
            let (segment, rest) = tail.split_at(boundary);
            let output =
                summarize(format!("Document: {title}\n\n{segment}"), instructions).await?;
            let description = strip(&output);
            if description.is_empty() {
                return Err(InferenceError::InvalidOutput(
                    "The model returned an empty summary",
                ));
            }
            parts.push(description.to_owned());
            tail = rest;
        }
        if parts.len() == 1 {
            return Ok(parts.pop().expect("one document summary part"));
        }
        let next = parts.join("\n");
        if next.chars().count() >= text.chars().count() {
            // No progress is possible without summarizing the same content again.
            return Ok(next);
        }
        text = Cow::Owned(next);
    }
}

#[cfg(test)]
mod tests {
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
}
