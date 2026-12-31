//! Admission-time projection of the product guide for the native Rig harness.

use sqlx::{Postgres, Transaction};

use crate::app::{
    inference::contracts::{InferenceError, InferenceOrigin, InferenceRequest},
    services::native_capabilities::{DocumentationTool, documentation_access},
    skill::runtime::EagerCatalogue,
};

const GUIDE: &str = "galaris-knowledge";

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
    Ok(Some(format!("{system_prompt}\n\n{guide}")))
}
