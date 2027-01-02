//! Contracts for an admitted model and a single physical request.
use super::{
    context_warning::ContextWarning,
    contracts::{InferenceDriver, InferenceError, InferenceRequest, Usage},
    store::ProfileFallbackReason,
};
use rig_core::message::{AssistantContent, ImageDetail, Message, ToolResultContent};
use serde_json::Value;
use std::sync::{Arc, OnceLock};
use tokio::sync::mpsc;
use uuid::Uuid;

#[cfg(test)]
#[path = "tests/rig/codex_test_endpoint.rs"]
pub(crate) mod codex_test_endpoint;
#[cfg(test)]
#[path = "tests/rig/scripted.rs"]
pub(crate) mod scripted;

pub(crate) trait RigAdapter {
    type Driver: ModelDriver + Compact;
    type Media: Media;
    type Call<'a>: PhysicalCall;
    fn valid_compaction_item(item: &Value) -> bool;
    fn desktop_frame(jpeg: Vec<u8>) -> Result<Message, InferenceError>;
}
use crate::inference_bindings::Bindings;
pub(crate) type RigDriver = <Bindings as RigAdapter>::Driver;
pub(crate) type RigMedia = <Bindings as RigAdapter>::Media;
pub(crate) type PhysicalRigCall<'a> = <Bindings as RigAdapter>::Call<'a>;
pub(crate) fn valid_compaction_item(item: &Value) -> bool {
    Bindings::valid_compaction_item(item)
}

pub(crate) use galaris_app_inference::text::{CUSTOM, RawReasoningPolicy, RigProtocol};

pub(crate) trait ProviderProtocol: Sized {
    fn for_provider(provider_type: &str, catalog_code: Option<&str>) -> Result<Self, InferenceError>;
}

impl ProviderProtocol for RigProtocol {
    fn for_provider(
        provider_type: &str,
        catalog_code: Option<&str>,
    ) -> Result<Self, InferenceError> {
        if let Some(provider) =
            crate::app::inference::adapters::managed(provider_type, catalog_code)
        {
            return Ok(Self::ManagedChat(provider));
        }
        if provider_type == crate::modules::SUBSCRIPTION.provider_type
            || catalog_code == Some(crate::modules::SUBSCRIPTION.code)
        {
            return Err(InferenceError::Unavailable(
                "The provider requires a managed OAuth transport",
            ));
        }
        if provider_type != "openai_compatible" {
            return Err(InferenceError::Unavailable(
                "The configured provider does not support agent text inference",
            ));
        }
        match catalog_code {
            None => Ok(Self::Compatible {
                dialect: &CUSTOM,
                responses: false,
            }),
            Some(code) => crate::app::inference::adapters::by_code(Some(code))
                .protocol
                .ok_or(InferenceError::Unavailable(
                    "No text transport is registered for the configured provider",
                )),
        }
    }
}

pub(crate) struct RigProviderSettings {
    pub(crate) protocol: RigProtocol,
    pub(crate) base_url: String,
    pub(crate) api_key: String,
    pub(crate) model: String,
}

pub(crate) trait ModelDriver: Sized + InferenceDriver {
    fn with_context_length(self, context_length: Option<i32>) -> Self;
    fn context_window(&self) -> Option<i32>;
    /// Check the wire encoding before a Work is queued. A validation
    /// driver never leaves this function and cannot send a request.
    fn validate_catalog_request(
        settings: RigProviderSettings,
        request: &InferenceRequest,
    ) -> Result<(), InferenceError>;
    fn new(settings: RigProviderSettings) -> Result<Self, InferenceError>;
    /// Python's legacy proxy appends its protocol path to the saved endpoint
    /// even when the SDK's model policy was inferred from a catalog alias.
    fn with_saved_endpoint(settings: RigProviderSettings) -> Result<Self, InferenceError>;
    fn with_admitted_vision(
        settings: RigProviderSettings,
        normalize_catalog_alias: bool,
    ) -> Result<Self, InferenceError>;
    #[cfg(test)]
    fn physical_call(&self) -> PhysicalRigCall<'_>;
    fn physical_call_for(&self, call_id: Uuid) -> PhysicalRigCall<'_>;
    fn physical_responses_for(&self, call_id: Uuid, streaming: bool) -> PhysicalRigCall<'_>;
    fn physical_image_call_for(&self, call_id: Uuid, image: RigMedia) -> PhysicalRigCall<'_>;
    fn supports_client_image(&self) -> bool;
    fn supports_client_pdf(&self) -> bool;
    fn supports_image_input(&self) -> bool;
    /// Selects Chat explicitly. Its caller must admit and journal a new physical call.
    fn alternate_chat(&self) -> Option<Self>;
    fn validate_request(&self, request: &InferenceRequest) -> Result<(), InferenceError>;
    /// Direct v1 callers supply explicit options. Reject an encoding that
    /// would drop a control or replace it with a provider default.
    fn validate_direct_request(&self, request: &InferenceRequest) -> Result<(), InferenceError>;
    fn raw_reasoning_policy(&self) -> RawReasoningPolicy;
    /// The external JSON Responses protocol uses unary HTTP for API keys.
    /// Managed Codex requires its native SSE transport even for this client.
    fn supports_opaque_input(&self) -> bool;
}

/// Evidence for an unsuccessful physical response after the transport read
/// provider frames. It contains neither raw envelopes nor replayable output.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PartialRigFailure {
    pub usage: Option<Usage>,
    pub profile_reason: Option<ProfileFallbackReason>,
    pub only_text: bool,
}

pub(crate) trait PhysicalCall: Sized + InferenceDriver {
    fn context_warning(&self) -> Option<ContextWarning>;
    fn with_client_image(self, image: RigMedia) -> Self;
    fn with_tools(self, tools: ToolTurn) -> Self;
    fn with_opaque_input(self, items: Vec<Value>) -> Self;
    fn take_native_responses_frames(&self) -> Option<mpsc::Receiver<Value>>;
    fn require_terminal_authorization(self) -> Self;
    fn take_native_responses_terminal(&self) -> Option<Value>;
    fn take_native_responses_document(&self) -> Option<Value>;
    fn take_validated_frames(&self) -> Vec<Value>;
    fn chat_fallback_status(&self) -> Option<u16>;
    fn chat_response_id(&self) -> Option<String>;
    fn eligible_profile_failure(&self) -> Option<ProfileFallbackReason>;
    fn codex_auth_rejected(&self) -> bool;
    fn partial_failure(&self) -> Option<PartialRigFailure>;
    fn upstream_error_status(&self) -> Option<u16>;
    fn upstream_error_code(&self) -> Option<String>;
    fn record_rejection(&self, metadata: &mut serde_json::Map<String, Value>);
}

pub(crate) trait Media: Sized + Send + Sync {
    fn quoted(text: String) -> Self;
    fn has_text(&self) -> bool;
    fn new(media_type: &str, bytes: Vec<u8>) -> Result<Self, InferenceError>;
    fn pdf(bytes: Vec<u8>) -> Result<Self, InferenceError>;
    fn has_pdf(&self) -> bool;
    fn has_image(&self) -> bool;
    fn append(&mut self, next: Self);
    fn from_authenticated_client(self) -> Self;
    fn at_offset(self, offset: usize) -> Self;
    fn for_turn(
        self,
        turn: Option<usize>,
        tool_call: Option<String>,
        detail: Option<ImageDetail>,
    ) -> Self;
}

pub(crate) trait Compact: Sized + Send + Sync {
    fn supports_external_compact(&self) -> bool;
    async fn compact_call(
        &self,
        run_id: Uuid,
        call_id: Uuid,
        body: &Value,
    ) -> Result<(Value, Usage), (InferenceError, Option<u16>)>;
}

#[derive(Clone, Default)]
pub(crate) struct ToolTurn {
    pub required: bool,
    pub selected: Option<String>,
    pub client_parallel: Option<bool>,
    pub(crate) client_schemas: std::collections::BTreeMap<String, Arc<jsonschema::Validator>>,
    pub preserve_client_history: bool,
    pub(crate) embedded_catalogue: bool,
    pub(crate) native_calls: bool,
    pub definitions: Vec<(String, String, Value)>,
    pub history: Vec<Arc<Message>>,
    // Outside history: one physical request only, never a checkpoint or retry transcript.
    pub(crate) desktop_frame: Option<Arc<Message>>,
    pub(crate) assistant: Arc<OnceLock<Message>>,
}

impl ToolTurn {
    pub(crate) fn attach_desktop_frame(&mut self, jpeg: Vec<u8>) -> Result<(), InferenceError> {
        self.desktop_frame = Some(Arc::new(Bindings::desktop_frame(jpeg)?));
        Ok(())
    }
    pub(crate) fn checkpoint(&self) -> Result<Value, InferenceError> {
        let response = self.assistant.get().ok_or(InferenceError::Forbidden)?;
        let history = self
            .history
            .iter()
            .map(|message| message.as_ref())
            .collect::<Vec<_>>();
        serde_json::to_value((history, response)).map_err(|_| InferenceError::Storage)
    }
    pub(crate) fn restore(value: Value) -> Result<Self, InferenceError> {
        let (history, response): (Vec<Message>, Message) =
            serde_json::from_value(value).map_err(|_| InferenceError::Storage)?;
        Ok(Self {
            history: history.into_iter().map(Arc::new).collect(),
            assistant: Arc::new(OnceLock::from(response)),
            ..Self::default()
        })
    }
    pub(crate) fn advance(
        &self,
        expected: &[(&str, &str, &serde_json::Map<String, Value>, String, bool)],
    ) -> Result<Self, InferenceError> {
        let invalid = || InferenceError::Protocol("Incomplete native tool response");
        let Some(Message::Assistant(assistant)) = self.assistant.get() else {
            return Err(invalid());
        };
        let mut results = Vec::new();
        for part in &assistant.content {
            let AssistantContent::ToolCall(call) = part else {
                continue;
            };
            let Some((id, name, arguments, text, failed)) = expected.get(results.len()) else {
                return Err(invalid());
            };
            if call.id.provider().map(|id| id.as_str()) != Some(*id)
                || call.function.name.to_string() != *name
                || call.function.invalid_arguments.is_some()
                || &call.function.arguments != *arguments
            {
                return Err(invalid());
            }
            let mut answer = call.result(vec![ToolResultContent::text(text.clone())]);
            answer.is_error = *failed;
            results.push(answer);
        }
        if results.is_empty() || results.len() != expected.len() {
            return Err(invalid());
        }
        let mut history = self.history.clone();
        history.push(Arc::new(self.assistant.get().ok_or_else(invalid)?.clone()));
        history.push(Arc::new(Message::tool_results(results)));
        Ok(Self {
            history,
            ..Self::default()
        })
    }
}
