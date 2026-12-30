use super::*;

#[test]
fn missing_answers_are_not_explicit_nulls() {
    let mut decision = json!({"values":{"note":null},"null_evidence":{"note":"no note"}});
    assert!(confirmed_absence(&decision, "note", "There is no note."));
    assert!(!confirmed_absence(&decision, "note", "Find my note."));
    decision["null_evidence"]["note"] = json!(" ");
    assert!(!confirmed_absence(&decision, "note", "Find my note."));
}

#[test]
fn incorrect_dates_formats_and_stale_sources_only_clear_the_affected_fields() {
    let uri = "document://00000000-0000-4000-8000-000000000001";
    let fields = vec![
        json!({"name":"amount","type":"int","nullable":false}),
        json!({"name":"day","type":"date","nullable":false}),
        json!({"name":"text","type":"Document","document_format":"text","nullable":false}),
        json!({"name":"image","type":"File","mime_type":"image/*","nullable":false}),
    ];
    let mut issues = Map::new();
    let mut values = checked(
        &fields,
        serde_json::from_value(json!({
            "amount":0, "day":"2025-02-29", "text":uri, "image":uri
        }))
        .unwrap(),
        false,
        &mut issues,
    )
    .unwrap();
    let mut live = BTreeMap::from([(
        uri.to_owned(),
        json!({
            "media_type":"text/plain", "document_format":"text", "revision":1
        }),
    )]);
    validate_sources(&fields, &mut values, &live, None, &mut issues);
    assert_eq!(
        json!(values),
        json!({"amount":{"type":"int","value":0},"text":{"type":"Document","value":uri}})
    );
    assert_eq!(issues.len(), 2);
    let prior = json!(live);
    live.get_mut(uri).unwrap()["revision"] = json!(2);
    validate_sources(&fields, &mut values, &live, Some(&prior), &mut issues);
    assert_eq!(values.len(), 1);
    assert!(issues.contains_key("text"));
}
