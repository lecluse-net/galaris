use std::{collections::HashMap, sync::LazyLock};

use regex::Regex;
use uuid::Uuid;

use super::{
    Child, FragmentError, Node, Profile,
    attributes::{
        DOCUMENT_TAGS, REFERENCE_ATTRIBUTES, TAGS, decimal_digit, inert_class,
        inert_tag_attributes, style,
    },
    parse_fragment,
};

const MAX_TEXT_CHARS: usize = 500_000;
// Display metadata must be resolved again under the reader's current grants.
fn neutralize_project_links(node: &mut Node) -> Option<String> {
    if node.tag == "a" {
        let href = node.attributes.get("href")?;
        let number = href.strip_prefix("galaris://task/")
            .or_else(|| href.strip_prefix("galaris://project_task/"))
            .or_else(|| href.strip_prefix("galaris://project/"))?;
        let id = number.parse::<i32>().ok()?;
        if id <= 0 || id.to_string() != number {
            return None;
        }
        let href = href.clone();
        node.attributes.remove("title");
        node.attributes.remove("data-resource-card");
        node.children = vec![Child::Text(format!("#{id}"))];
        return Some(href);
    }
    let mut reference = None;
    for child in &mut node.children {
        if let Child::Element(child) = child {
            let item = neutralize_project_links(child);
            reference = reference.or(item);
        }
    }
    if node.tag == "blockquote"
        && node
            .attributes
            .get("class")
            .is_some_and(|classes| classes.split_whitespace().any(|c| c == "galaris-link-card"))
        && let Some(href) = &reference
    {
        node.attributes.remove("title");
        node.attributes.remove("data-resource-card");
        let mut link = Node {
            tag: "a".into(),
            ..Default::default()
        };
        link.attributes.insert("href".into(), href.clone());
        link.children.push(Child::Text(format!(
            "#{}",
            href.rsplit('/').next().unwrap()
        )));
        node.children = vec![Child::Element(Node {
            tag: "p".into(),
            children: vec![Child::Element(link)],
            ..Default::default()
        })];
    }
    reference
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
pub(crate) fn normalize_fragment(
    content: &str,
    profile: Profile,
    limit_length: bool,
) -> Result<String, FragmentError> {
    let mut parsed = parse_fragment(content, profile, limit_length)?;
    neutralize_project_links(&mut parsed.0);
    if profile == Profile::Document && interactive(&parsed.0) {
        return Ok(parsed.serialize_source());
    }
    compact(&mut parsed.0);
    group_root_inline(&mut parsed.0);
    let prefix = format!("https://galaris.invalid/{}/", Uuid::new_v4());
    let mut resource_links = HashMap::new();
    protect_links(&mut parsed.0, &prefix, &mut resource_links);
    let cleaned = sanitize(&parsed.serialize_source(), profile);
    let mut cleaned = parse_fragment(&cleaned, profile, limit_length)?;
    restore_links(&mut cleaned.0, &resource_links);

    // See the same character stream as the Python post-sanitizer contract.
    let mut visible = String::new();
    visible_text(&cleaned.0, false, profile, &mut visible)?;
    let visible = visible.trim();
    if limit_length && profile == Profile::RichText && visible.chars().count() > MAX_TEXT_CHARS {
        return Err(FragmentError::new(
            "Visible text exceeds its character limit.",
        ));
    }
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
        || node
            .children
            .iter()
            .any(|child| matches!(child, Child::Element(node) if interactive(node)))
}

fn compact(node: &mut Node) {
    if matches!(
        node.tag.as_str(),
        "" | "ul" | "ol" | "table" | "thead" | "tbody" | "tfoot" | "tr"
    ) {
        node.children
            .retain(|child| !matches!(child, Child::Text(text) if text.trim().is_empty()));
    }
    each_child_mut(node, compact);
}

fn group_root_inline(root: &mut Node) {
    let mut previous = Vec::new();
    let mut grouped = Vec::new();
    let paragraph = |children| {
        Child::Element(Node {
            tag: "p".to_owned(),
            children,
            ..Node::default()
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

fn each_child_mut(node: &mut Node, mut action: impl FnMut(&mut Node)) {
    for child in &mut node.children {
        if let Child::Element(child) = child {
            action(child);
        }
    }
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
    each_child_mut(node, |child| protect_links(child, prefix, links));
}

fn restore_links(node: &mut Node, links: &HashMap<String, String>) {
    if node.tag == "a"
        && let Some(href) = node.attributes.get_mut("href")
        && let Some(original) = links.get(href)
    {
        href.clone_from(original);
    }
    each_child_mut(node, |child| restore_links(child, links));
}

pub(super) fn extract_visible_text(node: &Node) -> Result<String, FragmentError> {
    let mut text = String::new();
    visible_text(node, false, Profile::Document, &mut text)?;
    Ok(text.trim().to_owned())
}

fn visible_text(
    node: &Node,
    pre: bool,
    profile: Profile,
    out: &mut String,
) -> Result<(), FragmentError> {
    let pre = pre || node.tag == "pre";
    match node.tag.as_str() {
        "script" | "style" => return Ok(()),
        "img" => {
            if let Some(alt) = node.attributes.get("alt") {
                out.push_str(alt);
            }
            return Ok(());
        }
        "br" => {
            out.push('\n');
            return Ok(());
        }
        "ol" => {
            let start = node.attributes.get("start").map_or("1", String::as_str);
            let number = ordinal(start, profile)?;
            for (index, child) in node
                .children
                .iter()
                .filter_map(|child| {
                    if let Child::Element(child) = child {
                        Some(child)
                    } else {
                        None
                    }
                })
                .enumerate()
            {
                let mut row = String::new();
                visible_text(child, pre, profile, &mut row)?;
                use std::fmt::Write as _;
                let _ = write!(
                    out,
                    "{}. {}",
                    number.saturating_add(index as i64),
                    row.strip_prefix("• ").unwrap_or(&row)
                );
            }
            return Ok(());
        }
        _ => {}
    }
    let start = out.len();
    for child in &node.children {
        match child {
            Child::Element(child) => visible_text(child, pre, profile, out)?,
            Child::Text(text) if pre => out.push_str(text),
            Child::Text(text) => out.push_str(&WHITESPACE.replace_all(text, " ")),
        }
    }
    match node.tag.as_str() {
        "li" => {
            let row = out[start..].trim().to_owned();
            out.truncate(start);
            out.push_str("• ");
            out.push_str(&row);
            out.push('\n');
        }
        "td" | "th" => out.push('\t'),
        "p" | "pre" | "blockquote" | "figure" | "figcaption" | "caption" | "tr" | "ul" | "hr"
        | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => out.push('\n'),
        _ => {}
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
