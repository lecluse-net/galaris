#[test]
fn rest_mappings_accept_large_structured_values_and_full_expressions() {
    use super::request;
    let label = "a".repeat(1040);
    let mut nested = json!({"count":5});
    for _ in 0..36 {
        nested = json!({"next":nested});
    }
    let mut body = json!({"items":[nested]});
    body[&label] = json!({"message":"ok"});
    let mut fields = json!({});
    fields["item"] = json!({"$expr":format!("result.body['{label}']")});
    fields["nested"] =
        json!({"$expr":format!("result.body.items[0]{}['count'] + 2",".next".repeat(36))});
    fields["rows"] = json!({"$expr":"[result.body.items[0], {'count': 9}]"});
    let mut variables = vec![
        json!({"name":"item","type":"object","nullable":false}),
        json!({"name":"nested","type":"int","nullable":false}),
        json!({"name":"rows","type":"array","nullable":false}),
    ];
    let mut outputs = vec!["item".to_owned(), "nested".into(), "rows".into()];
    for i in 0..516 {
        let name = format!("value{i}");
        variables.push(json!({"name":name,"type":"string","nullable":false}));
        fields[&name] = json!(name);
        outputs.push(name);
    }
    let graph = json!({"variables":variables});
    let task = json!({"kind":"rest","config":{"request":{"json_body":{"data":{"$expr":"input.rows[-1].count"}}},
        "external_output":fields,"service_code":"fixture"},"inputs":["rows"],"outputs":outputs});
    let resolved = map_response(&mapping(&graph, &task).unwrap(), &json!({"body":body})).unwrap();
    assert_eq!(resolved.len(), 519);
    assert_eq!(resolved["item"]["value"]["message"]["value"], "ok");
    assert_eq!(resolved["nested"]["value"], 7);
    let (_, call) = request::intent(&task, &resolved).unwrap();
    assert_eq!(call["json_body"]["data"], 9);
}
