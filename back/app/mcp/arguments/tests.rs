use super::*;
use serde_json::json;

fn adapt(schema: &Value, mut input: Value) -> Value {
    normalize(schema, input.as_object_mut().unwrap());
    input
}

/// Exercise the adapter against each real declaration. Domain fixtures exercise
/// actual targets, effects and grants, which cannot be inferred from a schema.
pub(crate) fn assert_contract(name: &str, schema: &Value) {
    let empty = adapt(schema, json!({}));
    assert_eq!(empty, json!({}), "{name} injected an argument");
    let Some(fields) = schema["properties"].as_object() else {
        assert!(
            schema["required"].as_array().is_none_or(Vec::is_empty),
            "{name}"
        );
        return;
    };
    let required = schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|field| field.as_str().unwrap())
        .collect::<Vec<_>>();
    let minimal = required
        .iter()
        .map(|field| (field.to_string(), Value::Null))
        .collect::<Map<_, _>>();
    for &key in &required {
        assert!(fields.contains_key(key), "{name} requires unknown {key}");
        let mut missing = minimal.clone();
        missing.remove(key);
        normalize(schema, &mut missing);
        let hint = issue(schema, &missing).unwrap_or_else(|| panic!("{name} missing {key}"));
        assert!(hint.contains(key), "{name} missing {key}: {hint}");
    }
    if schema["additionalProperties"] == false && schema.get("patternProperties").is_none() {
        let mut altered = minimal.clone();
        altered.insert(
            "synthetic-nonexistent-parameter".into(),
            json!("sensitive-value"),
        );
        assert!(unknown_fields(schema, &altered), "{name}");
        let hint = issue(schema, &altered).unwrap();
        assert!(
            !hint.contains("synthetic-nonexistent") && !hint.contains("sensitive-value"),
            "{name}"
        );
    }
    for (field, declaration) in fields {
        let (raw, expected) = match declaration["type"].as_str() {
            Some("integer" | "number") => ("2", json!(2)),
            Some("boolean") => ("false", json!(false)),
            Some("string") => ("2", json!("2")),
            _ => continue,
        };
        let ambiguous = json!({(field):"2 units"});
        assert_eq!(
            adapt(schema, ambiguous.clone()),
            ambiguous,
            "{name}.{field}"
        );
        let precise = json!({(field):expected});
        assert_eq!(
            adapt(schema, json!({(field):raw})),
            precise,
            "{name}.{field}"
        );
        assert_eq!(adapt(schema, precise.clone()), precise, "{name}.{field}");
    }
}

#[test]
fn typed_arguments_are_stable_and_opaque_references_survive() {
    let schema = json!({"type":"object","properties":{
        "offset":{"type":"integer"},
        "ratio":{"type":"number"},
        "enabled":{"type":["null","boolean"]},
        "target":{"anyOf":[{"type":"integer"},{"type":"null"}]},
        "items":{"type":"array","items":{"type":"object","properties":{
            "ids":{"type":"array","items":{"type":"integer"}},
            "body":{"type":"string"}
        }}},
        "uri":{"type":"string"},
        "provider":{"type":"object","additionalProperties":true},
        "code":{"oneOf":[{"type":"integer"},{"type":"string"}]}
    }});
    let raw = json!({"offset":" 0 ","ratio":"0.25","enabled":"false","target":"92",
        "items":[{"ids":["1",2,"9007199254740993"],"body":"true"}],
        "uri":"file://0123/%2F/1","provider":{"offset":"0"},"code":"77","extra":"123"});
    let expected = json!({"offset":0,"ratio":0.25,"enabled":false,"target":92,
        "items":[{"ids":[1,2,9007199254740993_i64],"body":"true"}],
        "uri":"file://0123/%2F/1","provider":{"offset":"0"},"code":"77","extra":"123"});
    assert_eq!(adapt(&schema, raw), expected);
    assert_eq!(adapt(&schema, expected.clone()), expected);
    assert!(
        jsonschema::validator_for(&schema)
            .unwrap()
            .is_valid(&expected)
    );
    assert_eq!(
        adapt(&schema, json!({"enabled":null})),
        json!({"enabled":null})
    );
    assert_eq!(adapt(&schema, json!({})), json!({}));
}

#[test]
fn no_rounding_truthiness_branch_selection_or_invented_targets() {
    let schema = json!({"type":"object","properties":{
        "id":{"type":"integer"},"active":{"type":"boolean"},
        "choice":{"anyOf":[{"type":"integer"},{"type":"boolean"}]},
        "amount":{"type":"number"}
    }});
    for text in [
        "1.0",
        "1e2",
        "0007",
        "+7",
        "7px",
        "1,2",
        "9223372036854775808",
        "",
        "yes",
    ] {
        let input = json!({"id":text,"active":text,"choice":text});
        assert_eq!(adapt(&schema, input.clone()), input);
    }
    let raw = json!({"active":"1","choice":"1","amount":"0.1234567890123456789012345"});
    assert_eq!(adapt(&schema, raw.clone()), raw);
}

#[test]
fn local_definitions_follow_objects_and_arrays_without_chasing_cycles() {
    let schema = json!({
        "type":"object", "$defs":{
            "change":{"type":"object","properties":{
                "members":{"type":"array","items":{"$ref":"#/$defs/number"}},
                "enabled":{"anyOf":[{"$ref":"#/$defs/bool"},{"type":"null"}]},
                "opaque":{"type":"object","additionalProperties":true}
            }},
            "number":{"type":"integer","minimum":1},
            "bool":{"type":"boolean"},
            "cycle":{"$ref":"#/$defs/cycle"}
        }, "properties":{
            "patch":{"$ref":"#/$defs/change"},
            "loop":{"$ref":"#/$defs/cycle"},
            "remote":{"$ref":"https://example.invalid/schemas/number"},
            "choice":{"anyOf":[{"$ref":"#/$defs/number"},{"type":"string"}]}
        }
    });
    let args = adapt(
        &schema,
        json!({
            "patch":{"members":["3","2.7"],"enabled":"false","opaque":{"enabled":"false"}},
            "loop":"5","remote":"4","choice":"100"
        }),
    );
    assert_eq!(
        args,
        json!({
            "patch":{"members":[3,"2.7"],"enabled":false,"opaque":{"enabled":"false"}},
            "loop":"5","remote":"4","choice":"100"
        })
    );
    assert!(
        issue(&schema, args.as_object().unwrap())
            .unwrap()
            .contains("patch.members[1]")
    );
}

#[test]
fn nested_effect_modifiers_cannot_disappear_in_closed_payloads() {
    let schema = json!({
        "type":"object","additionalProperties":false,
        "anyOf":[{"required":["updates"]},{"required":["provider"]}],
        "properties":{
            "updates":{"type":"array","items":{"$ref":"#/$defs/update"}},
            "provider":{"type":"object","additionalProperties":true}
        },
        "$defs":{"update":{"type":"object","additionalProperties":false,
            "properties":{"quantity":{"type":"integer"},"recipient":{"type":"string"}}}}
    });
    let bad = adapt(
        &schema,
        json!({"updates":[{"quantity":"2","recipient":"123","private-option":true}]}),
    );
    let args = bad.as_object().unwrap();
    assert!(unknown_fields(&schema, args));
    let hint = issue(&schema, args).unwrap();
    assert!(hint.contains("updates[0]") && !hint.contains("private-option"));
    let fixed = adapt(
        &schema,
        json!({"updates":[{"quantity":"2","recipient":"123"}],
        "provider":{"private-option":true}}),
    );
    assert!(!unknown_fields(&schema, fixed.as_object().unwrap()));
    assert_eq!(fixed["updates"][0]["recipient"], "123");
    assert_eq!(fixed["updates"][0]["quantity"], 2);
    assert_eq!(fixed["provider"]["private-option"], true);
}

#[test]
fn corrections_locate_the_field_without_reflecting_input_data() {
    let schema = json!({"type":"object","additionalProperties":false,"required":["items"],
    "properties":{"items":{"type":"array","minItems":1,"items":{
        "type":"object","required":["quantity"],"properties":{
            "quantity":{"type":"integer","minimum":1,"maximum":4},
            "revision":{"type":"integer","exclusiveMinimum":0}
        }
    }}}});
    for (input, field, reason) in [
        (json!({}), "items", "required"),
        (json!({"items":[]}), "items", "at least 1"),
        (json!({"items":[{}]}), "items[0].quantity", "required"),
        (
            json!({"items":[{"quantity":"private-value"}]}),
            "items[0].quantity",
            "integer",
        ),
        (
            json!({"items":[{"quantity":"5"}]}),
            "items[0].quantity",
            "1 and 4",
        ),
        (
            json!({"items":[{"quantity":"4","revision":0}]}),
            "items[0].revision",
            "greater than 0",
        ),
        (
            json!({"items":[{"quantity":1}],"private-key":"private-value"}),
            "unknown",
            "declared",
        ),
    ] {
        let input = adapt(&schema, input);
        let hint = issue(&schema, input.as_object().unwrap()).unwrap();
        assert!(hint.contains(field) && hint.contains(reason), "{hint}");
        assert!(!hint.contains("private"), "{hint}");
    }
    let corrected = adapt(&schema, json!({"items":[{"quantity":"4"}]}));
    assert!(issue(&schema, corrected.as_object().unwrap()).is_none());
    assert!(
        jsonschema::validator_for(&schema)
            .unwrap()
            .is_valid(&corrected)
    );
}
