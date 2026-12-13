use super::{Users, transport::parse_reply};
use serde_json::json;

#[test]
fn friend_and_group_directory_merges_real_ids_and_excludes_the_current_bot() {
    let mut users = Users::new("700", "");
    users.extend(json!([
        {"user_id":42, "nickname":"Former"},
        {"user_id":"700","nickname":"Bot"}
    ])).unwrap();
    users.extend(json!([
        {"user_id":"42", "card":"Beta", "remark":"other"},
        {"user_id":"alpha", "remark":"Alpha"}
    ])).unwrap();
    assert_eq!(users.sorted(), vec![("alpha".to_owned(),"Alpha".to_owned()),("42".to_owned(),"Beta".to_owned())]);
    let mut filtered = Users::new("700", "STRASSE");
    filtered.extend(json!([{"user_id":"unit", "nickname":"Straße"}, {"user_id":42}])).unwrap();
    assert_eq!(filtered.sorted(), vec![("unit".to_owned(), "Straße".to_owned())]);
}

#[test]
fn failed_and_out_of_order_replies_are_not_empty_directories() {
    let ok = br#"{"nonce":"current","response":{"status":"ok","retcode":0,"data":[]}}"#;
    assert_eq!(parse_reply(ok, "current"), Some(json!([])));
    assert!(parse_reply(ok, "old").is_none());
    assert!(parse_reply(br#"{"nonce":"current","response":{"status":"failed","retcode":1,"data":[]}}"#, "current").is_none());
}

#[test]
fn decrypts_a_synthetic_python_hub_reply_with_the_directory_key_only() {
    use crate::core::params::crypto::Encryption;
    let master = Encryption::from_master_key(Some("synthetic onebot directory key fixture"), false).unwrap();
    let packet = "gAAAAABrHY_SrkOI5gnTPjJMBN34MdzY8SYO7K_-9wF3hRLH88q4rEHU9RInu2fo9nMSlYSRVKxxTa8Rr-HyQ14AB4LvPQGk-lr-8HReM5blzpum1U_aZVcKA4gHhE_x43XvjCVKaSknqvxXgM6aQqO5CLe-Q5p3Vax2JBnsDLDyLPnuugqPZCcw-lKG5GWT_Mse018oK30s";
    assert!(master.decrypt(packet).is_err());
    let plain = super::transport::cipher(&master).unwrap().decrypt(packet).unwrap();
    assert_eq!(parse_reply(&plain, "sample"), Some(json!([{"user_id":700}])));
}
