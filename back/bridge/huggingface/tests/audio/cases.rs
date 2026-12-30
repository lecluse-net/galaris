#[test]
fn hub_ids_are_data_and_cannot_override_the_audio_router() {
    use serde_json::json;
    let task = "automatic-speech-recognition";
    let id = format!("https://outside.invalid/{}\na", "é".repeat(301));
    let mappings = json!({
        "hf-inference": {"task":task,"providerId":"native","status":"offline"},
        "deepinfra": {"task":task,"providerId":id,"status":"live"},
    });
    let route = from_mapping(&mappings, "example", "modèle", None, task).unwrap();
    assert_eq!(route.model, id);
    assert_eq!(
        route.endpoint.as_str(),
        "https://router.huggingface.co/deepinfra/v1/openai/audio/transcriptions"
    );
    assert!(from_mapping(&mappings, "example", "model", Some("hf-inference"), task).is_err());
    assert!(from_mapping(&mappings, "example", "model", None, "text-to-speech").is_err());
    let native = json!([{"provider":"hf-inference","task":task,"providerId":id,"status":"live"}]);
    let route = from_mapping(&native, "example", "modèle", None, task).unwrap();
    assert!(route.native);
    assert_eq!(route.model, "example/modèle");
    assert_eq!(
        route.endpoint.as_str(),
        "https://router.huggingface.co/hf-inference/models/example/mod%C3%A8le"
    );
    let explicit = from_mapping(&native, "example", "modèle", Some("hf-inference"), task).unwrap();
    assert_eq!(explicit.model, "example/modèle:hf-inference");
    assert_eq!(explicit.endpoint, route.endpoint);
    for bad in ["../other", "team/../other", "foo/", "org/name\n"] {
        assert!(super::hub_model(bad).is_none());
    }
}
