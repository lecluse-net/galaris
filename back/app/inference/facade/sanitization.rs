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
// cannot defer text. Only a possible unfinished match can be deferred.
type Rule = fn(input: &str, previous: Option<char>, complete: bool) -> Option<Edit>;
const RULES: &[Rule] = &[resource_urls::recognize];

fn sanitize(rules: &[Rule], text: &mut String, previous: Option<char>, complete: bool) -> Option<String> {
    let mut copied = 0;
    let mut output = String::new();
    let mut pending = None;
    for (start, _) in text.char_indices() {
        if start < copied {
            continue;
        }
        let before = text[..start].chars().next_back().or(previous);
        match rules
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
    conversation: bool,
    // Positions are stable in AIResult and preserve block order on close.
    pending: BTreeMap<usize, String>,
}

impl ResponseSanitizer {
    pub(super) fn conversation() -> Self {
        Self { conversation: true, ..Default::default() }
    }

    fn rules(&self) -> &'static [Rule] {
        if self.conversation { &[header, resource_urls::recognize] } else { RULES }
    }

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
        if let Some(tail) = sanitize(self.rules(), &mut message.content, before, complete) {
            self.pending.insert(position, tail);
            return !message.content.is_empty() || (!delta && previous.is_some());
        }
        true
    }

    pub(super) fn finish(self, messages: &mut [AIMessage]) -> impl Iterator<Item = AIMessage> {
        let rules = self.rules();
        self.pending.into_iter().map(move |(position, mut tail)| {
            let block = &mut messages[position];
            sanitize(rules, &mut tail, block.content.chars().next_back(), true);
            block.content.push_str(&tail);
            let id = block
                .stream_id
                .as_ref()
                .expect("only identified blocks defer text");
            AIMessage::text(tail, id)
        })
    }

    pub(super) fn answer(&self, text: &mut String) {
        sanitize(self.rules(), text, None, true);
    }
}

// Match the timestamp and delimiters emitted by Messenger. Only defer a
// plausible prefix, so ordinary Markdown can be published immediately.
fn header(input: &str, _: Option<char>, complete: bool) -> Option<Edit> {
    let candidate = input.strip_prefix('[')?;
    let pending = (!complete).then_some(Edit::Pending);
    let stamp = b"0000-00-00T00:00+00:00 | ";
    for (byte, pattern) in candidate.bytes().zip(stamp) {
        let matches = match pattern {
            b'0' => byte.is_ascii_digit(),
            b'+' => matches!(byte, b'+' | b'-'),
            _ => byte == *pattern,
        };
        if !matches {
            return None;
        }
    }
    let Some(author) = candidate.get(stamp.len()..) else { return pending };
    let Some(end) = author.find(['|', ']', '\r', '\n']) else {
        return pending;
    };
    if end < 2 || !author[..end].ends_with(' ') {
        return None;
    }
    let suffix = &author[end..];
    for kind in ["| AI]", "| human]", "| unknown]"] {
        if let Some(rest) = suffix.strip_prefix(kind) {
            if rest.is_empty() && !complete {
                return pending;
            }
            return Some(Edit::Replace {
                bytes: input.len() - rest.len() + usize::from(rest.starts_with([' ', '\n'])),
                with: String::new(),
            });
        }
        if kind.starts_with(suffix) {
            return pending;
        }
    }
    None
}

pub(crate) fn strip_history_headers(text: &mut String) {
    sanitize(&[header], text, None, true);
}

#[cfg(test)]
#[path = "../tests/inference/sanitization/mod.rs"]
mod tests;
