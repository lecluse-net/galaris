use super::*;
#[test]
fn folder_tree_preserves_encoded_paths_and_cursor_scope() {
    let folder = |name: &str, delimiter: Option<&str>| Folder {
        name: name.into(),
        delimiter: delimiter.map(str::to_owned),
        selectable: true,
        role: None,
    };
    let Ok(nodes) = tree(vec![
        folder("Projects.Example", Some(".")),
        folder("Projects", Some(".")),
        folder("Envoy&AOk-s", Some("/")),
        folder("Literal/Name", None),
    ]) else {
        panic!("invalid tree")
    };
    let path = |part: &str| format!("b_{}/", URL_SAFE_NO_PAD.encode(part.as_bytes()));
    let projects = path("Projects");
    let nested = format!("{projects}{}", path("Example"));
    assert_eq!(nodes[&projects].selectable(), Some("Projects"));
    assert_eq!(nodes[&nested].selectable(), Some("Projects.Example"));
    assert_eq!(nodes[&path("Envoy&AOk-s")].name, "Envoyés");
    assert_eq!(
        nodes[&path("Literal/Name")].selectable(),
        Some("Literal/Name")
    );
    let Ok(cursor) = (Cursor {
        offset: 3,
        next: None,
        messages: true,
    })
    .encode(&projects) else {
        panic!("cursor")
    };
    assert!(Cursor::parse(&nested, Some(&cursor)).is_err());
    assert!(Cursor::parse(&projects, Some(&cursor)).is_ok_and(|c| c.messages && c.offset == 3));
}
