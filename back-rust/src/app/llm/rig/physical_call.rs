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
use uuid::Uuid;

use super::{RigDriver, RigImage, RigProtocol, image, partial_usage};
use crate::app::{
    agent::contracts::{DriverStream, InferenceDriver, InferenceError, InferenceRequest, Usage},
    llm::store::ProfileFallbackReason,
};

/// One physical Rig request and its private, sanitized retry evidence.
pub(crate) struct PhysicalRigCall<'a> {
    driver: &'a RigDriver,
    evidence: Arc<PhysicalEvidence>,
    image: Mutex<Option<RigImage>>,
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
    pub(super) fn new(
        driver: &'a RigDriver,
        call_id: Option<Uuid>,
        image: Option<RigImage>,
    ) -> Self {
        Self {
            driver,
            evidence: Arc::new(PhysicalEvidence {
                call_id,
                ..PhysicalEvidence::default()
            }),
            image: Mutex::new(image),
        }
    }

    pub(crate) fn chat_fallback_status(&self) -> Option<u16> {
        self.driver.perplexity_chat_wire.as_ref()?;
        self.evidence.rejection.lock().ok()?.chat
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
        let has_image = image.is_some();
        let open = || self.driver.stream_physical_call(request, Some(self.evidence.clone()), image);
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
    started: AtomicBool,
    http_status: AtomicU16,
    rejection: Mutex<Rejection>,
    partial: Mutex<Option<PartialRigFailure>>,
}

#[derive(Default)]
struct Rejection {
    chat: Option<u16>,
    profile: Option<ProfileFallbackReason>,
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
        let profile = match (http_status, error) {
            (status @ (401 | 403 | 404 | 408 | 429 | 500 | 502 | 503 | 504 | 529), _) => {
                Some(ProfileFallbackReason::Http(status))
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
            _ => None,
        };
        if let Ok(mut rejection) = self.rejection.lock() {
            *rejection = Rejection { chat, profile };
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
