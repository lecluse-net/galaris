use super::*;

#[test]
fn runtime_names_are_bounded_stable_and_separate_homonyms() {
    let mut occupied = BTreeSet::new();
    assert_eq!(name("notes", "generic", "notes", &mut occupied), "notes");
    let renamed = name("notes", "personal", "1", &mut occupied);
    let mut same = BTreeSet::from(["notes".to_owned()]);
    assert_eq!(renamed, name("notes", "personal", "1", &mut same));
    assert_ne!(renamed, name("notes", "personal", "2", &mut occupied));
    assert!(name(&"a".repeat(100), "generic", "long", &mut occupied).len() <= 40);
}
