//! Project stored document sources without executing or resolving document content.

use std::collections::BTreeMap;

use scraper::{ElementRef, Html, Node};
use serde_json::value::RawValue;

const INVALID_DATA: &str = "The Data Document summary source is not valid JSON";

pub(super) fn editorial_text(source: &str) -> Result<String, &'static str> {
    let fragment = Html::parse_fragment(source);
    let mut output = String::new();
    write_element(fragment.root_element(), &mut output, false, 0)?;
    Ok(output.trim_matches(editorial_space).into())
}

fn write_element(element: ElementRef<'_>, output: &mut String, pre: bool, depth: usize) -> Result<(), &'static str> {
    // The editorial codec rejects deeply nested saved HTML. Reject legacy
    // fragments over that bound rather than summarizing an incomplete projection.
    if depth > 66 {
        return Err("The Document summary source is too deeply nested");
    }
    let tag = element.value().name();
    match tag {
        "script" | "style" | "template" => return Ok(()),
        "img" => {
            output.push_str(element.attr("alt").unwrap_or(""));
            return Ok(());
        }
        "br" => {
            output.push('\n');
            return Ok(());
        }
        "li" => {
            let mut item = String::new();
            write_children(element, &mut item, pre, depth)?;
            output.push_str("• ");
            output.push_str(item.trim_matches(editorial_space));
            output.push('\n');
            return Ok(());
        }
        "ol" => {
            let start = element.attr("start").and_then(|n| n.parse::<i64>().ok()).unwrap_or(1);
            for (index, child) in element.children().enumerate() {
                if let Some(item) = ElementRef::wrap(child) {
                    let mut line = String::new();
                    write_element(item, &mut line, false, depth + 1)?;
                    output.push_str(&format!("{}. ", start.saturating_add(index as i64)));
                    output.push_str(line.strip_prefix("• ").unwrap_or(&line));
                }
            }
        }
        _ => write_children(element, output, pre || tag == "pre", depth)?,
    }
    match tag {
        "td" | "th" => output.push('\t'),
        "p" | "pre" | "blockquote" | "figure" | "figcaption" | "caption" | "tr" | "ul"
        | "ol" | "hr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => output.push('\n'),
        _ => (),
    }
    Ok(())
}

fn write_children(element: ElementRef<'_>, output: &mut String, pre: bool, depth: usize) -> Result<(), &'static str> {
    for node in element.children() {
        match node.value() {
            Node::Element(_) => {
                if let Some(child) = ElementRef::wrap(node) {
                    write_element(child, output, pre, depth + 1)?;
                }
            }
            Node::Text(text) if pre => output.push_str(&text.text),
            Node::Text(text) => {
                let mut space = false;
                for character in text.text.chars() {
                    if editorial_space(character) {
                        if !space {
                            output.push(' ');
                        }
                        space = true;
                    } else {
                        output.push(character);
                        space = false;
                    }
                }
            }
            _ => (),
        }
    }
    Ok(())
}

pub(super) fn editorial_space(character: char) -> bool {
    character.is_whitespace() || matches!(character, '\u{001c}'..='\u{001f}')
}

pub(super) fn collapse(source: &str) -> String {
    source.split(editorial_space).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

pub(super) fn canonical_data(source: &str) -> Result<String, &'static str> {
    // RawValue keeps large JSON integers exact and never treats private serde
    // marker names in free-form user objects as number metadata.
    let raw: &RawValue = serde_json::from_str(source).map_err(|_| INVALID_DATA)?;
    let mut output = String::new();
    write_data(raw, &mut output, 0)?;
    Ok(output)
}

fn write_data(raw: &RawValue, output: &mut String, depth: usize) -> Result<(), &'static str> {
    if depth > 32 {
        return Err(INVALID_DATA);
    }
    let raw = raw.get();
    match raw.as_bytes().first() {
        Some(b'{') => {
            let values: BTreeMap<String, &RawValue> = serde_json::from_str(raw).map_err(|_| INVALID_DATA)?;
            output.push('{');
            for (index, (key, value)) in values.into_iter().enumerate() {
                if index > 0 {
                    output.push(',');
                }
                output.push_str(&serde_json::to_string(&key).map_err(|_| INVALID_DATA)?);
                output.push(':');
                write_data(value, output, depth + 1)?;
            }
            output.push('}');
        }
        Some(b'[') => {
            let values: Vec<&RawValue> = serde_json::from_str(raw).map_err(|_| INVALID_DATA)?;
            output.push('[');
            for (index, value) in values.into_iter().enumerate() {
                if index > 0 {
                    output.push(',');
                }
                write_data(value, output, depth + 1)?;
            }
            output.push(']');
        }
        Some(b'"') => {
            let value: String = serde_json::from_str(raw).map_err(|_| INVALID_DATA)?;
            output.push_str(&serde_json::to_string(&value).map_err(|_| INVALID_DATA)?);
        }
        Some(b'-' | b'0'..=b'9') if raw.contains(['.', 'e', 'E']) => {
            let value = raw.parse::<f64>().ok().filter(|value| value.is_finite()).ok_or(INVALID_DATA)?;
            let display = format!("{value:?}");
            if let Some((mantissa, exponent)) = display.split_once('e') {
                let exponent: i32 = exponent.parse().map_err(|_| INVALID_DATA)?;
                output.push_str(&format!("{mantissa}e{exponent:+03}"));
            } else {
                output.push_str(&display);
            }
        }
        _ => output.push_str(if raw == "-0" { "0" } else { raw }),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_projection_ignores_scripts_styles_and_link_targets() {
        let body = concat!("<h1>R&eacute;sumé</h1><p>Deux&nbsp; <a href=\"https://example.test\">axes</a></p>",
            "<ol start=\"3\"><li>Premier</li><li>Second</li></ol><figure><img alt=\"Mesure\"></figure>",
            "<style>.preview {color:red}</style><script>hiddenFragment()</script>");
        assert_eq!(collapse(&editorial_text(body).unwrap()), "Résumé Deux axes 3. Premier 4. Second Mesure");
    }

    #[test]
    fn json_projection_keeps_unicode_exact_integers_and_ordinary_object_keys() {
        let raw = r#" { "z": 1E-7, "\u00e9": [9999999999999999999999999, -0, -0.0], "a": {"$serde_json::private::Number":"3"} } "#;
        assert_eq!(canonical_data(raw).unwrap(), r#"{"a":{"$serde_json::private::Number":"3"},"z":1e-07,"é":[9999999999999999999999999,0,-0.0]}"#);
        assert_eq!(canonical_data(" [ true, null ] ").unwrap(), "[true,null]");
        assert!(canonical_data("1e9999").is_err());
    }
}
