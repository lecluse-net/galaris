//! An editable Galaris chart is one inert figure with a percent-encoded payload.
use crate::app::harness::contracts::InferenceError;
use crate::core::editorial::fragment::escape_text;
use serde_json::{Value, json};
use std::fmt::Write;
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid chart values.");

pub(super) fn schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["chart_type","rows"],"properties":{
        "chart_type":{"enum":["bar","line","pie"]},"title":{"type":"string","maxLength":100,"default":""},
        "rows":{"type":"array","minItems":1,"maxItems":20,"items":{
            "type":"object","required":["label","value"],"additionalProperties":false,
            "properties":{"label":{"type":"string","minLength":1,"maxLength":60},
            "value":{"type":"number","minimum":-1e15,"maximum":1e15}}
        }}
    }})
}

pub(super) fn render(input: &Value) -> Result<String, InferenceError> {
    let kind = input["chart_type"].as_str().ok_or(INVALID)?;
    let title = input["title"].as_str().unwrap_or("").trim();
    let mut pieces = Vec::new();
    if !title.is_empty() {
        pieces.push(title.to_owned());
    }
    let mut rows = Vec::new();
    let mut positive = false;
    for row in input["rows"].as_array().ok_or(INVALID)? {
        let label = row["label"].as_str().ok_or(INVALID)?.trim();
        let value = row["value"]
            .as_f64()
            .filter(|v| v.is_finite() && v.abs() <= 1e15)
            .ok_or(INVALID)?;
        if label.is_empty() || (kind == "pie" && value < 0.) {
            return Err(INVALID);
        }
        positive |= value > 0.;
        pieces.push(format!("{label} {value:?}"));
        rows.push(json!({"label":label,"value":value}));
    }
    if kind == "pie" && !positive {
        return Err(INVALID);
    }
    let payload = json!({"version":1,"type":kind,"title":title,"rows":rows}).to_string();
    let mut encoded = String::new();
    for b in payload.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            encoded.push(char::from(b));
        } else {
            write!(encoded, "%{b:02X}").unwrap();
        }
    }
    let caption = escape_text(&pieces.join(" · "));
    let html = format!(
        r#"<figure data-galaris-chart="{encoded}"><figcaption>{caption}</figcaption></figure>"#
    );
    Ok(json!({"html":html}).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::editorial::fragment::{Profile, parse_fragment};
    #[test]
    fn chart_roundtrips_unicode_and_inert_labels() {
        let mut input = json!({"chart_type":"pie","title":"  Été & soleil ","rows":[{"label":" <b>Nord</b> ","value":1}]});
        let data: Value = serde_json::from_str(&render(&input).unwrap()).unwrap();
        let parsed =
            parse_fragment(data["html"].as_str().unwrap(), Profile::Document, true).unwrap();
        let figure = parsed.elements().find(|e| e.tag() == "figure").unwrap();
        let encoded = &figure.attributes()["data-galaris-chart"];
        let decoded = url::form_urlencoded::parse(encoded.as_bytes())
            .next()
            .unwrap()
            .0;
        let payload: Value = serde_json::from_str(&decoded).unwrap();
        assert_eq!(payload["title"], "Été & soleil");
        assert_eq!(payload["rows"][0]["label"], "<b>Nord</b>");
        assert!(!parsed.elements().any(|e| e.tag() == "b"));
        for value in [json!(-1), json!(0), json!("5")] {
            input["rows"][0]["value"] = value;
            assert!(render(&input).is_err());
        }
    }
}
