use super::*;
#[test]
fn exact_totals_before_projection_and_stable_pages() {
    let content =
        r#"{"a/b":[{"v":0.123456789012345678901234567890123456789},{"v":0.2},{"v":null},{}]}"#;
    let mut q = json!({"path":"/a~1b","fields":["/v"],"limit":1,"sort":[{"path":"/v","descending":true}],
       "aggregates":[{"name":"total","path":"/v","op":"sum"},{"name":"mean","path":"/v","op":"avg"}]});
    let first = execute(content, &q).unwrap();
    assert_eq!(
        first["aggregates"]["total"],
        json!({"value":"0.323456789012345678901234567890123456789","present":3,"missing":1,"null":1,"encoding":"decimal"})
    );
    assert_eq!(
        first["items"][0],
        json!({"json_pointer":"/a~1b/1","value":{"/v":0.2}})
    );
    q["offset"] = first["next_offset"].clone();
    let next = execute(content, &q).unwrap();
    assert_eq!(next["aggregates"], first["aggregates"]);
    assert_eq!(next["items"][0]["json_pointer"], "/a~1b/0");
    q["filters"] = json!([{"path":"/v","op":"exists","value":true}]);
    assert_eq!(execute(content, &q).unwrap()["matched_rows"], 3);
    assert!(execute(r#"{"a/b":[{"v":false}]}"#, &q).is_err());
}
#[test]
fn byte_pages_and_decimal_rounding() {
    let source = format!("{}[42]{}", "[".repeat(150), "]".repeat(150));
    let leaf = execute(&source, &json!({"path":"/0".repeat(150)})).unwrap();
    assert_eq!(leaf["items"][0]["value"], 42);
    let q = json!({"aggregates":[{"op":"avg","path":"","name":"a"}]});
    assert_eq!(
        execute("[1,1,0]", &q).unwrap()["aggregates"]["a"]["value"],
        "0.6666666666666666666666666666666667"
    );
    let s = "x".repeat(80_001);
    let source = json!([s, s]).to_string();
    let page = execute(&source, &json!({})).unwrap();
    assert_eq!(page["byte_limited"], false);
    assert!(page["next_offset"].is_null());
    assert_eq!(page["items"][1]["value"], s);
    let first = execute(&source, &json!({"limit":1})).unwrap();
    assert_eq!(first["next_offset"], 1);
    assert_eq!(
        execute(&source, &json!({"offset":1})).unwrap()["items"][0]["value"],
        s
    );
}
