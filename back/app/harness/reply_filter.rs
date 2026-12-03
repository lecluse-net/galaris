//! Project exactly one assistant reply. Delimiters may cross provider chunks.

const HEADER_LIMIT: usize = 256;
const TAGS: [(&str, &str); 2] = [
    ("<galaris_turn_context>", "</galaris_turn_context>"),
    ("<galaris_message_context>", "</galaris_message_context>"),
];

fn timestamp(value: &str) -> bool {
    let mut chars = value.chars().peekable();
    let digits = |chars: &mut std::iter::Peekable<std::str::Chars<'_>>, n| {
        (0..n).all(|_| chars.next().is_some_and(char::is_numeric))
    };
    if !digits(&mut chars, 4)
        || chars.next() != Some('-')
        || !digits(&mut chars, 2)
        || chars.next() != Some('-')
        || !digits(&mut chars, 2)
        || !matches!(chars.next(), Some(' ' | 'T' | 't'))
        || !digits(&mut chars, 2)
        || chars.next() != Some(':')
        || !digits(&mut chars, 2)
    {
        return false;
    }
    if chars.next_if_eq(&':').is_some() && !digits(&mut chars, 2) {
        return false;
    }
    match chars.next() {
        None => true,
        Some('Z' | 'z') => chars.next().is_none(),
        Some('+' | '-') => {
            if !digits(&mut chars, 2) {
                return false;
            }
            chars.next_if_eq(&':');
            digits(&mut chars, 2) && chars.next().is_none()
        }
        _ => false,
    }
}

fn metadata(line: &str) -> bool {
    let Some((header, _)) = line.strip_prefix('[').and_then(|line| line.split_once(']')) else {
        return false;
    };
    if header.contains(['\n', '\r']) {
        return false;
    }
    let role = |value: &str| {
        ["ai", "human", "unknown"]
            .iter()
            .any(|role| value.trim().eq_ignore_ascii_case(role))
    };
    let mut parts = header.split('|');
    let (Some(first), Some(second)) = (parts.next(), parts.next()) else {
        return false;
    };
    if first.is_empty() || second.is_empty() {
        return false;
    }
    match parts.next() {
        None => role(second) || timestamp(first.trim_end()),
        Some(third) => parts.next().is_none() && timestamp(first.trim_end()) && role(third),
    }
}

#[derive(Default)]
enum Leading {
    #[default]
    Probe,
    Context {
        closing: &'static str,
        matched: usize,
    },
    Whitespace,
    Done,
}

#[derive(Clone, Copy)]
struct Fence {
    mark: char,
    len: usize,
}

#[derive(Default)]
enum Line {
    #[default]
    Prefix,
    Bracket,
    Marker {
        fence: Fence,
        counting: bool,
        trailing_space: bool,
    },
    Plain,
}

fn end(ch: char) -> bool {
    matches!(ch, '\r' | '\n')
}

fn indentation(ch: char) -> bool {
    matches!(ch, ' ' | '\t')
}

fn finish_marker(active: &mut Option<Fence>, marker: Fence, trailing_space: bool) {
    if marker.len < 3 {
        return;
    }
    if let Some(open) = active {
        if marker.mark == open.mark && marker.len >= open.len && trailing_space {
            *active = None;
        }
    } else {
        *active = Some(marker);
    }
}

#[derive(Default)]
pub(crate) struct ReplyFilter {
    leading: Leading,
    lead: String,
    lead_count: usize,
    stripped: bool,
    line: Line,
    head: String,
    head_count: usize,
    fence: Option<Fence>,
    truncated: bool,
}

impl ReplyFilter {
    pub(crate) fn feed(&mut self, text: &str) -> String {
        let mut output = String::new();
        for ch in text.chars() {
            if self.truncated {
                break;
            }
            self.push(ch, &mut output);
        }
        output
    }

    fn body(&mut self, ch: char, output: &mut String) {
        if self.truncated {
            return;
        }
        match &mut self.line {
            Line::Plain => output.push(ch),
            Line::Prefix => {
                self.head.push(ch);
                self.head_count += 1;
                if indentation(ch) && self.head_count <= 3 {
                    return;
                }
                if ch == '[' && self.fence.is_none() {
                    self.line = Line::Bracket;
                    return;
                }
                output.push_str(&std::mem::take(&mut self.head));
                self.head_count = 0;
                self.line = if matches!(ch, '`' | '~') {
                    Line::Marker {
                        fence: Fence { mark: ch, len: 1 },
                        counting: true,
                        trailing_space: true,
                    }
                } else {
                    Line::Plain
                };
            }
            Line::Bracket => {
                self.head.push(ch);
                self.head_count += 1;
                if ch == ']' && metadata(self.head.trim_start_matches(indentation)) {
                    self.truncated = true;
                    self.head.clear();
                    return;
                }
                if ch != ']' && !end(ch) && self.head_count < HEADER_LIMIT {
                    return;
                }
                output.push_str(&std::mem::take(&mut self.head));
                self.head_count = 0;
                self.line = Line::Plain;
            }
            Line::Marker {
                fence,
                counting,
                trailing_space,
            } => {
                if *counting && ch == fence.mark {
                    fence.len += 1;
                } else {
                    *counting = false;
                    *trailing_space &= ch.is_whitespace();
                }
                output.push(ch);
                if end(ch) {
                    finish_marker(&mut self.fence, *fence, *trailing_space);
                }
            }
        }
        if end(ch) {
            self.line = Line::Prefix;
        }
    }

    fn push(&mut self, ch: char, output: &mut String) {
        match &mut self.leading {
            Leading::Done => self.body(ch, output),
            Leading::Whitespace if ch.is_whitespace() => {}
            Leading::Whitespace => {
                self.leading = Leading::Done;
                self.body(ch, output);
            }
            Leading::Context { closing, matched } => {
                if Some(ch as u32) == closing.as_bytes().get(*matched).copied().map(u32::from) {
                    *matched += 1;
                    if *matched == closing.len() {
                        self.leading = Leading::Probe;
                        self.stripped = true;
                    }
                } else {
                    *matched = usize::from(ch == '<');
                }
            }
            Leading::Probe => {
                if self.stripped && self.lead.is_empty() && ch.is_whitespace() {
                    return;
                }
                self.lead.push(ch);
                self.lead_count += 1;
                let candidate = self.lead.trim_start();
                if let Some((_, closing)) = TAGS.iter().find(|(open, _)| candidate == *open) {
                    self.lead.clear();
                    self.lead_count = 0;
                    self.leading = Leading::Context {
                        closing,
                        matched: 0,
                    };
                } else if ch == ']' && metadata(candidate) {
                    self.lead.clear();
                    self.leading = Leading::Whitespace;
                } else if self.lead_count >= HEADER_LIMIT
                    || !(candidate.is_empty()
                        || (candidate.starts_with('[') && ch != ']' && !end(ch))
                        || TAGS.iter().any(|(open, _)| open.starts_with(candidate)))
                {
                    self.leading = Leading::Done;
                    for ch in std::mem::take(&mut self.lead).chars() {
                        self.body(ch, output);
                    }
                }
            }
        }
    }

    pub(crate) fn finish(&mut self) -> String {
        let mut output = String::new();
        // An unterminated echoed context is not user-visible content.
        if matches!(self.leading, Leading::Probe) {
            for ch in std::mem::take(&mut self.lead).chars() {
                self.body(ch, &mut output);
            }
        }
        self.leading = Leading::Done;
        if !self.truncated {
            output.push_str(&std::mem::take(&mut self.head));
        }
        output
    }
}

/// Keep the guard independent of chunk sizes and of the bounded live probe.
/// The provider has already assembled this text, so a long header can be
/// inspected in place without buffering it or treating it as authority.
pub(crate) fn invented_turn(text: &str) -> Option<usize> {
    let mut active = None;
    let mut offset = 0;
    for line in text.split_inclusive(end) {
        let content = line.trim_start_matches(indentation);
        if line.len() - content.len() <= 3 {
            if active.is_none() && metadata(content) {
                return Some(offset);
            }
            if let Some(mark @ ('`' | '~')) = content.chars().next() {
                let len = content
                    .bytes()
                    .take_while(|byte| *byte == mark as u8)
                    .count();
                finish_marker(
                    &mut active,
                    Fence { mark, len },
                    content[len..].trim().is_empty(),
                );
            }
        }
        offset += line.len();
    }
    None
}

pub(crate) fn project(text: &str) -> String {
    let mut filter = ReplyFilter::default();
    let mut reply = filter.feed(text);
    reply.push_str(&filter.finish());
    if let Some(offset) = invented_turn(&reply) {
        reply.truncate(offset);
    }
    reply
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_at_every_pair_of_utf8_boundaries_keep_the_same_public_reply() {
        let visible =
            "Noté ☀.\r\n~~~text\r\n[Quoted | human] Citation.\r\n~~~\r\n[Important] Fin.\n";
        for (start, close) in TAGS {
            let raw = format!(
                " {start}{{\"hidden\":\"privé\"}}{close}\n[Agent | AI] {visible}[Client | human] Inventé."
            );
            assert_eq!(project(&raw), visible);
            let cuts: Vec<_> = raw
                .char_indices()
                .map(|(index, _)| index)
                .chain([raw.len()])
                .collect();
            for (index, &first) in cuts.iter().enumerate() {
                for &second in &cuts[index..] {
                    let mut filter = ReplyFilter::default();
                    let actual = filter.feed(&raw[..first])
                        + &filter.feed(&raw[first..second])
                        + &filter.feed(&raw[second..])
                        + &filter.finish();
                    assert_eq!(actual, visible, "partition {first}, {second}");
                }
            }
        }
    }

    #[test]
    fn context_is_not_released_when_interrupted_and_plain_brackets_remain_visible() {
        let mut filter = ReplyFilter::default();
        assert_eq!(filter.feed("<galaris_message_"), "");
        assert_eq!(filter.feed("context>"), "");
        assert_eq!(filter.feed(&"hidden".repeat(10_000)), "");
        assert_eq!(filter.finish(), "");
        let plain = format!("Bonjour\n[{}", "x".repeat(512));
        assert_eq!(project(&plain), plain);
    }

    #[test]
    fn the_tool_guard_reads_the_exact_header_even_beyond_the_live_probe_limit() {
        let header = format!("[2026-09-01T10:00+02:00 | {}] Inventé.", "X".repeat(512));
        assert_eq!(invented_turn(&format!("Noté.\n{header}")), Some(7));
        assert_eq!(project(&format!("Noté.\n{header}")), "Noté.\n");
        assert!(invented_turn(&format!("```text\n{header}\n```\n")).is_none());
        assert!(invented_turn(&format!("    {header}")).is_none());
    }
}
