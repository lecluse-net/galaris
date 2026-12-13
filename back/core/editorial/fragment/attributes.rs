use std::{collections::BTreeMap, sync::LazyLock};

use regex::Regex;
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

use super::{
    Child, FragmentError, Node, Profile,
    links::{attachment_reference, valid_link, valid_script_source},
    parse_fragment,
};

pub(super) const TAGS: &[&str] = &[
    "p",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "strong",
    "em",
    "u",
    "s",
    "blockquote",
    "ul",
    "ol",
    "li",
    "hr",
    "a",
    "table",
    "thead",
    "tbody",
    "tfoot",
    "tr",
    "th",
    "td",
    "pre",
    "code",
    "br",
    "mark",
    "span",
    "img",
    "figure",
    "figcaption",
    "caption",
    "colgroup",
    "col",
    "sub",
    "sup",
];
pub(super) const DOCUMENT_TAGS: &[&str] = &[
    "script",
    "style",
    "div",
    "section",
    "article",
    "main",
    "header",
    "footer",
    "nav",
    "aside",
    "form",
    "label",
    "input",
    "button",
    "select",
    "option",
    "optgroup",
    "textarea",
    "fieldset",
    "legend",
    "output",
    "progress",
    "meter",
    "datalist",
    "details",
    "summary",
    "canvas",
    "svg",
    "g",
    "path",
    "rect",
    "circle",
    "ellipse",
    "line",
    "polyline",
    "polygon",
    "text",
    "tspan",
    "defs",
    "lineargradient",
    "radialgradient",
    "stop",
    "clippath",
    "mask",
    "use",
    "symbol",
    "title",
    "desc",
    "audio",
    "video",
    "source",
    "wbr",
];
pub(super) const REFERENCE_ATTRIBUTES: &[&str] = &[
    "data-resource-mode",
    "data-resource-border",
    "data-resource-shadow",
    "data-resource-size",
    "data-resource-image",
    "data-resource-card",
];
const EDITORIAL_CLASSES: &[&str] = &[
    "galaris-checklist",
    "image",
    "image-inline",
    "image_resized",
    "table",
    "table_resized",
    "image-style-side",
    "image-style-align-left",
    "image-style-align-center",
    "image-style-align-right",
    "image-style-block-align-left",
    "image-style-block-align-right",
    "marker-yellow",
    "marker-green",
    "marker-pink",
    "marker-blue",
    "pen-red",
    "pen-green",
    "galaris-link-card",
    "galaris-web-card",
    "galaris-media-audio",
    "galaris-media-video",
    "galaris-media-pdf",
    "galaris-process-diagram",
    "galaris-agent-card",
    "galaris-contact-card",
    "galaris-table-blue",
    "galaris-table-iris",
    "galaris-table-green",
    "galaris-table-orange",
    "galaris-table-salmon",
    "galaris-table-gray",
    "galaris-table-contrast",
    "galaris-table-striped",
    "galaris-table-minimal",
    "galaris-callout",
    "galaris-callout-info",
    "galaris-callout-warning",
    "galaris-callout-question",
    "galaris-callout-error",
    "galaris-callout-stop",
    "galaris-callout-forbidden",
    "galaris-callout-search",
];
const UNSUPPORTED_LINK: &str = "Invalid link reference. Use an HTTP(S) or mailto link, or the exact canonical resource URI returned by File Sharing. Resource links are opened inside Galaris with the reader's current permissions.";
const BORDER_STYLES: &[&str] = &[
    "none", "solid", "dashed", "dotted", "double", "groove", "ridge", "inset", "outset",
];

static HTML_ATTRIBUTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[a-z_][a-z0-9_.:-]*\z").unwrap());
static LANGUAGE_CLASS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\Alanguage-[a-zA-Z0-9_+-]{1,40}\z").unwrap());
static REFERENCE_BORDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A#[a-fA-F0-9]{6}\z").unwrap());
static REFERENCE_SIZE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A([1-9][0-9]{0,3})x([1-9][0-9]{0,3})\z").unwrap());
static NESTED_REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bdata-resource-(?:mode|border|shadow|size|image|card)\s*=").unwrap()
});
static STYLE_COLOR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A(?:#[0-9a-f]{3}(?:[0-9a-f]{3})?|(?:rgb|hsl)a?\([0-9.,% /]{1,65}\))\z").unwrap()
});
static STYLE_LENGTH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A(\d+(?:\.\d+)?)(px|pt|em|rem|%)?\z").unwrap());
static STYLE_BORDER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A(\d+(?:\.\d+)?px) (solid|dashed|dotted|double|groove|ridge|inset|outset) (.+)\z")
        .unwrap()
});
static STYLE_RATIO: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[0-9.]{1,8}\s*/\s*[0-9.]{1,8}\z").unwrap());

pub(super) fn attributes(
    tag: &str,
    raw: Vec<(String, String)>,
    profile: Profile,
) -> Result<BTreeMap<String, String>, FragmentError> {
    let mut result = BTreeMap::new();
    let source_field = |field: &str| {
        raw.iter()
            .rev()
            .find(|(key, _)| key == field)
            .map_or("", |(_, val)| val.as_str())
    };
    for (key, value) in &raw {
        if REFERENCE_ATTRIBUTES.contains(&key.as_str()) {
            if profile != Profile::Document
                || result.contains_key(key)
                || !valid_reference_attribute(
                    tag,
                    source_field("class"),
                    source_field("href"),
                    key,
                    value,
                )?
            {
                return Err(FragmentError::new(
                    "Invalid document reference presentation.",
                ));
            }
            result.insert(key.clone(), value.clone());
            continue;
        }
        if key == "data-math"
            && !matches!((tag, value.as_str()), ("span", "inline") | ("p", "block"))
        {
            return Err(FragmentError::new("Unsupported equation format."));
        }
        if profile == Profile::Document && tag != "img" {
            if result.contains_key(key) || !HTML_ATTRIBUTE.is_match(key) {
                return Err(FragmentError::new("Invalid or duplicate HTML attribute."));
            }
            match key.as_str() {
                "data-html-page" => {
                    return Err(FragmentError::new(
                        "Archived page markers cannot be written.",
                    ));
                }
                "data-checked" if tag != "li" || !matches!(value.as_str(), "true" | "false") => {
                    return Err(FragmentError::new("Unsupported checklist state."));
                }
                "data-code-lines" | "data-code-nowrap" if tag != "code" || value != "true" => {
                    return Err(FragmentError::new("Unsupported code display option."));
                }
                "href" if !value.starts_with('#') && !valid_link(value) => {
                    return Err(FragmentError::new(UNSUPPORTED_LINK));
                }
                "src" if tag == "script" && !valid_script_source(value) => {
                    return Err(FragmentError::new(
                        "Scripts must use an approved HTTPS library CDN.",
                    ));
                }
                _ => {}
            }
            result.insert(key.clone(), value.clone());
        } else {
            if result.contains_key(key) || !allowed_editorial_attribute(tag, key) {
                return Err(FragmentError::new(format!(
                    "Attribute '{}' is not allowed.",
                    key
                )));
            }
            result.insert(key.clone(), strict_attribute(tag, key, value)?);
        }
    }
    if tag == "a"
        && result
            .get("target")
            .is_some_and(|target| target == "_blank")
    {
        result.insert("rel".to_owned(), "noopener noreferrer".to_owned());
    }
    if tag == "img" && !result.contains_key("src") {
        return Err(FragmentError::new(
            "An image requires an attachment reference.",
        ));
    }
    Ok(result)
}

fn allowed_editorial_attribute(tag: &str, key: &str) -> bool {
    matches!(key, "style" | "class") || inert_tag_attributes(tag).contains(&key)
}

pub(super) fn inert_tag_attributes(tag: &str) -> &'static [&'static str] {
    match tag {
        "a" => &["href", "title", "rel", "target"],
        "ol" => &["start", "reversed"],
        "li" => &["value", "data-checked"],
        "th" | "td" => &["colspan", "rowspan", "colwidth"],
        "code" => &["data-code-lines", "data-code-nowrap"],
        "img" => &["src", "alt", "title", "width", "height"],
        "mark" => &["data-color"],
        "span" | "p" => &["data-math"],
        _ => &[],
    }
}

fn strict_attribute(tag: &str, key: &str, value: &str) -> Result<String, FragmentError> {
    let problem = match key {
        "style" => return style(value),
        "href" if !valid_link(value) => UNSUPPORTED_LINK,
        "src" if attachment_reference(value).is_none() => {
            "An image must reference a document attachment."
        }
        "width" | "height" | "colspan" | "rowspan" | "start" | "value" => {
            let maximum = if tag == "img" { 16000 } else { 1000 };
            if !decimal(value).is_some_and(|number| (1..=maximum).contains(&number)) {
                return Err(FragmentError::new(format!("Invalid {key}.")));
            }
            return Ok(value.to_owned());
        }
        "data-code-lines" | "data-code-nowrap" if value != "true" => {
            "Unsupported code display option."
        }
        "data-checked" if !matches!(value, "true" | "false") => "Unsupported checklist state.",
        "colwidth"
            if !value
                .split(',')
                .all(|width| decimal(width).is_some_and(|width| width <= 1600)) =>
        {
            "Invalid column widths."
        }
        "class" if !editorial_class(tag, value) => "Unsupported editorial class.",
        "data-color" if !["#fff59d", "#a5d6a7", "#90caf9", "#f48fb1"].contains(&value) => {
            "Unsupported highlight color."
        }
        "target" if !matches!(value, "_blank" | "_self") => "Unsupported link target.",
        "rel" => return Ok("noopener noreferrer".to_owned()),
        _ => return Ok(value.to_owned()),
    };
    Err(FragmentError::new(problem))
}

fn has_class(classes: &str, class: &str) -> bool {
    classes.split_whitespace().any(|entry| entry == class)
}

fn editorial_class(tag: &str, value: &str) -> bool {
    value.split_whitespace().next().is_some() && inert_class(tag, value)
}

pub(super) fn inert_class(tag: &str, value: &str) -> bool {
    (tag == "code" && LANGUAGE_CLASS.is_match(value))
        || value
            .split_whitespace()
            .all(|class| EDITORIAL_CLASSES.contains(&class))
}

fn valid_reference_attribute(
    tag: &str,
    class: &str,
    href: &str,
    key: &str,
    value: &str,
) -> Result<bool, FragmentError> {
    let link = tag == "a" && !href.is_empty();
    let image = tag == "img"
        || tag == "figure" && has_class(class, "image")
        || tag == "span" && has_class(class, "image-inline");
    let block = tag == "blockquote" && has_class(class, "galaris-link-card");
    if !link && !image && !block {
        return Ok(false);
    }
    match key {
        "data-resource-mode" => {
            return Ok(if link {
                value == "link"
            } else if image {
                value == "embed"
            } else {
                matches!(value, "card" | "embed")
            });
        }
        "data-resource-border" => return Ok(REFERENCE_BORDER.is_match(value)),
        "data-resource-shadow" => return Ok(value == "true"),
        "data-resource-size" => {
            return Ok((link || block)
                && REFERENCE_SIZE.captures(value).is_some_and(|size| {
                    [&size[1], &size[2]]
                        .iter()
                        .all(|value| value.parse::<u32>().is_ok_and(|value| value <= 4096))
                }));
        }
        _ => {}
    }
    if value.chars().count() > 32_768 || NESTED_REFERENCE.is_match(value) {
        return Ok(false);
    }
    let parsed = match parse_fragment(value, Profile::Document, true) {
        Ok(fragment) => fragment,
        Err(cause) if cause.0 == "HTML contains an unclosed element." => return Ok(false),
        Err(cause) => return Err(cause),
    };
    let [Child::Element(child)] = &parsed.0.children[..] else {
        return Ok(false);
    };
    if !inert_tree(child) {
        return Ok(false);
    }
    let class = child.attributes.get("class").map_or("", String::as_str);
    Ok(if key == "data-resource-card" {
        child.tag == "blockquote" && has_class(class, "galaris-link-card")
    } else {
        child.tag == "img"
            || child.tag == "figure" && has_class(class, "image")
            || child.tag == "span" && has_class(class, "image-inline")
    })
}

fn inert_tree(node: &Node) -> bool {
    TAGS.contains(&node.tag.as_str())
        && !node
            .attributes
            .keys()
            .any(|name| name == "id" || name.starts_with("on") || name.starts_with("data-dataset"))
        && node.children.iter().all(|child| match child {
            Child::Element(child) => inert_tree(child),
            Child::Text(_) => true,
        })
}

fn decimal(value: &str) -> Option<u32> {
    if value.is_empty() {
        return None;
    }
    value.chars().try_fold(0u32, |number, ch| {
        Some(number.saturating_mul(10).saturating_add(decimal_digit(ch)?))
    })
}

pub(super) fn decimal_digit(ch: char) -> Option<u32> {
    if let Some(value) = ch.to_digit(10) {
        return Some(value);
    }
    if ch.general_category() != GeneralCategory::DecimalNumber {
        return None;
    }
    let end = u32::from(ch);
    let mut start = end;
    while char::from_u32(start - 1)
        .is_some_and(|ch| ch.general_category() == GeneralCategory::DecimalNumber)
    {
        start -= 1;
    }
    Some((end - start) % 10)
}

fn color(value: &str) -> bool {
    STYLE_COLOR.is_match(value)
        || [
            "black",
            "white",
            "red",
            "green",
            "blue",
            "yellow",
            "orange",
            "purple",
            "gray",
            "grey",
            "silver",
            "maroon",
            "navy",
            "teal",
            "lime",
            "aqua",
            "fuchsia",
            "transparent",
            "currentcolor",
        ]
        .contains(&value)
}

fn length(value: &str, max: f64) -> bool {
    STYLE_LENGTH.captures(value).is_some_and(|parts| {
        let digits: String = parts[1]
            .chars()
            .filter_map(|ch| {
                if ch == '.' {
                    Some(ch)
                } else {
                    decimal_digit(ch).map(|digit| char::from(b'0' + digit as u8))
                }
            })
            .collect();
        digits.parse::<f64>().is_ok_and(|value| {
            value
                <= if parts.get(2).is_some_and(|unit| unit.as_str() == "%") {
                    100.0
                } else {
                    max
                }
        })
    })
}

pub(super) fn style(value: &str) -> Result<String, FragmentError> {
    let mut rules = BTreeMap::new();
    for source in value
        .split(';')
        .map(str::trim)
        .filter(|source| !source.is_empty())
    {
        let Some((key, raw)) = source.split_once(':') else {
            return Err(FragmentError::new("Unsupported editorial style."));
        };
        let key = key.trim().to_ascii_lowercase();
        let raw = raw.trim().to_ascii_lowercase();
        let val = raw.as_str();
        let allowed = match key.as_str() {
            "text-align" => matches!(val, "left" | "center" | "right" | "justify"),
            "color" | "background-color" | "border-color" => val == "inherit" || color(val),
            "width" | "height" => length(val, 1600.0),
            "padding" | "border-width" | "font-size" => length(val, 100.0),
            "margin-left" | "margin-right" => val == "auto" || length(val, 320.0),
            "border-style" => BORDER_STYLES.contains(&val),
            "border-collapse" => matches!(val, "collapse" | "separate"),
            "border" => {
                val == "none"
                    || STYLE_BORDER
                        .captures(val)
                        .is_some_and(|parts| length(&parts[1], 100.0) && color(&parts[3]))
            }
            "vertical-align" => matches!(val, "top" | "middle" | "bottom" | "baseline"),
            "float" => matches!(val, "left" | "right" | "none"),
            "aspect-ratio" => STYLE_RATIO.is_match(val),
            "font-family" => val.split(',').all(|font| {
                [
                    "arial",
                    "helvetica",
                    "sans-serif",
                    "georgia",
                    "serif",
                    "times new roman",
                    "courier new",
                    "courier",
                    "monospace",
                    "verdana",
                    "tahoma",
                    "trebuchet ms",
                ]
                .contains(&font.trim_matches([' ', '\'', '"']))
            }),
            "list-style-type" => [
                "disc",
                "circle",
                "square",
                "decimal",
                "decimal-leading-zero",
                "lower-roman",
                "upper-roman",
                "lower-latin",
                "upper-latin",
                "lower-alpha",
                "upper-alpha",
            ]
            .contains(&val),
            _ => false,
        };
        if !allowed {
            return Err(FragmentError::new("Unsupported editorial style."));
        }
        rules.insert(key, raw);
    }
    Ok(rules
        .iter()
        .map(|(key, raw)| format!("{key}: {raw}"))
        .collect::<Vec<_>>()
        .join("; "))
}
