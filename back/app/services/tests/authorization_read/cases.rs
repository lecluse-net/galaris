#[test]
fn service_skill_approval_distinguishes_shared_and_private_creation_without_disclosing_content() {
    let titles = Titles {
        create_file: "Private document",
        create_service_skill: "Shared skill",
        set_harness: "",
        reset_harness: "",
        agents: "",
        list: "",
        members: "",
    };
    let path = "galaris://skill/service-synthetic/SKILL.md";
    let skill = DirectoryApprovalInput::CreateFile(serde_json::json!({
        "path":path, "content":"Synthetic private payload"
    }));
    let document = DirectoryApprovalInput::CreateFile(serde_json::json!({
        "path":"data://", "name":"Measurements", "content":"[42]"
    }));
    let text = DirectoryApprovalInput::CreateFile(serde_json::json!({
        "path":"document://", "name":"Shell survey", "content":"<p>Synthetic private content.</p>"
    }));
    let data_alias = DirectoryApprovalInput::CreateFile(serde_json::json!({
        "path":"document://", "document_format":"data", "content":"[]"
    }));
    for (input, title, preview) in [
        (skill, "Shared skill", path),
        (document, "Private document", "data:// · Measurements"),
        (text, "Private document", "document:// · Shell survey"),
        (data_alias, "Private document", "data:// · Dataset"),
    ] {
        let shared = input.service_skill().is_some();
        assert_eq!(titles.for_read(Action::CreateFile, shared), title);
        assert!(titles.matches(Action::CreateFile, &title.to_lowercase(), shared));
        assert_eq!(preview_change(&input).as_deref(), Some(preview));
    }
}
