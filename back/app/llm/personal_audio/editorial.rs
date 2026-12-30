use scraper::{Html, Node};

const CHUNK: usize = 2000;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum InvalidChunk {
    Empty,
    Offset,
}

pub(super) fn speech_chunk(
    html: &str,
    offset: usize,
) -> Result<(String, usize, bool), InvalidChunk> {
    let text = visible_text(html);
    if text.is_empty() {
        return Err(InvalidChunk::Empty);
    }
    let mut positions = text.char_indices().skip(offset);
    let Some((start, _)) = positions.next() else {
        return Err(InvalidChunk::Offset);
    };
    let mut end = offset + 1;
    let mut end_byte = text.len();
    let mut boundary = None;
    for (byte, ch) in positions {
        if end == offset + CHUNK {
            end_byte = byte;
            break;
        }
        end += 1;
        if end >= offset + CHUNK / 2 && matches!(ch, ' ' | '\n') {
            boundary = Some((end, byte + ch.len_utf8()));
        }
    }
    if end_byte != text.len()
        && let Some((next, byte)) = boundary
    {
        end = next;
        end_byte = byte;
    }
    Ok((
        text[start..end_byte].to_owned(),
        end,
        end_byte == text.len(),
    ))
}

fn append_text(output: &mut String, text: &str, pre: bool) {
    if pre {
        for character in text.chars() {
            output.push(if character == '\t' { '\n' } else { character });
        }
    } else {
        let mut whitespace = false;
        for character in text.chars() {
            if character.is_whitespace() {
                if !whitespace {
                    output.push(' ');
                }
                whitespace = true;
            } else {
                output.push(character);
                whitespace = false;
            }
        }
    }
}

fn visible_text(html: &str) -> String {
    let document = Html::parse_fragment(html);
    let mut text = String::new();
    let mut stack = vec![(document.tree.root(), false, false, None::<i64>)];
    while let Some((node, leave, pre, ordered)) = stack.pop() {
        match node.value() {
            Node::Element(element) => {
                let tag = element.name();
                if leave {
                    if matches!(
                        tag,
                        "p" | "pre"
                            | "blockquote"
                            | "figure"
                            | "figcaption"
                            | "caption"
                            | "tr"
                            | "td"
                            | "th"
                            | "ul"
                            | "ol"
                            | "hr"
                            | "li"
                            | "h1"
                            | "h2"
                            | "h3"
                            | "h4"
                            | "h5"
                            | "h6"
                    ) {
                        text.push('\n');
                    }
                    continue;
                }
                match tag {
                    "script" | "style" | "template" => continue,
                    "br" => {
                        text.push('\n');
                        continue;
                    }
                    "img" => {
                        text.push_str(element.attr("alt").unwrap_or(""));
                        continue;
                    }
                    "li" => match ordered {
                        Some(index) => text.push_str(&format!("{index}. ")),
                        None => text.push_str("• "),
                    },
                    _ => (),
                }
                stack.push((node, true, pre, None));
                let pre = pre || tag == "pre";
                let mut index = (tag == "ol").then(|| {
                    element
                        .attr("start")
                        .and_then(|n| n.parse::<i64>().ok())
                        .unwrap_or(1)
                });
                let mut children = Vec::new();
                for child in node.children() {
                    let rank = if child
                        .value()
                        .as_element()
                        .is_some_and(|el| el.name() == "li")
                    {
                        let current = index;
                        index = index.map(|n| n.saturating_add(1));
                        current
                    } else {
                        None
                    };
                    children.push((child, false, pre, rank));
                }
                stack.extend(children.into_iter().rev());
            }
            Node::Text(raw) => append_text(&mut text, &raw.text, pre),
            _ => stack.extend(
                node.children()
                    .map(|child| (child, false, pre, None))
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev(),
            ),
        }
    }
    text.trim().to_owned()
}

#[cfg(test)]
#[path = "../tests/personal_audio/editorial/mod.rs"]
mod tests;
