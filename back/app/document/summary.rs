//! Editorial policy for explicit document summaries, independent of persistence.

use std::{borrow::Cow, future::Future};

use crate::{
    app::{inference::contracts::InferenceError, inference::document_summary::DocumentSummaryModel},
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
    let instructions = crate::app::orchestration::prompts::render(
        &mut *state.pool.acquire().await.map_err(|_| InferenceError::Storage)?,
        owner_agent_id, "document-summary", &[crate::app::orchestration::prompts::WORK],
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
#[path = "tests/summary/mod.rs"]
mod tests;
