#[test]
fn human_admission_deduplicates_resources_after_html_decoding() {
    let scope = admitted_scope(
        Uuid::new_v4(),
        "<p>docs://item?a&amp;b docs://item?a&amp;b</p>",
        2,
    )
    .unwrap();
    assert_eq!(scope["grants"].as_array().unwrap().len(), 1);
    assert_eq!(scope["grants"][0]["target"], "docs://item?a&b");
    assert_eq!(scope["revision"], 2);
}
