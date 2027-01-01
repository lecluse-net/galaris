use super::*;

#[test]
fn services_rest_uploads_preserve_transport_fields_and_reject_conflicting_bodies() {
    let mut input = json!({"method":"POST", "path":"assets", "file_uri":"fixture:opaque"});
    let (_, files) = uploads::parse(&mut input).unwrap().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].uri, "fixture:opaque");
    assert_eq!(input, json!({"method":"POST", "path":"assets"}));
    for mut invalid in [
        json!({"file_uri":"fixture:opaque","json_body":{}}),
        json!({"file_uri":"fixture:opaque","form":{"key":"value"}}),
        json!({"file_uri":"fixture:opaque","files":[{"field":"data","uri":"fixture:other"}]}),
    ] {
        assert!(matches!(uploads::parse(&mut invalid), Err(Error::Rejected)));
    }
}
