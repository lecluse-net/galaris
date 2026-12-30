#[test]
fn personal_workspace_folder_shares_use_complete_path_components() {
    let keys = targets("Sales/Orders/A.pdf", false);
    assert!(keys.contains(&("file_folder", "Sales".into())));
    assert!(!keys.contains(&("file_folder", "Sale".into())));
    assert!(!keys.contains(&("file", "Sales".into())));
    assert!(canonical("Sales/%2E%2E/Private").is_err());
}
