use crate::{app::llm::provider_resources::upstream, bridge, core::http::ApiError};

pub(crate) async fn test_decision(
    base: &str,
    key: Option<&str>,
    model: Option<&str>,
) -> Result<String, ApiError> {
    use crate::app::inference::decision::DecisionRequest;
    use bridge::systemone::{Protocol, decide};

    use super::preparation::PromptBuilder;
    let (system_prompt, prompt, questions) =
        crate::modules::Prompts::sample().map_err(|_| ApiError::internal())?;
    let transport = crate::app::inference::transport::provider_transport()
        .map_err(|_| upstream("Provider transport is unavailable"))?;
    let response = decide(
        Protocol::SystemOne,
        &transport,
        base,
        key.unwrap_or_default(),
        DecisionRequest {
            model: model.unwrap_or_default(),
            system_prompt,
            prompt,
            questions: &questions,
            timeout: None,
        },
    )
    .await
    .map_err(|_| upstream("The provider did not return a valid decision"))?;
    Ok(response.model)
}
