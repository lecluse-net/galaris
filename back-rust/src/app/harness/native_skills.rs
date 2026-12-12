//! Admission-time projection of the product guide for the native Rig harness.

use sqlx::{Postgres, Transaction};

use crate::app::{
    harness::contracts::{InferenceError, InferenceOrigin, InferenceRequest},
    services::native_capabilities::{DocumentationTool, documentation_access},
    skill::runtime::EagerCatalogue,
};

const GUIDE: &str = "galaris-knowledge";
// Match the Python threshold for an inline guide. Longer/deferred skill
// resources need their own read tools and are not injected by this slice.
const MAX_INLINE_GUIDE_CHARS: usize = 12_000;

pub(crate) fn applies(request: &InferenceRequest) -> bool {
    matches!(
        (request.origin, request.purpose.as_str()),
        (InferenceOrigin::Conversation { .. }, "conversation.text")
            | (InferenceOrigin::Deep { .. }, "conversation.deep")
            | (InferenceOrigin::Work { .. }, "agent.exec")
    )
}

pub(crate) async fn project(
    catalogue: EagerCatalogue,
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    system_prompt: &str,
) -> Result<Option<String>, InferenceError> {
    match documentation_access(tx, agent, DocumentationTool::Catalogue).await {
        Ok(()) => {}
        Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => return Ok(None),
        Err(error) => return Err(error),
    }
    let guide = catalogue
        .assigned_guide(tx, agent, true, GUIDE)
        .await
        .map_err(|_| InferenceError::Storage)?;
    let Some(guide) = guide else { return Ok(None) };
    let guide = guide.trim_end();
    if guide.chars().count() > MAX_INLINE_GUIDE_CHARS {
        tracing::warn!("The eager product guide exceeds the inline instruction limit");
        return Ok(None);
    }
    Ok(Some(format!("{system_prompt}\n\n{guide}")))
}
