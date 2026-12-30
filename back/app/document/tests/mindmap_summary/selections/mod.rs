use super::*;

#[test]
fn large_maps_keep_order_and_selectors_reject_cycles_and_root_removal() {
    let mut nodes = vec![json!({"id":"root","parent":null,"title":"Root"})];
    for i in 1..=2001 {
        let parent = if i == 1 {
            "root".to_owned()
        } else {
            (i - 1).to_string()
        };
        nodes.push(json!({"id":i.to_string(),"parent":parent,"title":"a".repeat(501)}));
    }
    let source = json!({"version":1,"nodes":nodes}).to_string();
    let body = "<p>A note</p>";
    let source = replace(&source, "2001/body_html", body, false).unwrap();
    assert_eq!(read(&source, "2001/body_html").unwrap().0, body);
    let all: Value = serde_json::from_str(&read(&source, "/nodes").unwrap().0).unwrap();
    assert_eq!(all["nodes"][2001]["has_body"], true);
    assert!(all["nodes"][2001].get("body_html").is_none());
    for command in [
        json!({"operation":"remove","node_id":"root"}),
        json!({"operation":"move","node_id":"1","parent_id":"2001"}),
    ] {
        assert!(replace(&source, "/nodes", &json!([command]).to_string(), true).is_err());
    }
    let operations = json!([
        {"operation":"add","node_id":"x","parent_id":"1","title":"Other"},
        {"operation":"edit","node_id":"x","checked":true},
        {"operation":"move","node_id":"x","parent_id":"root","index":0},
        {"operation":"remove","node_id":"1"}
    ]);
    let source = replace(&source, "/nodes", &operations.to_string(), true).unwrap();
    let all: Value = serde_json::from_str(&read(&source, "/nodes").unwrap().0).unwrap();
    assert_eq!(all["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(all["nodes"][1]["checked"], true);
}
