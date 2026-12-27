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
mod tests {
    use super::*;
    #[test]
    fn response_history_keeps_deduplicating_after_4096_distinct_turns() {
        let mut gate = ResponseGate::default();
        let mut queue = VecDeque::new();
        for n in 0..4097 {
            let response = format!("reply-{n}");
            gate.accept(
                Event::ResponseStarted {
                    response: response.clone(),
                },
                &mut queue,
            )
            .unwrap();
            gate.accept(
                Event::Finished {
                    response,
                    outcome: Outcome::Completed,
                },
                &mut queue,
            )
            .unwrap();
        }
        gate.accept(
            Event::ResponseStarted {
                response: "reply-0".into(),
            },
            &mut queue,
        )
        .unwrap();
        assert_eq!(queue.len(), 4097 * 2);
    }

    #[test]
    fn realtime_barge_in_discards_late_audio_and_tools_and_leaves_one_terminal() {
        let mut gate = ResponseGate::default();
        let mut queue = VecDeque::new();
        let start = |response: &str| Event::ResponseStarted {
            response: response.into(),
        };
        let finish = |response: &str| Event::Finished {
            response: response.into(),
            outcome: Outcome::Completed,
        };
        gate.accept(start("old"), &mut queue).unwrap();
        gate.accept(Event::SpeechStarted, &mut queue).unwrap();
        gate.accept(
            Event::Audio {
                response: "old".into(),
                item: "item".into(),
                pcm: vec![0, 0],
            },
            &mut queue,
        )
        .unwrap();
        gate.accept(start("new"), &mut queue).unwrap();
        gate.accept(finish("old"), &mut queue).unwrap();
        gate.accept(start("old"), &mut queue).unwrap();
        gate.accept(
            Event::ToolCall {
                response: "old".into(),
                item: "stale".into(),
                call: "stale".into(),
                name: "never_dispatch".into(),
                arguments: "{}".into(),
            },
            &mut queue,
        )
        .unwrap();
        gate.accept(finish("new"), &mut queue).unwrap();
        gate.accept(finish("new"), &mut queue).unwrap();
        assert_eq!(
            queue,
            VecDeque::from([
                start("old"),
                Event::SpeechStarted,
                Event::Finished {
                    response: "old".into(),
                    outcome: Outcome::Interrupted
                },
                start("new"),
                finish("new")
            ])
        );
    }
}
