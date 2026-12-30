#[test]
fn repository_preview_skips_web_dependencies_but_keeps_shared_links() {
    let url = "https://cdn.example.invalid/library.js";
    let html = format!(r#"<html><script src="{url}"></script></html>"#);
    for text in [html.clone(), format!("```html\n{html}\n```"), format!("~~~html\n{html}\n~~~")] {
        assert!(preview_references(true, &text, None).is_empty());
        assert_eq!(preview_references(true, &format!("{text}\n\n[Link]({url})"), None), [url]);
        assert_eq!(preview_references(false, &text, Some(serde_json::json!([url]))), [url]);
    }
}

#[test]
fn repository_preview_matches_all_distinct_exact_references() {
    let uri = "console://team/alpha/";
    assert!(in_preview("See [repo](Console://team/%61lpha/).", uri));
    assert!(!in_preview("See console://team/alpha/sub/", uri));
    assert!(!in_preview(
        "https://example.invalid/console://team/alpha/",
        uri
    ));
    let before = (1..=8)
        .map(|id| format!("console://other/{id} "))
        .collect::<String>();
    assert!(in_preview(&format!("{before}{uri}"), uri));
    assert_eq!(
        preview_references(true, &format!("{before}{uri} {uri}"), None).len(),
        9
    );
    assert!(in_preview(
        &format!("{}{uri}", "console://other/ ".repeat(9)),
        uri
    ));
}
