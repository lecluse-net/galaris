use super::{Users, transport::parse_reply};
use serde_json::json;

#[test]
fn friend_and_group_directory_merges_real_ids_and_excludes_the_current_bot() {
    let mut users = Users::new("700", "");
    users
        .extend(json!([
            {"user_id":42, "nickname":"Former"},
            {"user_id":"700","nickname":"Bot"}
        ]))
        .unwrap();
    users
        .extend(json!([
            {"user_id":"42", "card":"Beta", "remark":"other"},
            {"user_id":"alpha", "remark":"Alpha"}
        ]))
        .unwrap();
    assert_eq!(
        users.sorted(),
        vec![
            ("alpha".to_owned(), "Alpha".to_owned()),
            ("42".to_owned(), "Beta".to_owned())
        ]
    );
    let mut filtered = Users::new("700", "STRASSE");
    filtered
        .extend(json!([{"user_id":"unit", "nickname":"Straße"}, {"user_id":42}]))
        .unwrap();
    assert_eq!(
        filtered.sorted(),
        vec![("unit".to_owned(), "Straße".to_owned())]
    );
}

#[test]
fn failed_and_out_of_order_replies_are_not_empty_directories() {
    let ok = json!({"echo":"current","status":"ok","retcode":0,"data":[]});
    assert_eq!(parse_reply(ok.clone(), "current"), Some(json!([])));
    assert!(parse_reply(ok, "old").is_none());
    assert!(
        parse_reply(
            json!({"echo":"current","status":"failed","retcode":1,"data":[]}),
            "current"
        )
        .is_none()
    );
}
