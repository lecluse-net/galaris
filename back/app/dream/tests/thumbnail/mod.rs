use super::*;
#[test]
fn submitted_html_and_persisted_content_are_part_of_the_cache_key() {
    let id = Uuid::new_v4();
    let key = document_thumbnail(id, "hash", "<p>First</p>");
    assert_eq!(key, document_thumbnail(id, "hash", "<p>First</p>"));
    assert_ne!(key, document_thumbnail(id, "hash", "<p>Second</p>"));
    assert_ne!(key, document_thumbnail(id, "other", "<p>First</p>"));
    assert!(document_path(id, key).ends_with(format!("{id}/{key}.webp")));
}
