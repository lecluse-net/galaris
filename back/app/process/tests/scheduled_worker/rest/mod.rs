use super::*;
#[test]
fn port_scripts_are_isolated_and_outputs_stay_within_the_selected_variables() {
    let task = json!({"id":"request","kind":"rest","config":{
        "preprocess":"input = data","postprocess":"data.update(output)"},"outputs":["amount"]});
    let graph =
        json!({"nodes":[task],"variables":[{"name":"amount","type":"int","nullable":false}]});
    let snapshot = json!({"definition":{"graph":graph}});
    let occurrence = Uuid::new_v4();
    let phase = |name: &str| {
        json!({"phase":name,"id":Uuid::new_v5(&occurrence,name.as_bytes()),
        "occurrence":occurrence,"phase_values":{"data":{"amount":{"type":"int","value":12}}}})
    };
    for name in ["preprocess", "postprocess"] {
        let job = phase(name);
        let request: Value =
            serde_json::from_slice(&payload(&snapshot, "request", &job).unwrap()).unwrap();
        assert_eq!(request["phase"], "activity");
        assert_eq!(request["handles"], json!({}));
        assert_eq!(request["values"]["data"]["amount"]["value"], 12);
    }
    let mut wrong = phase("preprocess");
    wrong["phase"] = json!("postprocess");
    assert!(payload(&snapshot, "request", &wrong).is_none());
    let before = json!({"amount":{"type":"int","value":12}});
    let after = json!({"amount":{"type":"int","value":13}});
    let before = before.as_object().unwrap();
    let (patch, deleted) = changes(&task, &graph, before, after.as_object().unwrap()).unwrap();
    assert_eq!(patch["amount"]["value"], 13);
    assert!(deleted.is_empty());
    assert_eq!(
        changes(&task, &graph, before, &Patch::new()).unwrap().1,
        ["amount"]
    );
    assert!(
        changes(
            &task,
            &graph,
            before,
            json!({"another":{"type":"int","value":6}})
                .as_object()
                .unwrap()
        )
        .is_none()
    );
}
