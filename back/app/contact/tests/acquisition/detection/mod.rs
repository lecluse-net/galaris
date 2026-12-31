use super::*;
#[test]
fn dispatcher_corpus_preserves_literal_unicode_spans() {
    let cases:Vec<Value>=serde_json::from_str(include_str!("../../../acquisition/detection_cases.json")).unwrap();
    for case in cases.into_iter().chain(crate::modules::CONTACT_CASES.iter().map(|case| serde_json::from_str::<Value>(case).unwrap())) {
        let text=case["text"].as_str().unwrap();
        let detected=detect(text,case["country"].as_str());
        let actual=detected.iter().map(|item|{
            let start=item["start"].as_u64().unwrap() as usize;
            let end=item["end"].as_u64().unwrap() as usize;
            assert_eq!(text.chars().skip(start).take(end-start).collect::<String>(),item["value"].as_str().unwrap());
            json!([item["type"],item["value"]])
        }).collect::<Vec<_>>();
        assert_eq!(json!(actual),case["expected"],"{}",case["id"]);
    }
}
