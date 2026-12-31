use super::contracts::InferenceError;
use rig_reqwest::ReqwestClient;

pub(crate) fn provider_transport() -> Result<ReqwestClient, InferenceError> {
    crate::app::llm::provider_resources::client()
        .map(ReqwestClient::from)
        .map_err(|_| InferenceError::Unavailable("Could not initialize provider transport"))
}
