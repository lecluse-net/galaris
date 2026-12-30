use std::sync::Arc;
use crate::core::editorial::fragment::{Element, Profile, parse_fragment};

const WORDS: usize = 360;
const OVERLAP: usize = 60;


#[derive(Default, Debug, Clone, Copy)]
pub(super) enum Kind {
    #[default]
    Body,
    Summary,
    Plain,
}

#[derive(Default, Debug)]
pub(super) struct Chunk {
    pub kind: Kind,
    pub text: String,
    pub start: usize,
    pub end: usize,
    pub path: Vec<Arc<str>>,
}

fn windows(words: &[&str]) -> Vec<String> {
    let mut result = Vec::new();
    for start in (0..words.len()).step_by(WORDS - OVERLAP) {
        let end = (start + WORDS).min(words.len());
        result.push(words[start..end].join(" "));
        if end == words.len() {
            break;
        }
    }
    result
}

pub(super) fn plain(search: &str, title: &str) -> Vec<Chunk> {
    let words: Vec<_> = search.split_whitespace().collect();
    let bodies = if words.is_empty() {
        vec![title.to_owned()]
    } else {
        windows(&words)
    };
    bodies
        .into_iter()
        .map(|text| Chunk {
            kind: Kind::Plain,
            text,
            ..Chunk::default()
        })
        .collect()
}

fn has_header(block: &Element<'_>) -> bool {
    block.subtree().any(|element| element.tag() == "th")
}

fn table_rows(text: &str, header: bool) -> Vec<String> {
    let mut rows = text.lines().filter(|row| !row.trim().is_empty()).peekable();
    let header = if header {
        rows.next().unwrap_or_default()
    } else {
        ""
    };
    let width = header.split_whitespace().count();
    if rows.peek().is_none() || width >= WORDS / 2 {
        return Vec::new();
    }
    let mut result = Vec::new();
    let mut pending = Vec::new();
    let mut count = 0;
    let render = |body: String| {
        if header.is_empty() {
            body
        } else {
            format!("{header}\n{body}")
        }
    };
    for row in rows {
        let words: Vec<_> = row.split_whitespace().collect();
        if count + words.len() > WORDS - width && count > 0 {
            result.push(render(pending.join("\n")));
            pending.clear();
            count = 0;
        }
        if words.len() > WORDS - width {
            result.extend(words.chunks(WORDS - width).map(|part| render(part.join(" "))));
        } else {
            count += words.len();
            pending.push(row);
        }
    }
    if count > 0 {
        result.push(render(pending.join("\n")))
    }
    result
}

/// Preserve end-exclusive top-level offsets even around empty blocks.
fn split_profile(html: &str, profile: Profile) -> Option<Vec<Chunk>> {
    if html.trim().is_empty() {
        return Some(vec![]);
    }
    let document = parse_fragment(html, profile).ok()?;
    let mut result = Vec::new();
    let mut pending = Chunk::default();
    let mut count = 0;
    let mut headings = Vec::<(u8, Arc<str>)>::new();
    for (index, block) in document.elements().enumerate() {
        let text = block.visible_text().ok()?;
        if text.is_empty() {
            continue;
        }
        let heading = match block.tag().as_bytes() {
            [b'h', level @ b'1'..=b'6'] => Some(*level),
            _ => None,
        };
        let words: Vec<_> = text.split_whitespace().collect();
        if count > 0 && (heading.is_some() || count + words.len() > WORDS) {
            result.push(std::mem::take(&mut pending));
            count = 0;
        }
        if let Some(level) = heading {
            headings.retain(|(depth, _)| *depth < level);
            headings.push((level, Arc::from(text.as_str())));
        }
        let path = || headings.iter().map(|(_, value)| value.clone()).collect();
        if words.len() > WORDS {
            let mut slices = if block.tag() == "table" {
                table_rows(&text, has_header(&block))
            } else {
                Vec::new()
            };
            if slices.is_empty() {
                slices = windows(&words)
            }
            result.extend(slices.into_iter().map(|text| Chunk {
                kind: Kind::Body,
                text,
                start: index,
                end: index + 1,
                path: path(),
            }));
        } else {
            if count == 0 {
                pending.start = index;
                pending.path = path();
            } else {
                pending.text.push('\n');
            }
            pending.text.push_str(&text);
            pending.end = index + 1;
            count += words.len();
        }
    }
    if count > 0 {
        result.push(pending)
    }
    Some(result)
}

#[cfg(test)]
include!("../tests/indexing/chunks/cases.rs");

fn split(html: &str) -> Option<Vec<Chunk>> {
    split_profile(html, Profile::RichText)
}

pub(super) fn build(job: &super::Job) -> Option<Vec<Chunk>> {
    let Some(html) = job.content.as_deref() else {
        return Some(plain(&job.search_text, &job.title));
    };
    if job.document_revision.is_none() {
        return split(html).filter(|parts| !parts.is_empty());
    }
    let mut body = match job.document_media_type.as_deref()? {
        "text/html" => split_profile(html, Profile::Document)
            .unwrap_or_else(|| plain(&job.search_text, &job.title)),
        "application/vnd.galaris.mindmap+json" => plain(&job.search_text, &job.title),
        _ => plain(html, &job.title),
    };
    let summary = match (
        job.summary_content.as_deref()?,
        job.document_summary_media_type.as_deref(),
    ) {
        ("", _) => Vec::new(),
        (value, Some("text/html")) => split(value)?,
        (value, _) => plain(value, &job.title),
    };
    body.extend(summary.into_iter().map(|part| Chunk {
        kind: Kind::Summary,
        text: part.text,
        ..Chunk::default()
    }));
    if body.is_empty() {
        body = plain(&job.search_text, &job.title);
    }
    Some(body)
}
