use super::{EmbeddingError, EmbeddingProtocol as HfProtocol, HuggingFaceEmbeddings};
use galaris_app_inference::embedding_wire::{EmbeddingsWire, Protocol};
use rig_core::{driver::Model, embeddings::EmbeddingResponse, error::ProviderError};

impl HuggingFaceEmbeddings {
    pub async fn embed(
        self,
        texts: Vec<String>,
        dimensions: Option<usize>,
    ) -> Result<(Result<EmbeddingResponse, ProviderError>, String), &'static str> {
        let requested_model = self.model().to_owned();
        let route = self.resolve(dimensions).await.map_err(|error| {
            match error {
                EmbeddingError::Dimensions => {
                    "HF Inference embeddings do not support selecting dimensions."
                }
                EmbeddingError::Credentials => "A Hugging Face inference token is required.",
                _ => "No usable Hugging Face embedding route was discovered.",
            }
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
                return Err(
                    "Unsupported Hugging Face embedding route.",
                );
            }
        };
        let wire = EmbeddingsWire {
            endpoint: route.endpoint,
            model: route.model,
            authorization: Some(route.authorization),
            dimensions,
            protocol,
        };
        Ok((
            Model::new(wire, route.transport).call(texts).await,
            requested_model,
        ))
    }
}
