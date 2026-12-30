#[test]
fn retry_checkpoint_requires_receipts_and_unmodified_prefix() {
    let graph = json!({
        "schema_version":"galaris.bpmn/v2",
        "nodes":[{"id":"start","kind":"start"},{"id":"prepare","kind":"task","config":{"prompt":"Prepare"}},
            {"id":"send","kind":"tool_call"},{"id":"end","kind":"end"}],
        "flows":[{"source":"prepare","target":"send"},{"source":"send","target":"end"},
                 {"source":"start","target":"prepare"}]
    });
    let path = linear_path(&graph).unwrap();
    let mut rows = vec![
        Occurrence {
            node_key: "start".into(),
            status: "success".into(),
            has_input: false,
            completed: false,
            rejected: false,
        },
        Occurrence {
            node_key: "prepare".into(),
            status: "success".into(),
            has_input: true,
            completed: true,
            rejected: false,
        },
        Occurrence {
            node_key: "send".into(),
            status: "error".into(),
            has_input: true,
            completed: false,
            rejected: false,
        },
    ];
    assert_eq!(boundary(&path, &rows), None);
    rows[2].rejected = true;
    let index = boundary(&path, &rows).unwrap();
    assert_eq!(path[index]["id"], "send");
    rows[1].completed = false;
    assert_eq!(boundary(&path, &rows), None);
    let mut changed = graph.clone();
    changed["nodes"][1]["x"] = json!(100);
    changed["nodes"][2]["config"] = json!({"tool":"file_create"});
    assert!(compatible(&graph, &path, index, &changed));
    changed["nodes"][1]["config"]["prompt"] = json!("Changed");
    assert!(!compatible(&graph, &path, index, &changed));
    changed["flows"][1]["target"] = json!("prepare");
    assert!(linear_path(&changed).is_none());
}
