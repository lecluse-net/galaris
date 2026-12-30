//! Text rules run before publication, both for live blocks and for the
//! independent final answer. A rule can defer an unfinished match until the
//! next delta for that block. Replacements are never interpreted as input.
use std::collections::BTreeMap;

use super::super::contracts::{AIMessage, MessageType, StreamMode};

mod resource_urls;

enum Edit {
    Replace { bytes: usize, with: String },
    Pending,
}

// At each input position the first matching rule wins. A complete block
// cannot defer text. Rules must bound the length of an unfinished match.
type Rule = fn(input: &str, previous: Option<char>, complete: bool) -> Option<Edit>;
const RULES: &[Rule] = &[resource_urls::recognize];

fn sanitize(text: &mut String, previous: Option<char>, complete: bool) -> Option<String> {
    let mut copied = 0;
    let mut output = String::new();
    let mut pending = None;
    for (start, _) in text.char_indices() {
        if start < copied {
            continue;
        }
        let before = text[..start].chars().next_back().or(previous);
        match RULES
            .iter()
            .find_map(|rule| rule(&text[start..], before, complete))
        {
            Some(Edit::Replace { bytes, with }) => {
                output.push_str(&text[copied..start]);
                output.push_str(&with);
                copied = start + bytes;
            }
            Some(Edit::Pending) if !complete => {
                pending = Some(if start == 0 {
                    std::mem::take(text)
                } else {
                    text.split_off(start)
                });
                break;
            }
            _ => {}
        }
    }
    if copied != 0 {
        output.push_str(&text[copied..]);
        *text = output;
    }
    pending
}

#[derive(Default)]
pub(super) struct ResponseSanitizer {
    // Positions are stable in AIResult and preserve block order on close.
    pending: BTreeMap<usize, String>,
}

impl ResponseSanitizer {
    pub(super) fn push(
        &mut self,
        position: usize,
        previous: Option<&AIMessage>,
        message: &mut AIMessage,
    ) -> bool {
        if message.message_type != MessageType::Text {
            return true;
        }
        let delta = message.stream_mode == StreamMode::Delta;
        let tail = self.pending.remove(&position);
        let before = if delta {
            if let Some(mut tail) = tail {
                tail.push_str(&message.content);
                message.content = tail;
            }
            previous.and_then(|m| m.content.chars().next_back())
        } else {
            // A snapshot supersedes the entire preceding block, including its tail.
            None
        };
        let complete = message.stream_complete == Some(true) || message.stream_id.is_none();
        if let Some(tail) = sanitize(&mut message.content, before, complete) {
            self.pending.insert(position, tail);
            return !message.content.is_empty() || (!delta && previous.is_some());
        }
        true
    }

    pub(super) fn finish(self, messages: &mut [AIMessage]) -> impl Iterator<Item = AIMessage> {
        self.pending.into_iter().map(|(position, mut tail)| {
            let block = &mut messages[position];
            sanitize(&mut tail, block.content.chars().next_back(), true);
            block.content.push_str(&tail);
            let id = block
                .stream_id
                .as_ref()
                .expect("only identified blocks defer text");
            AIMessage::text(tail, id)
        })
    }

    pub(super) fn answer(text: &mut String) {
        sanitize(text, None, true);
    }
}

#[cfg(test)]
#[path = "../tests/inference/sanitization/mod.rs"]
mod tests;
