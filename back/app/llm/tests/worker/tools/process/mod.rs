use super::*;

#[test]
fn only_navigation_descriptors_supply_process_files() {
    let mut files = BTreeSet::new();
    let file = json!({"uri":"document://selected","is_collection":false});
    let folder = json!({"uri":"document://folder","is_collection":true});
    let other = json!({"uri":"document://excerpt","is_collection":false});
    let search = json!({"hits":[{"resource":file,"excerpt":other},{"resource":folder}],"uri":"document://"});
    retrieved_files("file_search", &json!(search.to_string()), &mut files);
    assert_eq!(files, BTreeSet::from(["document://selected".to_owned()]));
    files.clear();
    retrieved_files("file_list", &json!({"entries":[file,folder]}), &mut files);
    assert_eq!(files, BTreeSet::from(["document://selected".to_owned()]));
    files.clear();
    retrieved_files("file_info", &json!(file.to_string()), &mut files);
    retrieved_files("file_search", &other, &mut files);
    retrieved_files("file_info", &json!("not a descriptor"), &mut files);
    retrieved_files("file_read", &other, &mut files);
    assert_eq!(files, BTreeSet::from(["document://selected".to_owned()]));
}
