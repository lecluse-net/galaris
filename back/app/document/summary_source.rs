//! Project stored document sources without executing or resolving document content.

use scraper::{ElementRef, Html, Node};

const INVALID_DATA: &str = "The Data Document summary source is not valid JSON";

pub(super) fn editorial_text(source: &str) -> Result<String, &'static str> {
    let fragment = Html::parse_fragment(source);
    let mut output = String::new();
    enum Task<'a> {
        Element(ElementRef<'a>, bool, Option<i64>),
        Text(&'a str, bool),
        Separator(char),
        FinishItem(usize),
    }
    let mut tasks = vec![Task::Element(fragment.root_element(), false, None)];
    while let Some(task) = tasks.pop() {
        match task {
            Task::Separator(c) => output.push(c),
            Task::FinishItem(start) => {
                let end = start + output[start..].trim_end_matches(editorial_space).len();
                output.truncate(end);
                let leading = output[start..].len()
                    - output[start..].trim_start_matches(editorial_space).len();
                output.drain(start..start + leading);
                output.push('\n');
            }
            Task::Text(text, true) => output.push_str(text),
            Task::Text(text, false) => {
                let mut space = false;
                for c in text.chars() {
                    if editorial_space(c) {
                        if !space {
                            output.push(' ');
                        }
                        space = true;
                    } else {
                        output.push(c);
                        space = false;
                    }
                }
            }
            Task::Element(element, pre, number) => {
                if let Some(number) = number {
                    output.push_str(&format!("{number}. "));
                }
                let tag = element.value().name();
                match tag {
                    "script" | "style" | "template" => continue,
                    "img" => {
                        output.push_str(element.attr("alt").unwrap_or(""));
                        continue;
                    }
                    "br" => {
                        output.push('\n');
                        continue;
                    }
                    "li" => {
                        if number.is_none() {
                            output.push_str("• ");
                        }
                        tasks.push(Task::FinishItem(output.len()));
                    }
                    "td" | "th" => tasks.push(Task::Separator('\t')),
                    "p" | "pre" | "blockquote" | "figure" | "figcaption" | "caption" | "tr"
                    | "ul" | "ol" | "hr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        tasks.push(Task::Separator('\n'))
                    }
                    _ => (),
                }
                let pre = (pre || tag == "pre") && tag != "ol";
                let start = element
                    .attr("start")
                    .and_then(|n| n.parse::<i64>().ok())
                    .unwrap_or(1);
                for (i, node) in element
                    .children()
                    .enumerate()
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                {
                    if let Some(child) = ElementRef::wrap(node) {
                        let number = (tag == "ol").then(|| start.saturating_add(i as i64));
                        tasks.push(Task::Element(child, pre, number));
                    } else if let Node::Text(text) = node.value()
                        && tag != "ol"
                    {
                        tasks.push(Task::Text(&text.text, pre));
                    }
                }
            }
        }
    }
    Ok(output.trim_matches(editorial_space).into())
}

pub(super) fn editorial_space(character: char) -> bool {
    character.is_whitespace() || matches!(character, '\u{001c}'..='\u{001f}')
}

pub(super) fn collapse(source: &str) -> String {
    source.split(editorial_space).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

pub(crate) fn canonical_data(source: &str) -> Result<String, &'static str> {
    super::data_lifecycle::codec::canonical(source).map_err(|_| INVALID_DATA)
}

#[cfg(test)]
#[path = "tests/summary_source/mod.rs"]
mod tests;
