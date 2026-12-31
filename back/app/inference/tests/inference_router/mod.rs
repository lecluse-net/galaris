use axum::response::IntoResponse;

use super::*;

#[test]
fn token_parameter_aliases_have_one_meaning_and_keep_the_public_request() {
    let body: InferenceInput = serde_json::from_value(json!({
        "llm_id": 1,
        "prompt": "Synthetic prompt",
        "purpose": "test.parity",
        "deadline_seconds": 0.125,
        "reasoning_effort": "minimal",
        "correlation_ref": "synthetic-parity-trace",
        "parameters": {"max_tokens": 64, "max_completion_tokens": 64, "temperature": 0.2},
    }))
    .unwrap();
    let id = Uuid::new_v4();
    let (request, api_request, _) = body
        .into_request(id, &HeaderMap::new())
        .unwrap_or_else(|_| panic!("Valid inference request rejected"));
    assert_eq!(request.parameters.max_output_tokens, Some(64));
    assert_eq!(request.parameters.temperature, Some(0.2));
    assert_eq!(request.parameters.additional["reasoning_effort"], "low");
    assert_eq!(request.deadline_seconds, Some(0.125));

    let mut stored = stored_request(&request, api_request, None)
        .unwrap_or_else(|_| panic!("Could not persist the inference request"));
    stored["schema_version"] = json!(NATIVE_REQUEST);
    assert_eq!(stored["correlation_ref"], "synthetic-parity-trace");
    assert_eq!(stored["reasoning_effort"], "low");
    let snapshot = public_snapshot(InferenceSnapshot {
        id,
        replay_of_id: None,
        status: super::super::store::InferenceState::Queued,
        request: stored,
        attempts: Vec::new(),
        cost: 0.0,
        revision: 1,
        deadline_at: None,
    });
    assert_eq!(snapshot.request["schema_version"], TEXT_REQUEST);
    assert_eq!(snapshot.request["prompt"], "Synthetic prompt");
    assert_eq!(snapshot.request["parameters"]["max_tokens"], 64);
    assert_eq!(snapshot.request["profile_fallback_resolved"], true);
    assert_eq!(
        snapshot.request["correlation_ref"],
        "synthetic-parity-trace"
    );
    assert!(snapshot.request.get("origin").is_none());

    let mut historical = snapshot;
    historical.request["profile_fallback"] = json!({
        "profile_id": 8, "from_llm_id": 4,
        "reason": "This inference cannot use the configured personal subscription.",
    });
    historical.request = json!({
        "frozen_public_protocol": true,
        "api_request": historical.request,
    });
    let public = public_snapshot(historical);
    assert_eq!(public.request["profile_fallback"]["profile_id"], 8);
    assert_eq!(
        public.request["profile_fallback"]["reason"],
        "primary model connection unavailable"
    );
}

#[test]
fn explicit_runtime_authority_and_conflicting_limits_are_refused() {
    for (fields, expected) in [
        (json!({"work_id": Uuid::new_v4()}), StatusCode::FORBIDDEN),
        (
            json!({"parameters": {"max_tokens": 64, "max_completion_tokens": 32}}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let mut input =
            json!({"llm_id": 1, "prompt": "Synthetic prompt", "purpose": "test.parity"});
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let body: InferenceInput = serde_json::from_value(input).unwrap();
        let error = body
            .into_request(Uuid::new_v4(), &HeaderMap::new())
            .unwrap_err();
        assert_eq!(error.into_response().status(), expected);
    }
}

#[test]
fn default_temperature_respects_explicit_sampling_controls() {
    for (parameters, expected) in [
        (json!({}), Some(0.0)),
        (json!({"temperature": null}), None),
        (json!({"top_p": 0.9}), None),
    ] {
        let body: InferenceInput = serde_json::from_value(json!({
            "llm_id": 1,
            "prompt": "Synthetic prompt",
            "purpose": "test.parity",
            "parameters": parameters,
        }))
        .unwrap();
        let (request, api, _) = body
            .into_request(Uuid::new_v4(), &HeaderMap::new())
            .unwrap_or_else(|_| panic!("Valid default sampling controls were rejected"));
        assert_eq!(request.parameters.temperature, expected);
        assert_eq!(api["parameters"], parameters);
    }
}

#[test]
fn structured_admission_requires_the_registered_schema_and_preserves_retry_policy() {
    let mut input = json!({
        "schema_version": STRUCTURED_REQUEST,
        "llm_id": 1,
        "prompt": "Synthetic condition",
        "purpose": "test.parity",
        "output_retries": 0,
        "output": {
            "contract": "galaris.process.binary-answer/v1",
            "json_schema": {
                "additionalProperties": false,
                "properties": {"decision": {"title": "Decision", "type": "boolean"}},
                "required": ["decision"],
                "title": "BinaryAnswer",
                "type": "object",
            },
        },
    });
    let headers = HeaderMap::new();
    let make_request = |input| {
        let body: InferenceInput = serde_json::from_value(input).unwrap();
        body.into_request(Uuid::new_v4(), &headers)
    };
    let (request, api, _) = make_request(input.clone())
        .unwrap_or_else(|_| panic!("Registered structured request rejected"));
    let Output::ToolJson { name, schema } = InferenceFacade::request_for_driver(&request)
        .unwrap()
        .output
    else {
        panic!("Structured request did not use an output tool");
    };
    assert_eq!(name, "final_result");
    assert_eq!(schema["properties"]["decision"], json!({"type": "boolean"}));
    assert_eq!(api["output"]["json_schema"], input["output"]["json_schema"]);

    input["output_retries"] = json!(1);
    let (_, api, _) = make_request(input.clone())
        .unwrap_or_else(|_| panic!("Explicit retry limit is supported"));
    assert_eq!(api["output_retries"], 1);
    input.as_object_mut().unwrap().remove("output_retries");
    let (_, api, _) = make_request(input.clone())
        .unwrap_or_else(|_| panic!("Default retry limit is supported"));
    assert!(api.get("output_retries").is_none());
    input["output"]["json_schema"]["properties"]["decision"]["type"] = json!("string");
    assert!(make_request(input).is_err());
}
