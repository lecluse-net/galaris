use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
#[test]
fn onebot_file_responses_obey_the_callers_limit_and_match_the_receipt() {
    let large = vec![b'x'; 4 * 1024 * 1024 + 1];
    let reply = json!({"base64":STANDARD.encode(&large),"file_size":large.len()});
    assert_eq!(
        decode(&reply, "attachment", large.len() as u64).unwrap(),
        large
    );
    assert!(decode(&reply, "attachment", large.len() as u64 - 1).is_none());
    assert_eq!(
        decode(&json!({"base64":"","file_size":0}), "empty", 1),
        Some(vec![])
    );
    let reply = json!({"base64":"YWJj","file_size":"3","file_id":"attachment"});
    assert_eq!(decode(&reply, "attachment", 3).unwrap(), b"abc");
    assert!(decode(&reply, "attachment", 2).is_none());
    assert!(decode(&reply, "other", 3).is_none());
    for malformed in [
        json!({"file":"folder/file","url":"https://example.invalid/item"}),
        json!({"base64":"base64://YWJj","file_size":4}),
        json!({"base64":"!"}),
    ] {
        assert!(decode(&malformed, "attachment", 4).is_none());
    }
}
