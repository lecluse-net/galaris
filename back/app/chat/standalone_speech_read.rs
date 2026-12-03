//! Chat authorization for reading the exact published journal text aloud.

use super::{Caller, Read, ReadFault, human_scope_for_read, journal, outcome, viewer};
use galaris_database::{Error, PgConnection};

pub use journal::message_speech::Source;

pub enum MessageFault {
    Room(ReadFault),
    Missing,
    NotAnAgent,
}

pub async fn authors(
    db: &mut PgConnection,
    caller: Caller<'_>,
    room: &str,
    agent: Option<i32>,
) -> Read<Vec<i32>> {
    let viewer = match viewer(db, &caller, agent).await? {
        Ok(viewer) => viewer,
        Err(fault) => return Ok(Err(fault)),
    };
    let mut authors = match outcome(journal::message_speech::authors(db, viewer, room).await?) {
        Ok(authors) => authors,
        Err(fault) => return Ok(Err(fault)),
    };
    let allowed = human_scope_for_read(db, caller.user, caller.codes).await?;
    authors.retain(|speaker| allowed.binary_search(speaker).is_ok());
    Ok(Ok(authors))
}

pub async fn message(
    db: &mut PgConnection,
    caller: Caller<'_>,
    room: &str,
    id: &str,
    agent: Option<i32>,
) -> Result<Result<(i32, Source), MessageFault>, Error> {
    let viewer = match viewer(db, &caller, agent).await? {
        Ok(viewer) => viewer,
        Err(fault) => return Ok(Err(MessageFault::Room(fault))),
    };
    let source = match outcome(journal::message_speech::source(db, viewer, room, id).await?) {
        Ok(Some(source)) => source,
        Ok(None) => return Ok(Err(MessageFault::Missing)),
        Err(fault) => return Ok(Err(MessageFault::Room(fault))),
    };
    let Some(speaker) = source.agent_id else { return Ok(Err(MessageFault::NotAnAgent)) };
    let allowed = human_scope_for_read(db, caller.user, caller.codes).await?;
    Ok(if allowed.binary_search(&speaker).is_ok() { Ok((speaker, source)) } else { Err(MessageFault::Missing) })
}

fn discard_formatting(mut rest: &str, marker: &str, fenced: bool) -> String {
    let mut result = String::new();
    while let Some((before, after)) = rest.split_once(marker) {
        let Some((inner, suffix)) = after.split_once(marker) else { break };
        result.push_str(before);
        if fenced { result.push(' '); } else { result.push_str(inner); }
        rest = suffix;
    }
    result.push_str(rest);
    result
}

fn link_labels(mut rest: &str) -> String {
    let mut result = String::new();
    while let Some((before, after)) = rest.split_once('[') {
        let Some((label, suffix)) = after.split_once(']') else { break };
        result.push_str(before);
        if let Some((address, remaining)) = suffix.strip_prefix('(').and_then(|s| s.split_once(')')) {
            if !label.is_empty() && !address.is_empty() {
                result.push_str(label);
                rest = remaining;
                continue;
            }
        }
        // Every '[' up to this ']' has the same unmatched destination.
        result.push('[');
        result.push_str(label);
        result.push(']');
        rest = suffix;
    }
    result.push_str(rest);
    result
}

fn space(value: char) -> bool {
    value.is_whitespace() || matches!(value, '\u{001c}'..='\u{001f}')
}

fn emoji(value: char) -> bool {
    matches!(value as u32,
        0x00A9 | 0x00AE | 0x200D | 0x203C | 0x2049 | 0x20E3 | 0x2122 | 0x2139
        | 0x3030 | 0x303D | 0x3297 | 0x3299 | 0xFE0F
        | 0x2300..=0x23FF | 0x25A0..=0x27BF | 0x1F000..=0x1FAFF)
}

/// Keep the same spoken Markdown projection as the Voice facade.
pub fn spoken_text(text: &str) -> String {
    let without_code = discard_formatting(text, "```", true);
    let without_ticks = discard_formatting(&without_code, "`", false);
    let links = link_labels(&without_ticks);
    let mut clean = String::new();
    for (index, line) in links.split('\n').enumerate() {
        if index != 0 { clean.push('\n'); }
        clean.push_str(line.trim_start_matches(|c| space(c) || matches!(c, '>' | '*' | '#' | '-')));
    }
    let words: String = clean.replace("**", "").replace("__", "").replace('*', "")
        .chars().map(|value| if emoji(value) { ' ' } else { value }).collect();
    words.split(space).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::spoken_text;

    #[test]
    fn speech_keeps_words_but_not_styles_destinations_or_code_blocks() {
        for (text, expected) in [
            ("**Bien sûr** 😀 — [ouvrez ce lien](https://example.test)", "Bien sûr — ouvrez ce lien"),
            ("  ### Bonjour `R2`\n> Lisez [la note](https://example.test).\n```discard()\n```", "Bonjour R2 Lisez la note."),
            ("avant ```code()\n``` 🤖 🧑‍🔧 après", "avant après"),
            ("[[](pas vide) []() `sans fin", "[ []() `sans fin"),
            ("_**_ projet\u{001c}suivant", "projet suivant"),
        ] {
            assert_eq!(spoken_text(text), expected);
        }
    }
}
