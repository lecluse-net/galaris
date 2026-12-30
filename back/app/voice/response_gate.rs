//! Fence the provider's response stream from interrupted audio and replayed tool output.
use std::collections::{HashSet, VecDeque};

use super::realtime::{Error, Event, Outcome};

#[derive(Default)]
pub(crate) struct ResponseGate {
    opened: HashSet<String>,
    active: Option<Active>,
}

struct Active {
    id: String,
    muted: bool,
    calls: HashSet<String>,
}

impl ResponseGate {
    #[cfg(test)]
    pub(crate) fn mute(&mut self, response: &str) {
        if let Some(active) = self.active.as_mut().filter(|active| active.id == response) {
            active.muted = true;
        }
    }

    pub(crate) fn accept(
        &mut self,
        event: Event,
        ready: &mut VecDeque<Event>,
    ) -> Result<(), Error> {
        match &event {
            Event::ResponseStarted { response } => {
                if self.opened.contains(response) {
                    return Ok(());
                }
                self.opened.insert(response.clone());
                if let Some(previous) = self.active.replace(Active {
                    id: response.clone(),
                    muted: false,
                    calls: HashSet::new(),
                }) {
                    ready.push_back(Event::Finished {
                        response: previous.id,
                        outcome: Outcome::Interrupted,
                    });
                }
            }
            Event::SpeechStarted => {
                // Server VAD may emit the barge-in before acknowledging cancellation.
                if let Some(active) = self.active.as_mut() {
                    active.muted = true;
                }
            }
            Event::Finished { response, .. } => {
                let Some(active) = self.active.as_ref().filter(|active| &active.id == response)
                else {
                    return Ok(());
                };
                if active.muted {
                    ready.push_back(Event::Finished {
                        response: response.clone(),
                        outcome: Outcome::Interrupted,
                    });
                    self.active = None;
                    return Ok(());
                }
                self.active = None;
            }
            Event::Audio { response, .. }
            | Event::Text { response, .. }
            | Event::OutputItem { response, .. } => {
                if !self
                    .active
                    .as_ref()
                    .is_some_and(|active| &active.id == response && !active.muted)
                {
                    return Ok(());
                }
            }
            Event::ToolCall { response, call, .. } => {
                let Some(active) = self
                    .active
                    .as_mut()
                    .filter(|active| &active.id == response && !active.muted)
                else {
                    return Ok(());
                };
                if !active.calls.insert(call.clone()) {
                    return Ok(());
                }
            }
            _ => {}
        }
        ready.push_back(event);
        Ok(())
    }
}

#[cfg(test)]
#[path = "tests/response_gate/mod.rs"]
mod tests;
