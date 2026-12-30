use super::*;

#[test]
fn large_registries_preserve_order_and_count_storage_characters() {
    let mut rules = Vec::new();
    for index in 0..129 {
        rules.push(Rule {
            key: format!("rule {index}"),
            event: "file.created".to_owned(),
            enabled: true,
            level: Level::High,
            actions: (0..17).map(|id| format!("action {id}")).collect(),
            source: None,
            connection_id: None,
            observe_only: false,
        });
    }
    rules[128].key = "é".repeat(80);
    let registry = Registry::compile(1, rules.clone(), |_, _| true).unwrap();
    let routes: Vec<_> = registry.routes("file.created", "project").collect();
    assert_eq!(routes.len(), 129 * 17);
    let (index, last, action) = routes.last().unwrap();
    assert_eq!(
        (*index, last.key.as_str(), *action),
        (128, "é".repeat(80).as_str(), "action 16")
    );
    rules[128].key.push('x');
    assert!(Registry::compile(2, rules, |_, _| true).is_err());
}

#[test]
fn event_launch_requires_an_explicit_level_and_isolates_direct_errors() {
    let mut value = serde_json::json!({"key":"r","event":"file.created","enabled":true,
        "source":"project","actions":["refresh","wake"]});
    for invalid in [serde_json::Value::Null, serde_json::json!("urgent")] {
        value["level"] = invalid;
        assert!(serde_json::from_value::<Rule>(value.clone()).is_err());
    }
    value["level"] = "immediate".into();
    let rule: Rule = serde_json::from_value(value).unwrap();
    let registry = Registry::compile(1, vec![rule.clone()], |_, _| true).unwrap();
    assert!(Registry::compile(1, vec![rule.clone()], |_, a| a == "wake").is_err());
    assert_eq!(registry.routes("file.created", "agent").count(), 0);
    let mut pending = Direct::default();
    for (_, r, action) in registry.routes("file.created", "project") {
        assert_eq!(r.level.priority(), None);
        pending.push(action);
    }
    let mut calls = vec![];
    assert_eq!(
        pending.dispatch(|a| {
            calls.push(a);
            if a == "refresh" { Err(()) } else { Ok(()) }
        }),
        1
    );
    assert_eq!(calls, ["refresh", "wake"]);
    assert!(Registry::compile(2, vec![rule.clone(), rule], |_, _| true).is_err());
}
