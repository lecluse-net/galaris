//! Inert editorial HTML for the Agent editor. Do not copy unvalidated syntax.

use axum::http::{HeaderMap, StatusCode};
use scraper::{ElementRef, Html, Node};
use serde_json::Value;

use super::invalid_body;
use crate::core::http::{ApiError, localized};

pub(in crate::app::agent) fn check_contract(
    value: &Value,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    let fields = value.as_object().ok_or_else(|| invalid_body(headers))?;
    if ["group_id", "yolo", "authorization_version"]
        .iter()
        .any(|key| fields.contains_key(*key))
    {
        return Err(invalid_body(headers));
    }
    if [
        "personality",
        "job_description",
        "objective",
        "description",
        "tracking_content",
        "payload",
        "content",
    ]
    .iter()
    .any(|key| fields.contains_key(*key))
        && headers
            .get("x-editorial-profile-version")
            .is_none_or(|version| version != "1")
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            localized(
                headers,
                [
                    "Editorial HTML profile 1 is required. Reload the application and preserve your draft before retrying.",
                    "Le profil HTML éditorial 1 est requis. Rechargez l’application en conservant votre brouillon.",
                    "需要编辑 HTML 配置版本 1。保存草稿后重新加载应用再试。",
                ],
            ),
        ));
    }
    Ok(())
}

pub(in crate::app::agent) fn normalize(
    value: Option<String>,
    headers: &HeaderMap,
) -> Result<Option<String>, ApiError> {
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    html(&value).map(Some).ok_or_else(|| {
        ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, localized(headers, [
            "The agent contains unsupported editorial HTML. Keep the draft and correct the markup.",
            "L’agent contient du HTML éditorial non pris en charge. Conservez le brouillon et corrigez le balisage.",
            "智能体内容包含不受支持的编辑 HTML。请保留草稿并修正标记。",
        ]))
    })
}

fn html(value: &str) -> Option<String> {
    if value.contains('\0') || value.len() > 2_000_000 {
        return None;
    }
    let fragment = Html::parse_fragment(value);
    let mut budget = Budget::default();
    let mut output = String::new();
    let mut inline = String::new();
    for node in fragment.root_element().children() {
        match node.value() {
            Node::Element(_) => {
                let element = ElementRef::wrap(node)?;
                let tag = element.value().name();
                if matches!(
                    tag,
                    "p" | "h1"
                        | "h2"
                        | "h3"
                        | "h4"
                        | "h5"
                        | "h6"
                        | "pre"
                        | "blockquote"
                        | "ul"
                        | "ol"
                        | "hr"
                        | "table"
                        | "figure"
                ) {
                    wrap_inline(&mut output, &mut inline);
                    render(element, &mut output, &mut budget, 1)?;
                } else {
                    render(element, &mut inline, &mut budget, 1)?;
                }
            }
            Node::Text(text) if !text.text.trim().is_empty() || !inline.is_empty() => {
                budget.text(&text.text)?;
                escape(&text.text, &mut inline, false);
            }
            Node::Text(_) | Node::Comment(_) => {}
            _ => return None,
        }
    }
    wrap_inline(&mut output, &mut inline);
    Some(if budget.visible {
        output
    } else {
        String::new()
    })
}

fn wrap_inline(output: &mut String, inline: &mut String) {
    if !inline.is_empty() {
        output.push_str("<p>");
        output.push_str(inline);
        output.push_str("</p>");
        inline.clear();
    }
}

#[derive(Default)]
struct Budget {
    nodes: usize,
    text: usize,
    visible: bool,
}

impl Budget {
    fn node(&mut self) -> Option<()> {
        self.nodes += 1;
        (self.nodes <= 50_000).then_some(())
    }

    fn text(&mut self, text: &str) -> Option<()> {
        self.node()?;
        self.text += text.chars().count();
        self.visible |= !text.trim().is_empty();
        (self.text <= 500_000).then_some(())
    }
}

fn render(
    element: ElementRef<'_>,
    output: &mut String,
    budget: &mut Budget,
    depth: u8,
) -> Option<()> {
    budget.node()?;
    if depth > 64 {
        return None;
    }
    let tag = element.value().name();
    if !matches!(
        tag,
        "p" | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "strong"
            | "em"
            | "u"
            | "s"
            | "blockquote"
            | "ul"
            | "ol"
            | "li"
            | "hr"
            | "a"
            | "table"
            | "thead"
            | "tbody"
            | "tfoot"
            | "tr"
            | "th"
            | "td"
            | "pre"
            | "code"
            | "br"
            | "mark"
            | "span"
            | "figure"
            | "figcaption"
            | "caption"
            | "colgroup"
            | "col"
            | "sub"
            | "sup"
    ) {
        return None;
    }
    budget.visible |= matches!(tag, "hr" | "table" | "figure");
    output.push('<');
    output.push_str(tag);
    let mut attributes: Vec<_> = element.value().attrs().collect();
    attributes.sort_unstable_by_key(|(name, _)| *name);
    for (name, value) in attributes {
        if !allowed_attribute(tag, name, value) {
            return None;
        }
        if tag == "a" && name == "rel" {
            continue;
        }
        output.push(' ');
        output.push_str(name);
        output.push_str("=\"");
        escape(value, output, true);
        output.push('"');
    }
    // Do not preserve an arbitrary target/rel on user links.
    if tag == "a" && element.attr("href").is_some() {
        output.push_str(" rel=\"noopener noreferrer\"");
    }
    output.push('>');
    if matches!(tag, "br" | "hr" | "col") {
        return Some(());
    }
    for node in element.children() {
        match node.value() {
            Node::Element(_) => render(ElementRef::wrap(node)?, output, budget, depth + 1)?,
            Node::Text(text) => {
                if text.text.trim().is_empty()
                    && matches!(
                        tag,
                        "ul" | "ol" | "table" | "thead" | "tbody" | "tfoot" | "tr"
                    )
                {
                    continue;
                }
                budget.text(&text.text)?;
                escape(&text.text, output, false);
            }
            Node::Comment(_) => {}
            _ => return None,
        }
    }
    output.push_str("</");
    output.push_str(tag);
    output.push('>');
    Some(())
}

fn allowed_attribute(tag: &str, name: &str, value: &str) -> bool {
    match (tag, name) {
        ("a", "href") => safe_link(value),
        ("a", "title") => true,
        ("a", "target") => matches!(value, "_blank" | "_self"),
        ("a", "rel") => value
            .split_ascii_whitespace()
            .all(|word| matches!(word, "noopener" | "noreferrer" | "nofollow")),
        ("ol", "start") | ("li", "value") => value.parse::<i32>().is_ok(),
        ("ol", "reversed") => value.is_empty() || value == "reversed",
        ("li", "data-checked") => matches!(value, "true" | "false"),
        ("th" | "td", "colspan" | "rowspan") => value.parse::<u16>().is_ok_and(|n| n > 0),
        ("code", "class") => value.strip_prefix("language-").is_some_and(|language| {
            !language.is_empty()
                && language.len() <= 40
                && language
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'+' | b'-'))
        }),
        ("mark", "data-color") => matches!(value, "#fff59d" | "#a5d6a7" | "#90caf9" | "#f48fb1"),
        _ => false,
    }
}

fn safe_link(value: &str) -> bool {
    if value.chars().any(|c| c <= ' ' || c == '\\') {
        return false;
    }
    let Ok(url) = url::Url::parse(value) else {
        return false;
    };
    match url.scheme() {
        "https" | "http" => {
            url.host().is_some() && url.username().is_empty() && url.password().is_none()
        }
        "mailto" => url.host().is_none() && !url.path().is_empty(),
        _ => false,
    }
}

fn escape(value: &str, output: &mut String, attribute: bool) {
    for character in value.chars() {
        match character {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' if attribute => output.push_str("&quot;"),
            _ => output.push(character),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_inert_editorial_without_copying_executable_markup() {
        let source = "<p>A &amp; B <strong>style</strong></p><ol start=\"3\"><li>Next</li></ol><a href=\"https://example.invalid/a?x=3&amp;y=4\">Reference</a>";
        let normalized = html(source).unwrap();
        assert_eq!(
            normalized,
            "<p>A &amp; B <strong>style</strong></p><ol start=\"3\"><li>Next</li></ol><p><a href=\"https://example.invalid/a?x=3&amp;y=4\" rel=\"noopener noreferrer\">Reference</a></p>"
        );
        assert_eq!(html(&normalized), Some(normalized));
        assert_eq!(html("<p>&nbsp;<br></p>"), Some(String::new()));
        for invalid in [
            "<a href=\"j&#97;vascript:demo\">No</a>",
            "<p onclick=\"demo\">No</p>",
            "<p><script>demo</script></p>",
            "<img src=\"https://example.invalid/pixel\">",
            "<p style=\"background:url(example)\">No</p>",
        ] {
            assert_eq!(html(invalid), None);
        }
    }
}
