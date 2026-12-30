#[test]
fn event_launch_domain_signals_are_source_bound_and_payload_free() {
    let mut names: std::collections::BTreeSet<_> = SOURCES.iter().map(|(name, _)| *name).collect();
    for &fact in Fact::ALL {
        let engine = Engine::default();
        assert!(names.insert(fact.name()), "Duplicate event {}", fact.name());
        let mut rules = Vec::new();
        for level in [Level::Immediate, Level::High, Level::Normal, Level::Low] {
            let action = if level == Level::Immediate { WAKE } else { MONITOR };
            let mut rule = Rule {
                key: format!("signal.{}", rules.len()), event: fact.name().to_owned(),
                enabled: true, source: Some(fact.source().to_owned()), level, observe_only: false,
                actions: vec![action.to_owned()], connection_id: None,
            };
            assert!(compatible(&rule, action));
            assert!(!compatible(&rule, FILES));
            assert!(!compatible(&rule, if action == WAKE { MONITOR } else { WAKE }));
            rules.push(rule.clone());
            rule.source = Some("unrelated".to_owned());
            assert!(!compatible(&rule, action));
        }
        let registry = Registry::compile(1, rules, compatible).unwrap();
        engine.install(registry);
        let mut batch = Batch::new(Some(Extension(engine.clone())));
        batch.fact(fact, Uuid::new_v4());
        assert_eq!(batch.deferred.len(), 1);
        let item = &batch.deferred[0];
        assert_eq!(item["kind"], fact.name());
        assert_eq!(item["source"], fact.source());
        assert_eq!(item["branches"].as_array().unwrap().len(), 3);
        for key in ["agent", "recipient", "resource", "resource_hash", "connection"] {
            assert!(item[key].is_null());
        }
        assert_eq!(engine.0.launched.load(Ordering::Relaxed), 0);
        batch.dispatch();
        assert_eq!(engine.0.launched.load(Ordering::Relaxed), 1);
    }
}

#[test]
fn event_launch_without_database_or_scheduler() {
    let engine = Engine::default();
    let rules = serde_json::from_value(json!([
        {"key":"upload","enabled":true,"event":"file.created","level":"immediate",
            "actions":["revalidate_files","wake_dream"]},
        {"key":"slot","enabled":true,"event":"dream.slot_available","level":"immediate",
            "actions":["wake_dream"]}
    ])).unwrap();
    let registry = Registry::compile(1, rules, compatible).unwrap();
    engine.install(registry);
    let mutation = |recipient| {
        let mut batch = Batch::new(Some(Extension(engine.clone())));
        batch.record(FILE_CREATED, "file_share", Uuid::new_v4(), None, recipient);
        assert!(batch.deferred.is_empty());
        batch
    };
    drop(mutation(Some(1)));
    assert_eq!(engine.0.launched.load(Ordering::Relaxed), 0);
    // Missing socket transport fails in isolation. The wake signal still runs.
    mutation(Some(1)).dispatch();
    assert_eq!(engine.0.failed.load(Ordering::Relaxed), 1);
    assert_eq!(engine.0.launched.load(Ordering::Relaxed), 2);
    // An absent user cannot receive an invalidation.
    mutation(None).dispatch();
    engine.observe_slot(Some(true));
    engine.observe_slot(Some(true));
    assert_eq!(engine.0.launched.load(Ordering::Relaxed), 4);
    assert_eq!(engine.0.failed.load(Ordering::Relaxed), 1);
}
