#[test]
fn long_document_app_preserves_independent_dataset_declarations() {
    use crate::core::editorial::fragment::{Profile, parse_fragment};
    let mut html = format!("<section>{}</section>", "a".repeat(2_000_001));
    for n in 0..11 {
        html.push_str(&format!(
            "<div data-dataset=\"data://{}\" data-dataset-alias=\"series{n}\"></div>",
            Uuid::new_v4()
        ));
    }
    let fragment = parse_fragment(&html, Profile::Document).unwrap();
    let items = declarations(&fragment, false).unwrap();
    assert_eq!(items.len(), 11);
    assert_eq!(items.last().unwrap().alias, "series10");
    assert!(declarations(&fragment, true).is_err());
}
