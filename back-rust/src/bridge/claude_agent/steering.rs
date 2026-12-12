use std::{
    future::pending,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufRead, AsyncWrite},
    time::{Instant, sleep_until, timeout},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::app::harness::contracts::InferenceError;

use super::wire::{FrameReader, send_frame};

const INTERRUPT_TIMEOUT: Duration = Duration::from_secs(8);
const CLOSED_INPUT_TIMEOUT: Duration = Duration::from_secs(2);
const MISSING_CONFIRMATION: InferenceError =
    InferenceError::Protocol("Claude Agent did not confirm the requested interruption.");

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
    deadline: Instant,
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
                frame = output.read() => return frame,
                _ = self.requested() => {
                    if let Err(error) = self.send(input).await {
                        // The CLI can close stdin after finishing a turn while its
                        // terminal frame is still in the stdout pipe.
                        return terminal_after_closed_input(output, error).await;
                    }
                },
                _ = self.expired() => return Err(MISSING_CONFIRMATION),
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

    async fn expired(&self) {
        if let Some(request) = &self.request
            && request.state != Acknowledgement::Rejected
        {
            sleep_until(request.deadline).await;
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
        timeout(INTERRUPT_TIMEOUT, send_frame(input, &frame))
            .await
            .map_err(|_| MISSING_CONFIRMATION)??;
        self.request = Some(Request {
            id,
            state: Acknowledgement::Waiting,
            deadline: Instant::now() + INTERRUPT_TIMEOUT,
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
    timeout(CLOSED_INPUT_TIMEOUT, async {
        while let Some(frame) = output.read().await? {
            if frame["type"] == "result" {
                return Ok(Some(frame));
            }
        }
        Err(error)
    })
    .await
    .map_err(|_| error)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_the_acknowledged_interrupt_and_exact_session_confirm_steering() {
        let session = Uuid::new_v4();
        let interrupted = json!({
            "type": "result",
            "subtype": "error_during_execution",
            "is_error": true,
            "session_id": session,
        });
        for accepted in [true, false] {
            let signal = SteeringSignal::default();
            let mut interrupt = Interrupt::new(Some(signal.clone()));
            let mut input = Vec::new();
            signal.request();
            interrupt.requested().await;
            interrupt.send(&mut input).await.unwrap();
            let sent: Value = serde_json::from_slice(&input).unwrap();
            assert_eq!(sent["type"], "control_request");
            assert_eq!(sent["request"]["subtype"], "interrupt");
            assert!(interrupt.blocks_callbacks());
            interrupt.observe_acknowledgement(&json!({
                "type":"control_response",
                "response":{"request_id":Uuid::new_v4(),"subtype":"success"},
            }));
            assert!(!interrupt.confirm_terminal(&interrupted, session));
            interrupt.observe_acknowledgement(&json!({
                "type":"control_response",
                "response":{
                    "request_id":sent["request_id"],
                    "subtype":if accepted {"success"} else {"error"},
                },
            }));
            assert!(!signal.confirmed());
            assert!(!interrupt.confirm_terminal(&interrupted, Uuid::new_v4()));
            let mut failed = interrupted.clone();
            failed["api_error_status"] = json!(503);
            assert!(!interrupt.confirm_terminal(&failed, session));
            let mut normal = interrupted.clone();
            normal["subtype"] = json!("success");
            normal["is_error"] = json!(false);
            assert!(!interrupt.confirm_terminal(&normal, session));
            assert_eq!(interrupt.confirm_terminal(&interrupted, session), accepted);
            assert_eq!(signal.confirmed(), accepted);
            assert_eq!(interrupt.blocks_callbacks(), accepted);
        }
    }

    #[tokio::test]
    async fn a_normal_terminal_wins_when_the_interrupt_cannot_be_written() {
        let signal = SteeringSignal::default();
        let mut interrupt = Interrupt::new(Some(signal.clone()));
        let (mut input, child_input) = tokio::io::duplex(1024);
        drop(child_input);
        let (mut child_output, output) = tokio::io::duplex(1024);
        let mut output = FrameReader::new(tokio::io::BufReader::new(output));
        signal.request();
        let mut event = Box::pin(interrupt.next_frame(&mut input, &mut output));
        // The rejected write happens before the child's final stdout bytes arrive.
        assert!(futures_util::poll!(event.as_mut()).is_pending());
        let terminal = json!({"type":"result","subtype":"success","is_error":false,
            "result":"Synthetic completed answer"});
        send_frame(&mut child_output, &terminal).await.unwrap();
        assert_eq!(event.await.unwrap(), Some(terminal));
        assert!(!signal.confirmed());
    }
}
