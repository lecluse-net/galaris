use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU16, Ordering},
};

use futures_util::stream;
use rig_core::{
    completion::CompletionResponse,
    error::ProviderError,
    http_client,
    observe::{Action, AdapterContext, AdapterEvent, Observation, Subject, Witness},
};
use serde_json::Value;
use tokio::sync::mpsc;
use uuid::Uuid;

use super::{RigDriver, RigMedia, RigProtocol, image, partial_usage};
use crate::app::{
    harness::contracts::{DriverStream, InferenceDriver, InferenceError, InferenceRequest, Usage},
    llm::{context_warning::{self, ContextWarning}, store::ProfileFallbackReason},
};

/// One physical Rig request and its private, sanitized retry evidence.
pub(crate) struct PhysicalRigCall<'a> {
    driver: &'a RigDriver,
    evidence: Arc<PhysicalEvidence>,
    image: Mutex<Option<RigMedia>>,
    native_responses: bool,
    require_terminal_authorization: bool,
    native_stream: Option<ResponsesChannel>,
}

struct ResponsesChannel {
    sender: mpsc::Sender<Value>,
    receiver: Mutex<Option<mpsc::Receiver<Value>>>,
}

/// Evidence for an unsuccessful physical response after the transport read
/// provider frames. It contains neither raw envelopes nor replayable output.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PartialRigFailure {
    pub usage: Option<Usage>,
    pub profile_reason: Option<ProfileFallbackReason>,
    pub only_text: bool,
}

impl<'a> PhysicalRigCall<'a> {
    pub(in crate::app::llm) fn context_warning(&self) -> Option<ContextWarning> {
        self.evidence.context_warning.get().copied()
    }

    pub(in crate::app::llm) fn with_client_image(mut self, image: RigMedia) -> Self {
        self.image = Mutex::new(Some(image.from_authenticated_client()));
        self
    }

    pub(crate) fn with_tools(self, tools: super::ToolTurn) -> Self {
        let _ = self.evidence.tools.set(tools);
        self
    }

    pub(in crate::app::llm) fn with_opaque_input(self, items: Vec<Value>) -> Self {
        let _ = self.evidence.opaque_input.set(items);
        self
    }

    pub(super) fn new(
        driver: &'a RigDriver,
        call_id: Option<Uuid>,
        image: Option<RigMedia>,
    ) -> Self {
        Self {
            driver,
            evidence: Arc::new(PhysicalEvidence {
                call_id,
                ..PhysicalEvidence::default()
            }),
            image: Mutex::new(image),
            native_responses: false,
            require_terminal_authorization: false,
            native_stream: None,
        }
    }

    pub(super) fn responses(driver: &'a RigDriver, call_id: Uuid, streaming: bool) -> Self {
        Self {
            native_responses: true,
            native_stream: streaming.then(|| {
                let (sender, receiver) = mpsc::channel(8);
                ResponsesChannel {
                    sender,
                    receiver: Mutex::new(Some(receiver)),
                }
            }),
            ..Self::new(driver, Some(call_id), None)
        }
    }

    pub(in crate::app::llm) fn take_native_responses_frames(
        &self,
    ) -> Option<mpsc::Receiver<Value>> {
        self.native_stream.as_ref()?.receiver.lock().ok()?.take()
    }

    pub(in crate::app::llm) fn require_terminal_authorization(mut self) -> Self {
        self.require_terminal_authorization = true;
        self
    }

    pub(in crate::app::llm) fn take_native_responses_terminal(&self) -> Option<Value> {
        self.evidence.native_responses_terminal.lock().ok()?.take()
    }

    pub(in crate::app::llm) fn take_native_responses_document(&self) -> Option<Value> {
        self.evidence.native_responses_document.lock().ok()?.take()
    }

    pub(in crate::app::llm) fn take_validated_frames(&self) -> Vec<Value> {
        self.evidence
            .pending_frames
            .lock()
            .ok()
            .and_then(|mut frames| frames.take())
            .unwrap_or_default()
    }

    pub(crate) fn chat_fallback_status(&self) -> Option<u16> {
        self.driver.perplexity_chat_wire.as_ref()?;
        self.evidence.rejection.lock().ok()?.chat
    }

    pub(in crate::app::llm) fn chat_response_id(&self) -> Option<String> {
        self.evidence.chat_response_id.get().cloned()
    }

    pub(crate) fn eligible_profile_failure(&self) -> Option<ProfileFallbackReason> {
        let failure = self.evidence.rejection.lock().ok()?.profile?;
        (!self.is_codex_unauthorized(failure)).then_some(failure)
    }

    pub(crate) fn codex_auth_rejected(&self) -> bool {
        self.evidence
            .rejection
            .lock()
            .ok()
            .and_then(|rejection| rejection.profile)
            .is_some_and(|failure| self.is_codex_unauthorized(failure))
    }

    pub(crate) fn partial_failure(&self) -> Option<PartialRigFailure> {
        *self.evidence.partial.lock().ok()?
    }

    pub(in crate::app::llm) fn upstream_error_status(&self) -> Option<u16> {
        self.evidence.upstream_error_status()
    }

    pub(in crate::app::llm) fn upstream_error_code(&self) -> Option<String> {
        self.evidence.rejection.lock().ok()?.code.clone()
    }

    pub(in crate::app::llm) fn record_rejection(&self, metadata: &mut serde_json::Map<String, Value>) {
        if let Some(status) = self.upstream_error_status() {
            metadata.insert("provider_http_status".into(), status.into());
        }
        if let Some(code) = self.upstream_error_code() {
            metadata.insert("provider_error_code".into(), Value::String(code));
        }
    }

    fn is_codex_unauthorized(&self, reason: ProfileFallbackReason) -> bool {
        matches!(self.driver.protocol, RigProtocol::Codex { .. })
            && reason == ProfileFallbackReason::Http(401)
    }
}

impl InferenceDriver for PhysicalRigCall<'_> {
    fn stream(&self, request: InferenceRequest) -> DriverStream {
        if self.evidence.started.swap(true, Ordering::Relaxed) {
            return Box::pin(stream::iter([Err(InferenceError::InvalidRequest(
                "This provider call was already started",
            ))]));
        }
        let image = match self.image.lock() {
            Ok(mut image) => image.take(),
            Err(_) => {
                return Box::pin(stream::iter([Err(InferenceError::Protocol(
                    "The provider image input is unavailable",
                ))]));
            }
        };
        let has_image = image.is_some()
            || self
                .evidence
                .tools
                .get()
                .is_some_and(|tools| tools.desktop_frame.is_some());
        let open = || {
            if self.native_responses {
                return self.driver.native_responses_call(
                    request,
                    self.evidence.clone(),
                    self.native_stream
                        .as_ref()
                        .map(|stream| stream.sender.clone()),
                    image,
                    self.require_terminal_authorization,
                );
            }
            self.driver
                .stream_physical_call(request, Some(self.evidence.clone()), image)
        };
        if has_image {
            image::private_stream(open)
        } else {
            open()
        }
    }
}

#[derive(Default)]
pub(super) struct PhysicalEvidence {
    pub(super) call_id: Option<Uuid>,
    context_warning: std::sync::OnceLock<ContextWarning>,
    pub(super) chat_response_id: std::sync::OnceLock<String>,
    pub(super) tools: std::sync::OnceLock<super::ToolTurn>,
    pub(super) opaque_input: std::sync::OnceLock<Vec<Value>>,
    started: AtomicBool,
    http_status: AtomicU16,
    rejection: Mutex<Rejection>,
    partial: Mutex<Option<PartialRigFailure>>,
    native_responses_document: Mutex<Option<Value>>,
    pending_frames: Mutex<Option<Vec<Value>>>,
    native_responses_terminal: Mutex<Option<Value>>,
}

#[derive(Default)]
struct Rejection {
    chat: Option<u16>,
    profile: Option<ProfileFallbackReason>,
    code: Option<String>,
}

impl Witness for PhysicalEvidence {
    fn observe(&self, observation: Observation) {
        if let Action::Adapter { observation } = observation.action
            && let AdapterEvent::Response { status } = observation.event
        {
            // A successful HTTP stream may name an error status in its body.
            // The HTTP transport is the authority for the status of the send.
            self.http_status.store(status, Ordering::Relaxed);
        }
    }
}

impl PhysicalEvidence {
    pub(super) fn check_context(&self, driver: &RigDriver, request: &rig_core::completion::CompletionRequest) {
        if let Some(warning) = ContextWarning::check(driver.context_window(), || context_warning::completion(request)) {
            let _ = self.context_warning.set(warning);
        }
    }

    pub(super) fn for_call(call_id: Uuid) -> Arc<Self> {
        Arc::new(Self {
            call_id: Some(call_id),
            ..Default::default()
        })
    }

    pub(super) fn upstream_error_status(&self) -> Option<u16> {
        let status = self.http_status.load(Ordering::Relaxed);
        (400..=599).contains(&status).then_some(status)
    }

    pub(super) fn record_native_responses_terminal(&self, event: Value) {
        if let Ok(mut terminal) = self.native_responses_terminal.lock() {
            *terminal = Some(event);
        }
    }

    pub(super) fn hold_until_validated(&self, frames: Vec<Value>) -> Result<(), ProviderError> {
        *self
            .pending_frames
            .lock()
            .map_err(|_| ProviderError::Response("Responses frame storage unavailable".into()))? =
            Some(frames);
        Ok(())
    }

    pub(super) fn record_native_responses_document(&self, document: Value) {
        if let Ok(mut snapshot) = self.native_responses_document.lock() {
            *snapshot = Some(document);
        }
    }

    pub(super) fn observe_run(self: &Arc<Self>, run_id: Uuid) -> AdapterContext {
        AdapterContext::new(
            self.clone(),
            Subject::scoped(run_id.to_string()),
            Uuid::new_v4().to_string(),
        )
    }

    pub(super) fn record_error(&self, error: &ProviderError) {
        let http_status = self.http_status.load(Ordering::Relaxed);
        if error
            .provider_response()
            .is_some_and(|response| response.refusal)
        {
            return;
        }
        let chat = matches!(error, ProviderError::ProviderResponse(_))
            .then_some(http_status)
            .filter(|status| matches!(status, 400 | 404 | 422));
        // A provider can report quota exhaustion inside a successful HTTP
        // stream. Trust only recognized machine codes, never free-form messages.
        let code = error
            .provider_response()
            .and_then(|response| response.machine_code())
            .filter(|code| {
                matches!(
                    code.as_str(),
                    "invalid_function_parameters"
                        | "invalid_json_schema"
                        | "context_length_exceeded"
                        | "unsupported_value"
                        | "unsupported_parameter"
                        | "model_not_found"
                        | "invalid_api_key"
                        | "missing_api_key"
                        | "insufficient_quota"
                        | "usage_limit_reached"
                        | "rate_limit_exceeded"
                )
            });
        let profile = match (http_status, error) {
            (200 | 400 | 403 | 422, _)
                if matches!(
                    code.as_deref(),
                    Some("insufficient_quota" | "usage_limit_reached" | "rate_limit_exceeded")
                ) =>
            {
                Some(ProfileFallbackReason::Quota)
            }
            (0, ProviderError::InvalidAuthentication(_)) => {
                Some(ProfileFallbackReason::Authentication)
            }
            (0, ProviderError::Http(error))
                if matches!(error.as_ref(), http_client::Error::Instance(_)) =>
            {
                Some(ProfileFallbackReason::Transport)
            }
            (200, error) if reports_overload(error) => Some(ProfileFallbackReason::Unavailable),
            (status, _) => ProfileFallbackReason::from_http(status),
        };
        if let Ok(mut rejection) = self.rejection.lock() {
            *rejection = Rejection {
                chat,
                profile,
                code,
            };
        }
    }

    pub(super) fn record_partial_failure(
        &self,
        protocol: RigProtocol,
        response: &CompletionResponse,
        error: &ProviderError,
        only_text: bool,
    ) {
        let http_status = self.http_status.load(Ordering::Relaxed);
        let profile_reason = match (http_status, error) {
            (200, error) if reports_overload(error) => Some(ProfileFallbackReason::StreamOverload),
            (200, ProviderError::Http(error))
                if matches!(error.as_ref(), http_client::Error::Instance(_)) =>
            {
                Some(ProfileFallbackReason::StreamTransport)
            }
            _ => None,
        };
        if let Ok(mut partial) = self.partial.lock() {
            *partial = Some(PartialRigFailure {
                usage: partial_usage::read(protocol, response),
                profile_reason,
                only_text,
            });
        }
    }
}

fn reports_overload(error: &ProviderError) -> bool {
    matches!(error, ProviderError::ProviderResponse(response) if !response.refusal
        && matches!(response.machine_code().as_deref(), Some("overloaded_error" | "overloaded" | "server_overloaded")))
}
