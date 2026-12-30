#[test]
fn viewer_query_uses_the_last_positive_integer_like_the_room_assertion() {
    assert_eq!(agent_id("agent_id=3&agent_id=oops"), None);
    assert_eq!(agent_id("agent_id=1__2"), None);
    assert_eq!(agent_id("agent_id=-1"), None);
    assert_eq!(agent_id("agent_id=0"), None);
    assert_eq!(agent_id("agent_id=0&agent%5Fid=+%2B1_２+"), Some(12));
    assert!(agent_id("agent_id=99999999999999").unwrap() > i32::MAX as u32);
}
