use super::*;
fn change(
    saved: &Value,
    revision: i64,
    arguments: Value,
) -> Result<(Value, Vec<String>), String> {
    let args = serde_json::from_value(arguments).unwrap();
    let mut notes = Vec::new();
    let prior = if saved.is_null() {
        None
    } else {
        Some(Plan::read(saved.clone()).unwrap())
    };
    let payload = proposed(&args, revision, saved, prior, &mut notes)?;
    Ok((payload.unwrap_or_else(|| saved.clone()), notes))
}
#[test]
fn work_tracking_merges_protects_completed_milestones_and_rejects_stale_replacements() {
    let (initial, notes) = change(
        &Value::Null,
        0,
        json!({"plan":{"milestones":[
        {"key":"inspect","state":"doing"},{"key":"report","state":"doing"},{"key":" "},
        {"key":"appendix","state":"blocked","required":false}]}}),
    )
    .unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(initial["milestones"][0]["state"], "pending");
    assert_eq!(initial["milestones"][1]["state"], "doing");
    assert_eq!(blockers(Some(&initial)), None);
    let (saved, _) =
        change(&initial, 1, json!({"plan":{"key":"report","state":"DONE"}})).unwrap();
    let (retry, _) = change(&saved, 2, json!({"plan":saved,"expected_revision":1})).unwrap();
    assert_eq!(retry, saved);
    let (replay, notes) = change(
        &saved,
        2,
        json!({"plan":{"key":"report","state":"blocked"}}),
    )
    .unwrap();
    assert_eq!(replay, saved);
    assert_eq!(notes.len(), 1);
    let (enriched, _) = change(
        &saved,
        2,
        json!({"plan":{"key":"report","observation":"Reviewed"}}),
    )
    .unwrap();
    assert_eq!(enriched["milestones"][1]["observation"], "Reviewed");
    let replacement = json!({"milestones":[{"key":"report","label":"Report","state":"blocked","observation":"Input missing"}]});
    assert!(
        change(
            &saved,
            2,
            json!({"plan":replacement,"expected_revision":1,"revision_reason":"Changed scope"})
        )
        .is_err()
    );
    assert!(change(&saved, 2, json!({"plan":replacement,"expected_revision":2})).is_err());
    let (revised, _) = change(
        &saved,
        2,
        json!({"plan":replacement,"expected_revision":2,"revision_reason":"Changed scope"}),
    )
    .unwrap();
    assert_eq!(
        blockers(Some(&revised)),
        Some(("Report: Input missing".into(), vec!["report".into()]))
    );
}
#[test]
fn work_tracking_preserves_large_updates_and_opaque_references() {
    // Exactly 20,000 characters in the original Python wire format,
    // including spaces after separators and unescaped Unicode.
    let milestones: Vec<_> = (0..12).map(|i| json!({
        "key":format!("m{i}"),"label":"Check","observation":"é".repeat(1451),
        "state":if i < 3 { "blocked" } else { "done" }
    })).collect();
    let draft = json!({"expected_revision":0,"plan":{"milestones":milestones,"next_action":"x".repeat(988)}});
    let (saved, notes) = change(&Value::Null, 0, draft).unwrap();
    assert!(notes.is_empty());
    let (reason, keys) = blockers(Some(&saved)).unwrap();
    assert_eq!(keys, ["m0","m1","m2"]);
    assert!(reason.chars().count() > 4000);
    let (long, _) = change(&saved, 1, json!({"next_action":"x".repeat(4001)})).unwrap();
    assert_eq!(long["next_action"], "x".repeat(4001));
    let milestones = (0..24)
        .map(|i| {
            json!({
                "key":format!("Key {i}"), "label":"Record", "observation":"a".repeat(3000),
                "resource_refs":["opaque", &"x".repeat(2100)],
                "state":"doing"
            })
        })
        .collect::<Vec<_>>();
    let (large, _) = change(
        &Value::Null,
        0,
        json!({"expected_revision":0,"plan":{"milestones":milestones}}),
    )
    .unwrap();
    assert_eq!(large["milestones"].as_array().unwrap().len(), 24);
    assert_eq!(large["milestones"][23]["resource_refs"][0], "opaque");
    let (merged, _) =
        change(&Value::Null, 0, json!({"plan":{"milestones":milestones}})).unwrap();
    assert_eq!(merged["milestones"].as_array().unwrap().len(), 24);
    let (updated, _) = change(&saved, 1, json!({"plan":{"key":"m0","state":"done"}})).unwrap();
    assert_eq!(blockers(Some(&updated)).unwrap().1, ["m1","m2"]);

    for milestones in [
        json!([{"key":"check","label":"Check","state":"skipped"}]),
        json!([{"key":"check","label":"Check"},{"key":"check","label":"Again"}]),
    ]{
        assert!(change(&Value::Null,0,json!({"expected_revision":0,"plan":{"milestones":milestones}})).is_err());
    }
}
