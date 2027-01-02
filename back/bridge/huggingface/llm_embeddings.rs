use super::HuggingFaceEmbeddings;
use crate::app::inference::{
    contracts::InferenceError,
    embedding::{EmbeddingDriver, EmbeddingRoute},
    transport::provider_transport,
};
use rig_core::{embeddings::EmbeddingResponse, error::ProviderError};

pub(crate) fn configure(
    model: String,
    api_key: &str,
    dimensions: Option<usize>,
) -> Result<EmbeddingDriver, InferenceError> {
    let configured =
        HuggingFaceEmbeddings::new(model, api_key, provider_transport()?).map_err(|_| {
            InferenceError::Unavailable("The Hugging Face inference client is unavailable.")
        })?;
    Ok(EmbeddingDriver::routed(configured, dimensions))
}

#[async_trait::async_trait]
impl EmbeddingRoute for HuggingFaceEmbeddings {
    async fn execute(
        self: Box<Self>,
        texts: Vec<String>,
        dimensions: Option<usize>,
    ) -> Result<(Result<EmbeddingResponse, ProviderError>, String), InferenceError> {
        (*self).embed(texts, dimensions).await.map_err(InferenceError::Provider)
    }
}
