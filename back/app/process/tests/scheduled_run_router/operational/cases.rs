#[test]
fn work_waits_only_identify_visible_child_runs() {
    let child = Uuid::new_v4();
    let item = json!({
        "operational_state":"WAITING","pause_reasons":[],
        "waits":[
            {"kind":"PROCESS","process_run_id":child,"process_label":"Review"},
            {"kind":"PROCESS","process_run_id":Uuid::new_v4(),"process_label":"Restricted"}
        ]
    });
    let node = Active {
        id: Uuid::new_v4(),
        node_key: "review".into(),
        status: "waiting".into(),
        context: json!({}),
        since: None,
        attempt: None,
        prompt: None,
        work_id: Some(Uuid::new_v4()),
        child_run_id: None,
        room: None,
        assignee: None,
    };
    let activity = signal(node, &json!({}), Some(&item), &[child]);
    assert_eq!(activity["kind"], "work_wait");
    assert_eq!(activity["work"]["waits"][0], item["waits"][0]);
    assert_eq!(activity["work"]["waits"][1], json!({"kind":"PROCESS"}));
}
