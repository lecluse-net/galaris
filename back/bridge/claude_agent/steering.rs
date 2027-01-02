use std::{
    future::pending,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncWrite};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::app::inference::contracts::InferenceError;

use super::wire::{FrameReader, send_frame};

/// One backend request to interrupt a Claude turn cooperatively.
#[derive(Clone, Default)]
pub(crate) struct SteeringSignal {
    requested: CancellationToken,
    confirmed: Arc<AtomicBool>,
}

impl SteeringSignal {
    pub(crate) fn request(&self) {
        self.requested.cancel();
    }

    pub(crate) fn confirmed(&self) -> bool {
        self.confirmed.load(Ordering::Acquire)
    }
}

pub(super) struct Interrupt {
    signal: Option<SteeringSignal>,
    request: Option<Request>,
}

struct Request {
    id: String,
    state: Acknowledgement,
}

#[derive(PartialEq, Eq)]
enum Acknowledgement {
    Waiting,
    Accepted,
    Rejected,
}

impl Interrupt {
    pub(super) fn new(signal: Option<SteeringSignal>) -> Self {
        Self {
            signal,
            request: None,
        }
    }

    pub(super) async fn next_frame(
        &mut self,
        input: &mut (impl AsyncWrite + Unpin),
        output: &mut FrameReader<impl AsyncBufRead + Unpin>,
    ) -> Result<Option<Value>, InferenceError> {
        loop {
            tokio::select! {
                frame = output.read() => return frame.map_err(Into::into),
                _ = self.requested() => {
                    if let Err(error) = self.send(input).await {
                        // The CLI can close stdin after finishing a turn while its
                        // terminal frame is still in the stdout pipe.
                        return terminal_after_closed_input(output, error).await;
                    }
                },
            }
        }
    }

    async fn requested(&self) {
        if self.request.is_none()
            && let Some(signal) = &self.signal
        {
            signal.requested.cancelled().await;
        } else {
            pending().await
        }
    }

    async fn send(&mut self, input: &mut (impl AsyncWrite + Unpin)) -> Result<(), InferenceError> {
        let id = Uuid::new_v4().to_string();
        let frame = json!({
            "type": "control_request",
            "request_id": id,
            "request": {"subtype": "interrupt"},
        });
        send_frame(input, &frame).await?;
        self.request = Some(Request {
            id,
            state: Acknowledgement::Waiting,
        });
        Ok(())
    }

    pub(super) fn blocks_callbacks(&self) -> bool {
        self.request
            .as_ref()
            .is_some_and(|request| request.state != Acknowledgement::Rejected)
    }

    pub(super) fn observe_acknowledgement(&mut self, frame: &Value) {
        if let Some(request) = &mut self.request
            && request.state == Acknowledgement::Waiting
            && frame["response"]["request_id"] == request.id
        {
            match frame["response"]["subtype"].as_str() {
                Some("success") => request.state = Acknowledgement::Accepted,
                Some("error") => request.state = Acknowledgement::Rejected,
                _ => {}
            }
        }
    }

    pub(super) fn confirm_terminal(&self, frame: &Value, session: Uuid) -> bool {
        let Some(signal) = &self.signal else {
            return false;
        };
        if self
            .request
            .as_ref()
            .is_some_and(|request| request.state == Acknowledgement::Accepted)
            && frame["subtype"] == "error_during_execution"
            && frame["is_error"] == true
            && frame["api_error_status"].is_null()
            && frame["session_id"]
                .as_str()
                .and_then(|id| Uuid::parse_str(id).ok())
                == Some(session)
        {
            signal.confirmed.store(true, Ordering::Release);
            return true;
        }
        false
    }
}

async fn terminal_after_closed_input(
    output: &mut FrameReader<impl AsyncBufRead + Unpin>,
    error: InferenceError,
) -> Result<Option<Value>, InferenceError> {
    while let Some(frame) = output.read().await? {
        if frame["type"] == "result" {
            return Ok(Some(frame));
        }
    }
    Err(error)
}

#[cfg(test)]
#[path = "tests/steering/mod.rs"]
mod tests;
