use super::*;
#[test]
fn repeated_rest_freezes_input_and_uses_the_declared_stop() {
    let mut native = json!({});
    let graph = json!({"variables":[{"name":"amount","type":"int","nullable":false}]});
    let task = json!({"id":"batch","multi_instance":{"array_variable":"items","item_variable":"amount",
        "output":{"array_variable":"results","item_variable":"unit"}}});
    let mut data = json!({"items":{"type":"array","value":[{"type":"int","value":9},{"type":"int","value":21}]}});
    for (i, n) in [9, 21].into_iter().enumerate() {
        let (due, bound) = begin(&task, &graph, &data, &mut native, &mut json!({})).unwrap();
        assert!(due);
        data["items"]["value"] = json!([]);
        assert_eq!(bound.unwrap()["amount"]["value"], n);
        let mut patch = Patch::new();
        patch.insert("unit".to_string(), json!({"type":"int","value":n*2}));
        advance(&task, &mut native, &mut patch, true).unwrap();
        if i == 0 {
            assert!(patch.is_empty());
        } else {
            assert_eq!(patch["results"]["value"][1]["value"], 42);
            assert!(native["rest_loop"].is_null());
        }
    }
    let task = json!({"id":"repeat","standard_loop":{"condition":"($loopCounter + 1) * 2 <= 6","test_before":true}});
    for index in 0..3 {
        let mut context = json!({});
        assert!(
            begin(&task, &graph, &data, &mut native, &mut context)
                .unwrap()
                .0
        );
        assert_eq!(context["loop_index"], index);
        advance(&task, &mut native, &mut Patch::new(), true).unwrap();
    }
    assert!(native["rest_loop"].is_null());
}
