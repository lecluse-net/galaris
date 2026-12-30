use std::{collections::HashMap, sync::LazyLock};

use regex::Regex;
use uuid::Uuid;

use super::{
    super::decimal_digit,
    Child, Event, FragmentError, Node, Profile,
    attributes::{
        DOCUMENT_TAGS, REFERENCE_ATTRIBUTES, TAGS, inert_class,
        inert_tag_attributes, style,
    },
    parse_fragment,
};

// Display metadata must be resolved again under the reader's current grants.
fn project_link(node: &Node) -> Option<(&str, i32)> {
    if node.tag != "a" {
        return None;
    }
    let href = node.attributes.get("href")?;
    let number = href
        .strip_prefix("galaris://task/")
        .or_else(|| href.strip_prefix("galaris://project_task/"))
        .or_else(|| href.strip_prefix("galaris://project/"))?;
    let id = number.parse::<i32>().ok()?;
    (id > 0 && id.to_string() == number).then_some((href, id))
}

fn neutralize_project_links(node: &mut Node) {
    if let Some((_, id)) = project_link(node) {
        node.attributes.remove("title");
        node.attributes.remove("data-resource-card");
        node.children = vec![Child::Text(format!("#{id}"))];
    } else if node.tag == "blockquote"
        && node
            .attributes
            .get("class")
            .is_some_and(|classes| classes.split_whitespace().any(|c| c == "galaris-link-card"))
    {
        let reference = node
            .nodes()
            .find_map(project_link)
            .map(|(href, id)| (href.to_owned(), id));
        if let Some((href, id)) = reference {
            node.attributes.remove("title");
            node.attributes.remove("data-resource-card");
            let link = Node {
                tag: "a".into(),
                attributes: [("href".into(), href)].into(),
                children: vec![Child::Text(format!("#{id}"))],
            };
            node.children = vec![Child::Element(Node {
                tag: "p".into(),
                attributes: Default::default(),
                children: vec![Child::Element(link)],
            })];
        }
    }
}

const BLOCKS: &[&str] = &[
    "p",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "pre",
    "blockquote",
    "ul",
    "ol",
    "table",
    "figure",
    "hr",
    "img",
];
const STYLE_PROPERTIES: &[&str] = &[
    "text-align",
    "background-color",
    "color",
    "width",
    "height",
    "aspect-ratio",
    "border-color",
    "border-style",
    "border-width",
    "border",
    "border-collapse",
    "padding",
    "vertical-align",
    "float",
    "margin-left",
    "margin-right",
    "font-family",
    "font-size",
    "list-style-type",
];
static WHITESPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\s\x1c-\x1f]+").unwrap());

/// Canonical editorial normalization, preserving interactive Document source.
/// The caller still owns attachment identity, App references and rendering.
pub fn normalize_fragment(
    content: &str,
    profile: Profile,
) -> Result<String, FragmentError> {
    let mut parsed = parse_fragment(content, profile)?;
    parsed.0.visit_mut(neutralize_project_links);
    if profile == Profile::Document && parsed.0.nodes().any(interactive) {
        return Ok(parsed.serialize_source());
    }
    parsed.0.visit_mut(compact);
    group_root_inline(&mut parsed.0);
    let prefix = format!("https://galaris.invalid/{}/", Uuid::new_v4());
    let mut resource_links = HashMap::new();
    parsed
        .0
        .visit_mut(|node| protect_links(node, &prefix, &mut resource_links));
    let cleaned = sanitize(&parsed.serialize_source(), profile);
    let mut cleaned = parse_fragment(&cleaned, profile)?;
    cleaned
        .0
        .visit_mut(|node| restore_links(node, &resource_links));

    // See the same character stream as the Python post-sanitizer contract.
    let mut visible = String::new();
    visible_text(&cleaned.0, profile, &mut visible)?;
    let visible = visible.trim();
    if visible.is_empty()
        && !parsed.0.children.iter().any(|child| {
            matches!(child,
            Child::Element(node) if matches!(node.tag.as_str(), "hr" | "table" | "figure"))
        })
        && cleaned.image_references()?.is_empty()
    {
        Ok(String::new())
    } else {
        Ok(cleaned.serialize_source())
    }
}

fn interactive(node: &Node) -> bool {
    DOCUMENT_TAGS.contains(&node.tag.as_str())
        || node
            .attributes
            .keys()
            .any(|name| name == "id" || name.starts_with("on") || name.starts_with("data-dataset"))
        || node
            .attributes
            .get("class")
            .is_some_and(|value| !inert_class(&node.tag, value))
        || node
            .attributes
            .get("style")
            .is_some_and(|value| style(value).is_err())
}

fn compact(node: &mut Node) {
    if matches!(
        node.tag.as_str(),
        "" | "ul" | "ol" | "table" | "thead" | "tbody" | "tfoot" | "tr"
    ) {
        node.children
            .retain(|child| !matches!(child, Child::Text(text) if text.trim().is_empty()));
    }
}

fn group_root_inline(root: &mut Node) {
    let mut previous = Vec::new();
    let mut grouped = Vec::new();
    let paragraph = |children| {
        Child::Element(Node {
            tag: "p".to_owned(),
            children,
            attributes: Default::default(),
        })
    };
    for child in std::mem::take(&mut root.children) {
        if matches!(&child, Child::Element(node) if BLOCKS.contains(&node.tag.as_str())) {
            if !previous.is_empty() {
                grouped.push(paragraph(std::mem::take(&mut previous)));
            }
            grouped.push(child);
        } else {
            previous.push(child);
        }
    }
    if !previous.is_empty() {
        grouped.push(paragraph(previous));
    }
    root.children = grouped;
}

fn sanitize(content: &str, profile: Profile) -> String {
    let mut tags = TAGS
        .iter()
        .copied()
        .collect::<std::collections::HashSet<_>>();
    let mut generic = ["style", "class"]
        .into_iter()
        .collect::<std::collections::HashSet<_>>();
    let mut by_tag: HashMap<_, _> = TAGS
        .iter()
        .copied()
        .filter_map(|tag| {
            let attrs = inert_tag_attributes(tag);
            (!attrs.is_empty()).then(|| (tag, attrs.iter().copied().collect()))
        })
        .collect();
    let clean_content_tags = if profile == Profile::Document {
        tags.insert("script");
        generic.extend(REFERENCE_ATTRIBUTES);
        by_tag.insert("figure", ["data-galaris-chart"].into_iter().collect());
        by_tag.insert(
            "script",
            ["src", "type", "async", "defer"].into_iter().collect(),
        );
        [].into_iter().collect()
    } else {
        tags.remove("img");
        ["script", "style"].into_iter().collect()
    };
    ammonia::Builder::default()
        .tags(tags)
        .tag_attributes(by_tag)
        .generic_attributes(generic)
        .clean_content_tags(clean_content_tags)
        .url_schemes(
            ["https", "http", "mailto", "document"]
                .into_iter()
                .collect(),
        )
        .link_rel(None)
        .strip_comments(true)
        .filter_style_properties(STYLE_PROPERTIES.iter().copied().collect())
        .clean(content)
        .to_string()
}

fn protect_links(node: &mut Node, prefix: &str, links: &mut HashMap<String, String>) {
    if node.tag == "a"
        && let Some(href) = node.attributes.get_mut("href")
        && !href.is_empty()
        && !href.split_once(':').is_some_and(|(scheme, _)| {
            ["http", "https", "mailto"]
                .iter()
                .any(|value| scheme.eq_ignore_ascii_case(value))
        })
    {
        let placeholder = format!("{prefix}{}", links.len());
        links.insert(placeholder.clone(), std::mem::replace(href, placeholder));
    }
}

fn restore_links(node: &mut Node, links: &HashMap<String, String>) {
    if node.tag == "a"
        && let Some(href) = node.attributes.get_mut("href")
        && let Some(original) = links.get(href)
    {
        href.clone_from(original);
    }
}

pub(super) fn extract_visible_text(node: &Node) -> Result<String, FragmentError> {
    let mut text = String::new();
    visible_text(node, Profile::Document, &mut text)?;
    Ok(text.trim().to_owned())
}

fn visible_text(
    node: &Node,
    profile: Profile,
    out: &mut String,
) -> Result<(), FragmentError> {
    struct Frame {
        pre: bool,
        start: usize,
        next: Option<i64>,
        numbered: bool,
        hidden: bool,
    }

    use std::fmt::Write as _;
    let mut frames = Vec::<Frame>::new();
    for event in node.events() {
        match event {
            Event::Start(node) => {
                let tag = node.tag.as_str();
                let parent = frames.last_mut();
                let hidden =
                    parent.as_ref().is_some_and(|p| p.hidden) || matches!(tag, "script" | "style");
                let pre = tag == "pre" || parent.as_ref().is_some_and(|p| p.pre);
                let mut numbered = false;
                if let Some(number) = parent.and_then(|p| p.next.as_mut()) {
                    if !hidden {
                        let _ = write!(out, "{number}. ");
                    }
                    *number = number.saturating_add(1);
                    numbered = true;
                }
                let next = if tag == "ol" && !hidden {
                    Some(ordinal(
                        node.attributes.get("start").map_or("1", String::as_str),
                        profile,
                    )?)
                } else {
                    None
                };
                frames.push(Frame {
                    pre,
                    start: out.len(),
                    next,
                    numbered,
                    hidden,
                });
                if !hidden {
                    match tag {
                        "img" => {
                            if let Some(alt) = node.attributes.get("alt") {
                                out.push_str(alt);
                            }
                        }
                        "br" => out.push('\n'),
                        _ => {}
                    }
                }
            }
            Event::Text(text, _) => {
                let frame = frames.last().expect("text inside a fragment");
                if !frame.hidden && frame.next.is_none() {
                    if frame.pre {
                        out.push_str(text);
                    } else {
                        out.push_str(&WHITESPACE.replace_all(text, " "));
                    }
                }
            }
            Event::End(node) => {
                let frame = frames.pop().expect("balanced fragment traversal");
                if frame.hidden {
                    continue;
                }
                let start = frame.start;
                match node.tag.as_str() {
                    "li" => {
                        let row = out[start..].trim().to_owned();
                        out.truncate(start);
                        if !frame.numbered {
                            out.push_str("• ");
                        }
                        out.push_str(&row);
                        out.push('\n');
                    }
                    "td" | "th" => out.push('\t'),
                    "p" | "pre" | "blockquote" | "figure" | "figcaption" | "caption" | "tr"
                    | "ul" | "hr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => out.push('\n'),
                    _ => {}
                }
                if frame.numbered && node.tag != "li" && out[start..].starts_with("• ") {
                    out.replace_range(start..start + "• ".len(), "");
                }
            }
        }
    }
    Ok(())
}

fn ordinal(value: &str, profile: Profile) -> Result<i64, FragmentError> {
    let trimmed = value.trim();
    let digits = trimmed.strip_prefix(['+', '-']).unwrap_or(trimmed);
    let mut result = 0i64;
    let mut previous_digit = false;
    for ch in digits.chars() {
        if ch == '_' && previous_digit {
            previous_digit = false;
            continue;
        }
        let Some(digit) = decimal_digit(ch) else {
            previous_digit = false;
            break;
        };
        previous_digit = true;
        result = result.saturating_mul(10).saturating_add(i64::from(digit));
    }
    if !previous_digit || digits.is_empty() {
        return Err(FragmentError::new(format!(
            "invalid literal for int() with base 10: '{value}'"
        )));
    }
    // RichText numbers were already bounded in lexical validation. Document
    // numbers can be larger: source remains untouched, and the number is only
    // a convenience when projecting the searchable text.
    let _ = profile;
    Ok(if trimmed.starts_with('-') {
        -result
    } else {
        result
    })
}
