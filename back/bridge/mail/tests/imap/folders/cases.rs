#[test]
fn commands_follow_the_list_delimiter_and_protect_special_mailboxes() {
    let folders = ["INBOX", "Projects", "Projects.A", "Projects.Z"]
        .map(|name| Folder {
            name: name.into(),
            role: (name == "INBOX").then_some("inbox"),
            delimiter: Some(".".into()),
            selectable: true,
        });
    let plan = |input| serde_json::from_value::<Edit>(input).unwrap().plan(&folders);
    use serde_json::json;
    assert_eq!(plan(json!({"action":"create","parent":"Projects","name":"B"})).unwrap().request, "CREATE \"Projects.B\"");
    assert_eq!(plan(json!({"action":"delete","source":"Projects.Z"})).unwrap().request, "DELETE \"Projects.Z\"");
    let leaf = "x".repeat(4097);
    assert_eq!(
        plan(json!({"action":"rename","source":"Projects","name":leaf}))
            .unwrap()
            .target,
        Some(leaf)
    );
    for invalid in [
        json!({"action":"create","name":"Bad.name"}),
        json!({"action":"create","name":"Foo\r\nA4 LOGOUT"}),
        json!({"action":"create","parent":"Projects","name":"A"}),
        json!({"action":"rename","source":"Projects","parent":"Projects.A","name":"Loop"}),
        json!({"action":"delete","source":"INBOX"}),
        json!({"action":"delete","source":"Projects"}),
    ] { assert!(plan(invalid).is_err()); }
}
