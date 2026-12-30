#[test]
fn conversation_memory_search_only_reports_items_that_fit_the_prompt() {
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let page = json!({"hits":[
        {"resource":{"uri":format!("memory://{first}"), "name":"A\"雪"}, "excerpt":"é🌱"},
        {"resource":{"uri":format!("memory://{second}"), "name":"Another note"}}
    ]});
    let expected = format!("{HEADER}memory://{first} \"A\\\"雪\\né\"\n");
    let context = render(&page, expected.chars().count()).unwrap();
    assert_eq!(context.prompt, expected);
    assert_eq!(context.trace["retrieved_count"], 2);
    assert_eq!(context.trace["memory_ids"], json!([first]));
    assert_eq!(context.trace["truncated"], true);
    let empty = render(&page, HEADER.len()).unwrap();
    assert!(empty.prompt.is_empty());
    assert_eq!(empty.trace["count"], 0);
}
