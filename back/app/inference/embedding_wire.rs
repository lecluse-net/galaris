//! OpenAI-compatible embedding calls through Rig's buffered operation.

use axum::http::{Request, header};
use rig_core::{
    completion::Usage as RigUsage,
    embeddings::{Embedding, EmbeddingResponse},
    error::{EncodeError, ProviderError},
    operation::Embedding as Operation,
    wire::{
        Body, Capabilities, Decoder, Descriptor, Encoded, Flow, Framing, Mode, Out, Wire,
        WireEvent, WireFrame, document::Unreassembled,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use url::Url;

#[derive(Clone, Copy)]
pub struct Protocol {
    pub name: &'static str,
    pub matrix: bool,
    pub encoding: Option<&'static str>,
}

#[derive(Clone)]
pub struct EmbeddingsWire {
    pub endpoint: Url,
    pub model: String,
    pub authorization: Option<header::HeaderValue>,
    pub dimensions: Option<usize>,
    pub protocol: Protocol,
}

#[derive(Serialize)]
struct WireRequest<'a> {
    model: &'a str,
    input: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dimensions: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    encoding_format: Option<&'static str>,
}

#[derive(Serialize)]
struct MatrixRequest {
    inputs: Vec<String>,
}

impl Wire for EmbeddingsWire {
    type Op = Operation;
    type Payload = Encoded;
    type Frame = WireFrame;
    type Event = EmbeddingDocument;
    type Decoder<'id> = EmbeddingsDecoder;
    type Reassembler = Unreassembled;

    fn describe(&self) -> Descriptor<'_> {
        Descriptor::new(self.protocol.name)
        .model(self.model.as_str())
        .capabilities(
            Capabilities::embedding(usize::MAX, self.dimensions.unwrap_or(0))
                .declaring(self.dimensions),
        )
    }

    fn encode(&self, input: Vec<String>, _: Mode) -> Result<Encoded, EncodeError> {
        let body = match self.protocol {
            Protocol { matrix: true, .. } => serde_json::to_vec(&MatrixRequest { inputs: input })?,
            protocol => serde_json::to_vec(&WireRequest {
                model: &self.model,
                input,
                dimensions: self.dimensions,
                encoding_format: protocol.encoding,
            })?,
        };
        let mut request =
            Request::post(self.endpoint.as_str()).header(header::CONTENT_TYPE, "application/json");
        if let Some(authorization) = &self.authorization {
            request = request.header(header::AUTHORIZATION, authorization.clone());
        }
        Ok(
            Encoded::new(request.body(Body::Bytes(body))?, Framing::Whole)
                .with_route(Some("/embeddings"))
                .with_request_id_header(Some("x-request-id")),
        )
    }

    fn decoder<'id>(&self) -> Self::Decoder<'id> {
        EmbeddingsDecoder {
            protocol: self.protocol,
        }
    }
}

#[derive(Deserialize)]
pub struct EmbeddingDocument {
    model: Option<String>,
    id: Option<String>,
    data: Option<Vec<WireVector>>,
    embedding: Option<Vec<f64>>,
    usage: Option<Value>,
}

#[derive(Deserialize)]
struct WireVector {
    index: Option<usize>,
    embedding: Vec<f64>,
}

pub struct EmbeddingsDecoder {
    protocol: Protocol,
}

impl<'id> Decoder<'id, Operation> for EmbeddingsDecoder {
    type Event = EmbeddingDocument;

    fn classify(&self, frame: WireFrame) -> WireEvent<Self::Event> {
        let frame = frame.as_str();
        let document = match self.protocol {
            Protocol { matrix: true, .. } => {
                serde_json::from_str::<Vec<Vec<f64>>>(&frame).map(|vectors| EmbeddingDocument {
                    model: None,
                    id: None,
                    embedding: None,
                    usage: None,
                    data: Some(
                        vectors
                            .into_iter()
                            .map(|embedding| WireVector {
                                index: None,
                                embedding,
                            })
                            .collect(),
                    ),
                })
            }
            _ => serde_json::from_str(&frame),
        };
        match document {
            Ok(document) => WireEvent::Known(document),
            Err(error) => WireEvent::Corrupt(error),
        }
    }

    fn decode(
        &mut self,
        document: EmbeddingDocument,
        mut out: Out<'id, Operation>,
    ) -> Result<Flow, ProviderError> {
        let EmbeddingDocument {
            model,
            id,
            data,
            embedding,
            usage,
        } = document;
        // Rig's stock OpenAI decoder pairs vectors positionally. Preserve
        // the provider's index so reordered items cannot change their input.
        let vectors = match (data, embedding) {
            (Some(items), _) => {
                let mut indexed = items
                    .into_iter()
                    .enumerate()
                    .map(|(position, item)| (item.index.unwrap_or(position), item.embedding))
                    .collect::<Vec<_>>();
                indexed.sort_unstable_by_key(|(index, _)| *index);
                if indexed
                    .iter()
                    .enumerate()
                    .any(|(position, (index, _))| *index != position)
                {
                    return Err(ProviderError::Response("Invalid embedding indexes.".into()));
                }
                indexed
                    .into_iter()
                    .map(|(_, vector)| vector)
                    .collect::<Vec<_>>()
            }
            (None, Some(vector)) => vec![vector],
            (None, None) => Vec::new(),
        };
        let width = vectors.first().map_or(0, Vec::len);
        if width == 0
            || vectors.iter().any(|vector| {
                vector.len() != width || vector.iter().any(|value| !value.is_finite())
            })
        {
            return Err(ProviderError::Response("Invalid embedding vectors.".into()));
        }
        let mut response = EmbeddingResponse::new(
            vectors
                .into_iter()
                .map(|vec| Embedding {
                    vec,
                    ..Default::default()
                })
                .collect(),
        );
        response.model = model;
        response.response_id = id;
        if let Some(usage) = usage.and_then(|usage| usage.as_object().cloned()) {
            response.usage = RigUsage::default();
            response.usage.input_tokens = token_count(&usage, "prompt_tokens", "input_tokens");
            response.usage.output_tokens = token_count(&usage, "completion_tokens", "output_tokens");
            out.raw(json!({"usage": usage}));
        }
        Ok(out.end(response))
    }
}

pub fn token_count(usage: &Map<String, Value>, first: &str, second: &str) -> Option<u64> {
    usage
        .get(first)
        .and_then(Value::as_u64)
        .or_else(|| usage.get(second).and_then(Value::as_u64))
}
