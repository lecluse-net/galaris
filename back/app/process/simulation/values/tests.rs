use super::*;

#[test]
fn simulation_defaults_apply_once_and_only_selected_inputs_are_required() {
    let graph = json!({"variables":[
        {"name":"amount","type":"int","nullable":false},
        {"name":"note","type":"string","nullable":true,"default":{"type":"string","value":"original"}},
        {"name":"result","type":"string","nullable":false,"default":{"type":"string","value":"pending"}},
        {"name":"later","type":"bool","nullable":true}
    ]});
    let start = json!({"inputs":["amount","note"]});
    let initial_data = initial(
        &graph,
        &start,
        &json!({"amount":1,"note":null,"result":"unselected","obsolete":42}),
        true,
    )
    .unwrap();
    assert_eq!(
        initial_data,
        json!({"amount":{"type":"int","value":1},"note":{"type":"string","value":null},"result":{"type":"string","value":"pending"}})
    );
    assert_eq!(
        initial(&graph, &start, &json!({}), false).unwrap_err(),
        "process.input: missing selected process inputs: amount"
    );
    assert_eq!(
        initial(
            &graph,
            &start,
            &json!({"result":{"type":"string","value":"bad"}}),
            false
        )
        .unwrap_err(),
        "process.input: undeclared variable result"
    );
    assert_eq!(
        initial(&graph, &start, &json!({"amount":null}), true).unwrap_err(),
        "process.input.amount: null is not allowed"
    );
    let outputs = declarations(&graph, &json!({"kind":"task","outputs":["result","note"]}));
    assert_eq!(outputs[0]["name"], "result");
    assert_eq!(
        patch(&outputs, &json!({}), "task.output", true).unwrap(),
        json!({})
    );
}

#[test]
fn simulation_decision_and_nested_json_keep_their_types() {
    let decision = declarations(&json!({}), &json!({"kind":"if","config":{"mode":"code"}}));
    assert_eq!(
        patch(&decision, &json!({"decision":false}), "gate.response", true).unwrap(),
        json!({"decision":{"type":"bool","value":false}})
    );
    assert!(patch(&decision, &json!({"decision":0}), "gate.response", true).is_err());
    let fields = [json!({"name":"payload","type":"object","nullable":false})];
    let typed = patch(
        &fields,
        &json!({"payload":{"type":"File","value":[42,1.2,true]}}),
        "task.response",
        true,
    )
    .unwrap();
    assert_eq!(
        typed["payload"]["value"],
        json!({"type":{"type":"string","value":"File"},"value":{"type":"array","value":[{"type":"int","value":42},{"type":"float","value":1.2},{"type":"bool","value":true}]}})
    );
    assert_eq!(patch(&fields, &typed, "task.output", false).unwrap(), typed);
    assert!(
        patch(
            &fields,
            &json!({"payload":{"key":null}}),
            "task.response",
            true
        )
        .is_err()
    );
    assert!(
        patch(
            &fields,
            &json!({"payload":{"type":"object","value":{"key":{"type":"string","value":null}}}}),
            "task.output",
            false
        )
        .is_ok()
    );
}

#[test]
fn simulation_rejects_malformed_data_and_preserves_large_values() {
    let fields = [json!({"name":"a","type":"int","nullable":false})];
    for invalid in [
        json!(false),
        json!({"type":"int","value":true}),
        json!({"type":"int","value":1,"extra":false}),
        json!({"type":"float","value":1}),
        json!({"type":"int","value":1.25}),
    ] {
        assert!(patch(&fields, &json!({"a":invalid}), "task.output", false).is_err());
    }
    let exact = json!({"a":{"type":"int","value":9_007_199_254_740_993_i64}});
    assert_eq!(patch(&fields, &exact, "task.output", false).unwrap(), exact);
    let lists = [
        json!({"name":"a","type":"array","nullable":false}),
        json!({"name":"b","type":"array","nullable":false}),
    ];
    let mut deep = json!(1);
    for _ in 0..33 {
        deep = Value::Array(vec![deep]);
    }
    for values in [
        json!({"a":deep}),
        json!({"a":vec![0;10001],"b":vec![1;10001]}),
        json!({"a":["x".repeat(1_000_001)],"b":["y".repeat(1_000_001)]}),
    ] {
        let typed = patch(&lists, &values, "task.response", true).unwrap();
        for (name, value) in values.as_object().unwrap() {
            assert_eq!(
                crate::app::process::execution_plan::data::plain(&typed[name]),
                Some(value.clone())
            );
        }
    }
}
