//! Text produced by historical contact replay's str(JSON_value or fallback).
//!
//! PostgreSQL JSONB text supplies the same object order as the old driver.
//! Turning it into a serde_json::Value first would sort keys and could round
//! integers before we render their display names.

use std::{borrow::Cow, collections::BTreeMap, fmt, fmt::Write};

use galaris_database::{Error, PgConnection, Row, query};
use serde::{Deserialize, Deserializer, de::{MapAccess, Visitor}};
use serde_json::value::RawValue;

const INVALID: &str = "Invalid historical Messenger contact display metadata";
const MAX_DEPTH: usize = 128;
const MAX_JSON_BYTES: usize = 2 * 1024 * 1024;
const MAX_INTEGER_DIGITS: usize = 4300;

struct Entries<'a>(Vec<(String, &'a RawValue)>);

impl<'de> Deserialize<'de> for Entries<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Object;
        impl<'de> Visitor<'de> for Object {
            type Value = Entries<'de>;

            fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
                out.write_str("a historical Messenger display object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    entries.push(entry);
                }
                Ok(Entries(entries))
            }
        }
        deserializer.deserialize_map(Object)
    }
}

fn quoted(out: &mut String, value: &str) {
    let quote = if value.contains('\'') && !value.contains('"') { '"' } else { '\'' };
    out.push(quote);
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c == quote => { out.push('\\'); out.push(c); }
            c if crate::contact_email::historical_printable(c) => out.push(c),
            c => {
                let number = c as u32;
                let _ = match number {
                    0..=0xff => write!(out, "\\x{number:02x}"),
                    0x100..=0xffff => write!(out, "\\u{number:04x}"),
                    _ => write!(out, "\\U{number:08x}"),
                };
            }
        }
    }
    out.push(quote);
}

fn number(raw: &str) -> Result<(Cow<'_, str>, bool), &'static str> {
    if !raw.contains(['.', 'e', 'E']) {
        let digits = raw.trim_start_matches('-');
        if digits.len() > MAX_INTEGER_DIGITS { return Err(INVALID); }
        return Ok(if digits == "0" { (Cow::Borrowed("0"), false) } else { (Cow::Borrowed(raw), true) });
    }
    let value = raw.parse::<f64>().map_err(|_| INVALID)?;
    if value.is_infinite() {
        return Ok((Cow::Borrowed(if value.is_sign_negative() { "-inf" } else { "inf" }), true));
    }
    // Rust Debug can choose the larger decimal on a shortest-format tie.
    // Ryū uses the even final digit, like the historical Python projection.
    let mut buffer = ryu::Buffer::new();
    let formatted = buffer.format_finite(value);
    let text = if let Some((mantissa, exponent)) = formatted.split_once('e') {
        let exponent: i32 = exponent.parse().map_err(|_| INVALID)?;
        format!("{mantissa}e{exponent:+03}")
    } else if value != 0.0 && value.abs() < 0.0001 {
        // Python switches to scientific notation one decade before Ryū.
        let digits = formatted.trim_start_matches('-').strip_prefix("0.").ok_or(INVALID)?;
        let significand = digits.trim_start_matches('0');
        let exponent = -((digits.len() - significand.len() + 1) as i32);
        let (first, rest) = significand.split_at(1);
        let fraction = if rest.is_empty() { "".to_owned() } else { format!(".{rest}") };
        let sign = if value.is_sign_negative() { "-" } else { "" };
        format!("{sign}{first}{fraction}e{exponent:+03}")
    } else {
        formatted.to_owned()
    };
    Ok((Cow::Owned(text), value != 0.0))
}

// Return truthiness independently of stringification. Inside a container,
// false values are literal terms. At the top they leave the fallback intact.
fn render(raw: &str, nested: bool, out: &mut String, depth: usize) -> Result<bool, &'static str> {
    if depth > MAX_DEPTH { return Err(INVALID); }
    match raw.as_bytes().first() {
        Some(b'"') => {
            let text: String = serde_json::from_str(raw).map_err(|_| INVALID)?;
            if nested { quoted(out, &text); } else { out.push_str(&text); }
            Ok(!text.is_empty())
        }
        Some(b'{') => {
            let Entries(entries) = serde_json::from_str(raw).map_err(|_| INVALID)?;
            out.push('{');
            for (index, (key, value)) in entries.iter().enumerate() {
                if index != 0 { out.push_str(", "); }
                quoted(out, key);
                out.push_str(": ");
                render(value.get(), true, out, depth + 1)?;
            }
            out.push('}');
            Ok(!entries.is_empty())
        }
        Some(b'[') => {
            let values: Vec<&RawValue> = serde_json::from_str(raw).map_err(|_| INVALID)?;
            out.push('[');
            for (index, value) in values.iter().enumerate() {
                if index != 0 { out.push_str(", "); }
                render(value.get(), true, out, depth + 1)?;
            }
            out.push(']');
            Ok(!values.is_empty())
        }
        Some(b'-' | b'0'..=b'9') => {
            let (text, truthy) = number(raw)?;
            out.push_str(&text);
            Ok(truthy)
        }
        _ => {
            let (text, truthy) = match raw {
                "null" => ("None", false),
                "true" => ("True", true),
                "false" => ("False", false),
                _ => return Err(INVALID),
            };
            out.push_str(text);
            Ok(truthy)
        }
    }
}

/// Render a display field received as JSONB text. Missing and false-like
/// values yield None, so the caller can keep its own legacy fallback.
pub fn from_db(raw: Option<&str>) -> Result<Option<String>, &'static str> {
    let Some(raw) = raw else { return Ok(None) };
    if raw.len() > MAX_JSON_BYTES { return Err(INVALID); }
    let raw: &RawValue = serde_json::from_str(raw).map_err(|_| INVALID)?;
    let mut out = String::new();
    let selected = render(raw.get(), false, &mut out, 0)?;
    Ok(selected.then_some(out))
}

/// Render the contact-only label used for historical conversation attribution.
/// No sender alias or account display name is substituted here.
pub fn canonical_label(
    raw_override: Option<&str>, raw_name: Option<&str>, title: &str,
) -> Result<String, &'static str> {
    fn trim(value: &str) -> &str {
        value.trim_matches(|ch: char| ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch))
    }
    for raw in [raw_override, raw_name] {
        if let Some(value) = from_db(raw)? {
            let value = trim(&value);
            if !value.is_empty() {
                return Ok(value.to_owned());
            }
        }
    }
    let shortened = trim(title.strip_prefix("Contact — ").unwrap_or(title));
    Ok(if shortened.is_empty() { title } else { shortened }.to_owned())
}

/// Resolve the owner-scoped Contact labels carried by already authorized
/// journal rows. Call in the caller's admission transaction. An unknown,
/// soft-deleted or foreign contact is absent, not a requester identity.
pub async fn projected_human_labels(
    db: &mut PgConnection, agent: i32, contacts: &[String],
) -> Result<BTreeMap<String, String>, Error> {
    if contacts.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows = query(
        "SELECT m.id::text, m.title, (m.metadata->'display_name_override')::text AS override_name,
                (m.metadata->'display_name')::text AS display_name
           FROM public.memory_items m
          WHERE m.owner_agent_id=$1 AND m.id=ANY($2::text[]::uuid[]) AND m.deleted_at IS NULL
            AND m.source_managed AND m.managed_source_kind='messenger_contact'
          ORDER BY m.id FOR SHARE OF m",
    ).bind(agent).bind(contacts).fetch_all(db).await?;
    rows.into_iter().map(|row| {
        let label = canonical_label(
            row.try_get("override_name")?, row.try_get("display_name")?, row.try_get("title")?,
        ).map_err(|detail| Error::Protocol(detail.into()))?;
        Ok((row.try_get("id")?, label))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn historical_json_names_keep_the_database_key_order_and_python_spelling() {
        for absent in ["null", "false", "0", "0.00", "-0", "1e-999", "{}", "[]", "\"\""] {
            assert_eq!(from_db(Some(absent)), Ok(None), "{absent}");
        }
        for (raw, expected) in [
            ("true", "True"), ("\"  \"", "  "),
            ("1208925819614629174706176", "1208925819614629174706176"),
            ("[1.0, -0.0, 0.00001, 1e16, 1e-400, 1e500]",
             "[1.0, -0.0, 1e-05, 1e+16, 0.0, inf]"),
            ("[84661520014978.125, -0.00002004, 1288281069789064.2]",
             "[84661520014978.12, -2.004e-05, 1288281069789064.2]"),
            (r#"{"b": ["J'ai", "tab\t\n", "a'\"b", "œ\u00a0字", false, null], "aa":true}"#,
             r#"{'b': ["J'ai", 'tab\t\n', 'a\'"b', 'œ\xa0字', False, None], 'aa': True}"#),
        ] {
            assert_eq!(from_db(Some(raw)).unwrap().as_deref(), Some(expected), "{raw}");
        }
        assert_eq!(from_db(Some(&"9".repeat(MAX_INTEGER_DIGITS + 1))), Err(INVALID));
        assert_eq!(from_db(Some("broken")), Err(INVALID));
    }

    #[test]
    fn canonical_labels_use_override_name_then_contact_title() {
        assert_eq!(canonical_label(Some(r#""\u001d Éloïse \u00a0""#), Some(r#""Alias""#), "Contact — Fallback").as_deref(), Ok("Éloïse"));
        assert_eq!(canonical_label(Some(r#""  ""#), Some("[true, false]"), "Contact — Fallback").as_deref(), Ok("[True, False]"));
        assert_eq!(canonical_label(Some("false"), None, "Contact —   Fallback ").as_deref(), Ok("Fallback"));
        assert_eq!(canonical_label(None, None, "Contact — ").as_deref(), Ok("Contact — "));
    }
}
