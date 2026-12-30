use super::*;
#[test]
fn project_files_keep_stable_links_and_human_names() {
    let project = descriptor("project", &json!({"id":8, "label":"Survey", "icon":"folder:green"}));
    assert_eq!(project["name"], "Survey");
    assert_eq!(project["metadata"]["icon"], "folder:green");
    assert_eq!(project["uri"], "galaris://project/8");
    for uri in ["galaris://task/8", "galaris://project_task/8"] {
        let (kind, _) = parse_path(uri).unwrap();
        let task = descriptor(kind, &json!({"id":8, "project_label":"Survey", "title":"Measure"}));
        assert_eq!(task["name"], "Survey · Measure");
        assert_eq!(task["uri"], "galaris://task/8");
    }
}

#[test]
fn rejects_mixed_package_paths_before_opening_files() {
    for uri in [
        "galaris://skill/demo/%2E%2e/SKILL.md",
        "galaris://skill/demo/a%2Fb",
        "galaris://skill/demo//file",
        "galaris://skill/demo/./file",
        "galaris://skill/demo/%00",
    ] {
        assert!(parse_path(uri).is_err());
    }
    let (_, parts) =
        parse_path("galaris://skill/personnal/3/demo/docs/intro%20guide.md").unwrap();
    assert_eq!(parts, ["personnal", "3", "demo", "docs", "intro guide.md"]);
    assert_eq!(skill_selection(&parts).unwrap(), (Some(3), Some("demo")));
    assert_eq!(skill_selection(&parts[2..]).unwrap(), (None, Some("demo")));
    assert_eq!(skill_selection(&["_category-9".into()]).unwrap(), (None, None));
}
#[test]
fn personal_owner_must_be_in_visible_catalogue() {
    let catalogue = || files::Catalogue {
        packages: vec![],
        personal_owner: Some((3, "Synthetic agent".into())),
    };
    let path = |id: &str| vec!["personnal".into(), id.to_owned()];
    assert!(skills(catalogue(), path("4"), None, false).is_err());
    let visible = skills(catalogue(), path("3"), None, false).unwrap();
    assert_eq!(visible.item["name"], "Synthetic agent");
}
#[test]
fn canonical_process_links_distinguish_external_workflows() {
    let external = descriptor("process", &json!({"workflow_id":"flow 1"}));
    assert_eq!(external["uri"], "galaris://process/flow%201");
    let native = descriptor(
        "process",
        &json!({"workflow_id":"flow 1","native_code":"sample"}),
    );
    assert_eq!(native["uri"], "galaris://processes/sample");
}
