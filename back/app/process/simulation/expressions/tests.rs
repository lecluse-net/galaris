use super::*;

fn route(input: &str) -> Result<(bool, Value), String> {
    evaluate(
        input,
        &json!({"amount":{"type":"int","value":120},"unrelated":123}),
        &json!({"tags":{"value":["école","ready"]}}),
        &json!({"task":{"status":"ok"}}),
        &Value::Bool(true),
    )
}

#[test]
fn simulation_expressions_report_only_referenced_values_even_after_short_circuit() {
    let (matched, values) =
        route("decision and data.amount.value >= 150 and results[\"task\"].status == 'ok'")
            .unwrap();
    assert!(!matched);
    assert_eq!(
        values,
        json!({"decision":true,"data.amount":{"type":"int","value":120},"results['task']":{"status":"ok"}})
    );
    assert!(route("decision and data.amount.value >= 100").unwrap().0);
    assert_eq!(
        route("data.missing.value == null").unwrap(),
        (true, json!({}))
    );
    assert!(
        route("input.tags.value[-1] in ('ready','ok') and input.tags.value[0][0] == 'é'")
            .unwrap()
            .0
    );
}

#[test]
fn simulation_expressions_match_numeric_and_container_semantics() {
    for condition in [
        "not false and 1 + 2 * 3 == 7 and -5 % 3 == 1",
        "0 < data.amount.value / 2 <= 60.0 < 61",
        "not (true and false) and 'a' not in ['b','c']",
        "9007199254740993 > 9007199254740992.0",
        "true == 1 and False == 0 and {} == {}",
        "{'x':[1,true]}.x == [1,1] and 'a' in {'a': null}",
        "(null or 'ok') == 'ok' and None == unknown",
        "true or 1 / 0",
    ] {
        assert!(route(condition).unwrap().0, "{condition}")
    }
    assert!(!route("false and 1/0").unwrap().0);
    assert!(!route("1 > 2 > 1/0").unwrap().0);
    for condition in ["1/0", "null < 1", "'a' + 'b'", "1 in null"] {
        assert!(route(condition).is_err())
    }
}

#[test]
fn simulation_expressions_reject_unsupported_syntax_before_evaluation() {
    let large = json!({"value":"x".repeat(1_000_000)});
    let repeated = format!("[{}]", ["data"; 12].join(","));
    assert!(
        evaluate(&repeated, &large, &Value::Null, &Value::Null, &Value::Null)
            .unwrap()
            .0
    );
    for expr in [
        "true or missing()",
        "false and data.__class__",
        "_private",
        "[x for x in input]",
        "2 ** 99",
        "lambda: 1",
        "1 // 2",
        "0 or (",
        "data.missing[1:2]",
        "1;2",
        "not",
        "1 +",
        "2 or false and (@)",
    ] {
        assert!(!valid(expr), "{expr}");
        assert!(route(expr).is_err());
    }
    assert!(!valid(&"1+".repeat(10_000)));
    assert!(route(&vec!["true"; 513].join(" or ")).unwrap().0);
    assert!(
        route(&format!("{}1{}", "(".repeat(10_001), ")".repeat(10_001)))
            .unwrap()
            .0
    );
    assert!(
        route(&format!("{}1 == 10001", "1+".repeat(10_000)))
            .unwrap()
            .0
    );
    assert!(
        route(&format!(
            "{}1{} == 1",
            "[".repeat(5000),
            "]".repeat(5000) + &"[0]".repeat(5000)
        ))
        .unwrap()
        .0
    );
    let factor = "9".repeat(6000);
    assert!(route(&format!("{factor} * {factor} > {factor}")).unwrap().0);
}
