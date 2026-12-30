use super::*;

#[test]
fn partial_outputs_preserve_existing_false_and_zero_but_require_missing_values_and_current_files()
 {
    let mut meta = json!({"outputs":[
        {"name":"agreed","type":"bool","nullable":false},
        {"name":"amount","type":"int","nullable":false},
        {"name":"note","type":"string","nullable":true}
    ]});
    let previous =
        json!({"agreed":{"type":"bool","value":false},"amount":{"type":"int","value":0}});
    let empty = json!({});
    assert_eq!(
        retained_outputs(&meta, &empty, &previous).unwrap(),
        ["agreed", "amount"]
    );
    assert!(retained_outputs(&meta, &empty, &empty).is_err());
    assert!(
        retained_outputs(
            &meta,
            &empty,
            &json!({
                "amount":{"type":"int","value":null},"agreed":{"type":"bool","value":false}
            })
        )
        .is_err()
    );
    meta["outputs"][0] = json!({"name":"invoice","type":"File","nullable":false});
    let stale = json!({"invoice":{"type":"File","value":"synthetic://previous"}});
    assert!(retained_outputs(&meta, &previous, &stale).is_err());
}
