#[test]
fn aliases_are_encoded_as_one_segment_of_the_selected_endpoint() {
    let input = |name: &str| Input {
        model: name.into(),
        prompt: "Synthetic request".into(),
        preferred: None,
        sources: vec![],
    };
    let origin = Url::parse("https://api.example.invalid/site/v1beta/openai/").unwrap();
    let (body, _) = prepare(origin.clone(), input("models/team/été 1?x=y#z")).unwrap();
    let Body::Json(endpoint, _) = body else {
        panic!("expected JSON")
    };
    assert_eq!(
        endpoint.as_str(),
        "https://api.example.invalid/site/v1beta/models/team%2F%C3%A9t%C3%A9%201%3Fx=y%23z:generateContent"
    );
    for bad in ["models/", "models/.", "models/.."] {
        assert!(matches!(
            prepare(origin.clone(), input(bad)),
            Err(Error::InvalidInput)
        ));
    }
}
