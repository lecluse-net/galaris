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
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn image_and_link_keep_the_same_file_uri_across_every_stream_split() {
        let host = std::env::var("APP_HOST").unwrap_or_else(|_| "http://localhost:8484".into());
        let host = url::Url::parse(&host).unwrap();
        let origin = &host[..url::Position::BeforePath];
        let authority = format!(
            "//{}",
            &host[url::Position::BeforeHost..url::Position::BeforePath]
        );
        let id = Uuid::new_v4();
        let path = format!("/files?uri=file%3A%2F%2F{id}");
        let expected = format!("![Preview](file://{id})\n\n[Download](file://{id})");
        for prefix in [origin, "", &authority] {
            let input = format!("![Preview]({origin}{path})\n\n[Download]({prefix}{path})");
            let mut answer = input.clone();
            ResponseSanitizer::answer(&mut answer);
            assert_eq!(answer, expected);
            for split in 1..input.len() {
                let mut sanitizer = ResponseSanitizer::default();
                let mut first = AIMessage::text(input[..split].into(), "reply");
                let mut last = AIMessage::text(input[split..].into(), "reply");
                last.stream_complete = Some(true);
                sanitizer.push(0, None, &mut first);
                sanitizer.push(0, Some(&first), &mut last);
                assert_eq!(first.content + &last.content, expected, "split at {split}");
            }
        }
    }

    #[test]
    fn only_unambiguous_local_resource_links_are_rewritten() {
        let host = std::env::var("APP_HOST").unwrap_or_else(|_| "http://localhost:8484".into());
        let host = host.trim_end_matches('/');
        let id = Uuid::new_v4();
        let attachment = Uuid::new_v4();
        let mut text = format!(
            r#"Résumé «{host}/files?agent_id=2&uri=cloud%3A%2F%2Farchive%2FA%2520B». <a href="{host}/documents?document_id={id}&amp;attachment_id={attachment}">{host}/topic/{id}</a> ({host}/agent?agent_id=3)"#
        );
        let expected = format!(
            r#"Résumé «cloud://archive/A%20B». <a href="document://{id}/attachments/{attachment}">galaris://topic/{id}</a> (galaris://agent/3)"#
        );
        ResponseSanitizer::answer(&mut text);
        assert_eq!(text, expected);
        ResponseSanitizer::answer(&mut text);
        assert_eq!(text, expected);

        for original in [
            format!("https://outside.invalid/files?uri=file%3A%2F%2F{id}"),
            format!("https://[2001:db8::1]/files?uri=file%3A%2F%2F{id}"),
            format!("{host}@outside.invalid/files?uri=file%3A%2F%2F{id}"),
            format!("//outside.invalid/files?uri=file%3A%2F%2F{id}"),
            format!("https://outside.invalid/?next=/files?uri=file%3A%2F%2F{id}"),
            format!("/other/files?uri=file%3A%2F%2F{id}"),
            format!("https://outside.invalid/?next={host}/work?work_id={id}"),
            format!("{host}/files?uri=http%3A%2F%2Foutside.invalid"),
            format!("{host}/files?uri=https%3A%2F%2Foutside.invalid"),
            format!("{host}/files?uri=mailto%3A%2F%2Foutside.invalid"),
            format!("{host}/files?uri=javascript%3A%2F%2Fexample"),
            format!("{host}/files?uri=file%3A%2F%2F{id}&uri=memory://{id}"),
            format!("{host}/files?uri=file://broken"),
            format!("{host}/files?uri=cloud://bucket/../secret"),
            format!("{host}/settings?work_id={id}"),
            format!("{host}/work?work_id={id}&round_id={id}"),
            format!("file://{id}"),
        ] {
            let mut answer = original.clone();
            ResponseSanitizer::answer(&mut answer);
            assert_eq!(answer, original);
        }
    }
}
