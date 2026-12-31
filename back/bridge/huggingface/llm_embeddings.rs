use super::{EmbeddingError, EmbeddingProtocol as HfProtocol, HuggingFaceEmbeddings};
use crate::app::{
    inference::contracts::InferenceError,
    inference::{
        embedding::{EmbeddingDriver, EmbeddingRoute, EmbeddingsWire, Protocol},
        transport::provider_transport,
    },
};
use rig_core::{driver::Model, embeddings::EmbeddingResponse, error::ProviderError};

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
        let requested_model = self.model().to_owned();
        let route = (*self).resolve(dimensions).await.map_err(|error| {
            InferenceError::Provider(match error {
                EmbeddingError::Dimensions => {
                    "HF Inference embeddings do not support selecting dimensions."
                }
                EmbeddingError::Credentials => "A Hugging Face inference token is required.",
                _ => "No usable Hugging Face embedding route was discovered.",
            })
        })?;
        let protocol = match route.protocol {
            HfProtocol::Native => Protocol {
                name: "huggingface-inference",
                matrix: true,
                encoding: None,
            },
            HfProtocol::DeepInfra => Protocol {
                name: "huggingface-deepinfra",
                matrix: false,
                encoding: Some("float"),
            },
            HfProtocol::Unsupported => {
                return Err(InferenceError::Provider(
                    "Unsupported Hugging Face embedding route.",
                ));
            }
        };
        let wire = EmbeddingsWire {
            endpoint: route.endpoint,
            model: route.model,
            authorization: Some(route.authorization),
            dimensions: dimensions,
            protocol,
        };
        Ok((
            Model::new(wire, route.transport).call(texts).await,
            requested_model,
        ))
    }
}
