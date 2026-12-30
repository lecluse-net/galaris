#[test]
fn template_variables_keep_static_parts_and_repeated_values() {
    let template = "memo://report/{id}/part-{id}.json";
    assert!(matches(template, "memo://report/17/part-17.json"));
    assert!(!matches(template, "memo://report/17/part-18.json"));
    assert!(!matches(template, "memo://report/17/other-17.json"));
    assert!(!matches(template, "memo://report/../part-...json"));
    assert!(!matches(template, "memo://report/17/part-17.json/child"));
    assert!(allowed(Kind::Tool, "metrics", "résumer les mesures"));
}

#[test]
fn mixed_prompt_returns_public_blocks_and_keeps_unfamiliar_metadata_private() {
    let source = json!({"messages":[
        {"role":"user","content":{"type":"image","mimeType":"image/png","data":"AA==","_meta":{"private":"x"}}},
        {"role":"assistant","content":{"type":"text","text":"visible"}},
        {"role":"assistant","content":{"type":"future"}},
        {"role":"user","content":{"type":"resource","resource":{"uri":"doc://item","text":"body","_meta":"secret"}}}
    ]});
    let reply = prompt(&source).unwrap();
    assert_eq!(reply["messages"].as_array().unwrap().len(), 3);
    assert_eq!(reply["messages"][0]["content"]["data"], "AA==");
    assert_eq!(reply["messages"][1]["content"]["text"], "visible");
    assert_eq!(
        reply["messages"][2]["content"]["resource"]["uri"],
        "doc://item"
    );
    assert!(!reply.to_string().contains("_meta"));
}
