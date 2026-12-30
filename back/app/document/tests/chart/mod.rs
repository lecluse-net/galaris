use super::*;
use crate::core::editorial::fragment::{Profile, parse_fragment};
#[test]
fn chart_roundtrips_unicode_and_inert_labels() {
    let mut input = json!({"chart_type":"pie","title":"  Été & soleil ","rows":[{"label":" <b>Nord</b> ","value":1}]});
    let data: Value = serde_json::from_str(&render(&input).unwrap()).unwrap();
    let parsed =
        parse_fragment(data["html"].as_str().unwrap(), Profile::Document).unwrap();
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
