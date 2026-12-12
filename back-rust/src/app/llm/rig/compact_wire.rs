//! Preserve the admitted Responses credentials and transport for compact's
//! distinct unary operation. The opaque output is never a generation result.

use axum::http::{Uri, header};
use rig_core::{
    error::EncodeError,
    operation::Finish,
    wire::{
        Body, Decoder, Descriptor, Encoded, Flow, Framing, Mode, Out, Wire, WireEvent, WireFrame,
        document::{Reassemble, Serves},
    },
};

use super::*;

const MAX_COMPACT_DOC: usize = 2 * 1024 * 1024;
const INVALID_COMPACT: InferenceError = InferenceError::Protocol("Invalid provider Compact result");

pub(in crate::app::llm) type CompactFailure = (InferenceError, Option<u16>);

impl RigDriver {
    pub(in crate::app::llm) fn supports_external_compact(&self) -> bool {
        self.responses_wire.is_some() && !matches!(self.protocol, RigProtocol::Codex { .. })
    }

    pub(in crate::app::llm) async fn compact_call(
        &self,
        run_id: Uuid,
        call_id: Uuid,
        body: &Value,
    ) -> Result<(Value, Usage), CompactFailure> {
        let wire = self
            .responses_wire
            .as_ref()
            .filter(|_| self.supports_external_compact())
            .ok_or((InferenceError::ModelNotFound, None))?;
        let mut body = body
            .as_object()
            .cloned()
            .filter(|body| {
                body.get("input").is_some()
                    && body
                        .keys()
                        .all(|key| matches!(key.as_str(), "input" | "instructions"))
            })
            .ok_or((
                InferenceError::InvalidRequest("Invalid Compact request envelope"),
                None,
            ))?;
        if matches!(self.protocol, RigProtocol::Compatible { dialect, .. } if dialect == &xai::DIALECT)
        {
            crate::bridge::xai::prepare_compact(&mut body);
        }
        body.insert("model".into(), Value::String(wire.model.clone()));
        let body = serde_json::to_vec(&body).map_err(|_| (InferenceError::Storage, None))?;
        let wire = CompactWire {
            responses: wire.clone(),
            body,
        };
        let evidence = PhysicalEvidence::for_call(call_id);
        let transport = provider_transport().map_err(|error| (error, None))?;
        let model = Model::new(wire, transport).erase();
        // The completion-shaped SDK input supplies routing/observation only.
        // CompactWire encodes the original portable history, never this placeholder.
        let request = CompletionRequest::new("Compact");
        let response = model
            .call_observed(request, evidence.observe_run(run_id))
            .await
            .map_err(|error| (provider_error(error), evidence.upstream_error_status()))?;
        if response.error.is_some() || response.aborted.is_some() || !valid_document(&response.raw)
        {
            return Err((INVALID_COMPACT, None));
        }
        let usage = partial_usage::read(self.protocol, &response).unwrap_or_default();
        let max_tokens = i32::MAX as u64;
        if usage.input_tokens.saturating_add(usage.output_tokens) > max_tokens
            || [
                usage.cache_read_tokens,
                usage.cache_write_tokens,
                usage.reasoning_tokens,
            ]
            .into_iter()
            .any(|tokens| tokens > max_tokens)
        {
            return Err((INVALID_COMPACT, None));
        }
        Ok((response.raw, usage))
    }
}

#[derive(Clone)]
struct CompactWire {
    responses: Responses,
    body: Vec<u8>,
}

impl Wire for CompactWire {
    type Op = RigCompletion;
    type Payload = Encoded;
    type Frame = WireFrame;
    type Event = Value;
    type Decoder<'id> = CompactDecoder;
    type Reassembler = CompactDocument;

    fn describe(&self) -> Descriptor<'_> {
        self.responses.describe()
    }

    fn encode(&self, request: CompletionRequest, mode: Mode) -> Result<Encoded, EncodeError> {
        if !matches!(mode, Mode::Unary) {
            return Err(EncodeError::request("Compact is unary"));
        }
        let encoded = self.responses.encode(request, Mode::Unary)?;
        let (mut parts, _) = encoded.request.into_parts();
        if !parts.uri.path().ends_with("/responses") || parts.uri.query().is_some() {
            return Err(EncodeError::request("Invalid admitted Responses path"));
        }
        parts.uri = format!("{}/compact", parts.uri)
            .parse::<Uri>()
            .map_err(EncodeError::request)?;
        parts.headers.remove(header::CONTENT_LENGTH);
        Ok(Encoded::new(
            axum::http::Request::from_parts(parts, Body::Bytes(self.body.clone())),
            Framing::Whole,
        )
        .with_request_id_header(encoded.request_id_header)
        .with_route(Some("/responses/compact")))
    }

    fn decoder<'id>(&self) -> Self::Decoder<'id> {
        CompactDecoder
    }
}

struct CompactDecoder;

#[derive(Default)]
struct CompactDocument(Value);

impl Reassemble<Value> for CompactDocument {
    fn absorb(&mut self, document: &Value) {
        self.0 = document.clone();
    }

    fn finish(self) -> Value {
        self.0
    }
}

impl Serves<RigCompletion> for CompactDocument {}

impl<'id> Decoder<'id, RigCompletion> for CompactDecoder {
    type Event = Value;

    fn classify(&self, frame: WireFrame) -> WireEvent<Self::Event> {
        match serde_json::from_slice(frame.as_bytes()) {
            Ok(document) => WireEvent::Known(document),
            Err(error) => WireEvent::Corrupt(error),
        }
    }

    fn decode(
        &mut self,
        document: Value,
        out: Out<'id, RigCompletion>,
    ) -> Result<Flow, ProviderError> {
        if !valid_document(&document) {
            return Err(ProviderError::Response(
                "Invalid provider Compact result".into(),
            ));
        }
        let finish = Finish {
            response_id: document["id"].as_str().map(str::to_owned),
            model: document["model"].as_str().map(str::to_owned),
            reason: Some(FinishReason::Stop),
            ..Default::default()
        };
        Ok(out.end(finish))
    }
}

fn valid_document(document: &Value) -> bool {
    document["object"] == "response.compaction"
        && document["error"].is_null()
        && document["id"]
            .as_str()
            .is_some_and(|id| !id.is_empty() && !id.contains('\0') && id.chars().count() <= 300)
        && document["output"].as_array().is_some_and(|output| {
            output.iter().any(valid_compaction_item)
                && output
                    .iter()
                    .all(|item| valid_compaction_item(item) || item["type"] == "message")
        })
        && serde_json::to_vec(document).is_ok_and(|bytes| bytes.len() <= MAX_COMPACT_DOC)
}

pub(in crate::app::llm) fn valid_compaction_item(item: &Value) -> bool {
    item["type"] == "compaction"
        && item["encrypted_content"]
            .as_str()
            .is_some_and(|value| !value.is_empty() && value.len() <= MAX_COMPACT_DOC)
        && item.as_object().is_some_and(|item| {
            item.keys()
                .all(|key| matches!(key.as_str(), "type" | "id" | "encrypted_content"))
                && item.get("id").is_none_or(|id| {
                    id.as_str()
                        .is_some_and(|id| !id.contains('\0') && id.len() <= 300)
                })
        })
}
