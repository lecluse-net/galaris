use super::*;

#[test]
fn categories_describe_the_failure_instead_of_the_transport_envelope() {
    let cases = [
        (
            "{'schema': 'galaris.tool-error/v1', 'error': 'Execution failed'}",
            Kind::Tool,
            "ToolError",
            "tool_runtime",
        ),
        (
            r#"{"schema":"galaris.tool-error/v1","error":"request failed","other":"timeout"}"#,
            Kind::Tool,
            "ToolError",
            "tool_runtime",
        ),
        (
            r#"{'extra': {'error': 'timeout'}, 'schema': 'galaris.tool-error/v1', 'error': "can't query the provider"}"#,
            Kind::Tool,
            "ToolError",
            "tool_runtime",
        ),
        (
            "Reasoning pattern repeated",
            Kind::Llm,
            "ReasoningDegenerationError",
            "model_output",
        ),
        (
            "the Responses stream ended before its terminal event",
            Kind::Llm,
            "LLMCallError",
            "protocol",
        ),
        (
            "HTTP 403 Forbidden",
            Kind::Tool,
            "HTTPStatusError",
            "permission",
        ),
        (
            "Error code: 429 - provider request rejected",
            Kind::Llm,
            "LLMCallError",
            "rate_limit",
        ),
        (
            r#"{"status_code":503,"message":"request failed"}"#,
            Kind::Llm,
            "LLMCallError",
            "unavailable",
        ),
        (
            "HTTPS resource resolves to a non-public network",
            Kind::Tool,
            "RecoverableToolError",
            "permission",
        ),
        (
            "timeout while connecting",
            Kind::Tool,
            "ReadTimeout",
            "timeout",
        ),
    ];
    for (error_message, kind, error_type, expected) in cases {
        assert_eq!(
            category(&FailureEvent {
                error_message,
                kind,
                error_type,
                ..Default::default()
            }),
            expected
        );
    }
    let error = FailureEvent {
        category: Some("review_policy"),
        error_message: "Timed out",
        error_code: Some("permission_denied"),
        ..Default::default()
    };
    assert_eq!(category(&error), "review_policy");
    assert_eq!(
        category(&FailureEvent {
            category: None,
            ..error
        }),
        "permission"
    );
}

#[test]
fn version_two_fingerprint_matches_the_python_unicode_wire_representation() {
    let event = FailureEvent {
        idempotency_key: "synthetic",
        error_message: "  CAFÉ 🧪\n12345\tabcdefabcdabcdef 123e4567-e89b-42d3-a456-426614174000 Référence d’erreur : 1234abcd56 ",
        error_type: "ErreurDélai",
        error_code: Some("504"),
        driver_code: Some("internal"),
        provider_code: Some("synth"),
        model_code: Some("exemple"),
        ..Default::default()
    };
    let expected = "a262e0b1c626057ce05635e224bab0bd711643826c59b6bf99ebae9d66082829";
    assert_eq!(
        fingerprint(&event, &category(&event), event.error_message),
        expected
    );
    assert_eq!(
        fingerprint(
            &event,
            "timeout",
            "café 🧪 99999 F00DBEEFDEADBEEF 123e4567-e89b-42d3-a456-426614174001 référence d’erreur: 8765abcd"
        ),
        expected,
    );
    assert_ne!(
        fingerprint(&event, "permission", event.error_message),
        expected
    );
    assert_ne!(fingerprint(&event, "timeout", "other failure"), expected);
}

#[test]
fn trace_redacts_nested_secrets_and_keeps_stable_bytes() {
    let payload = json!({
        "message": "http://synthetic-user:synthetic-pass@example.invalid/path?token=synthetic-query",
        "args": [{
            "api-key": "synthetic-key",
            "body": "Bearer synthetic-auth",
            "label": "literal",
        }],
        "other": "password='synthetic password'",
        "raw": r#"{"authorization":["synthetic-headers"],"status":503}"#,
    });
    let data = trace(payload.as_object().unwrap().clone());
    let rendered = data.payload.to_string();
    assert!(!rendered.contains("synthetic"), "{rendered}");
    assert_eq!(data.payload["args"][0]["label"], "literal");
    assert_eq!(data.payload["args"][0]["api-key"], "[REDACTED]");
    let response: Value = serde_json::from_str(data.payload["raw"].as_str().unwrap()).unwrap();
    assert_eq!(response["authorization"], "[REDACTED]");
    assert_eq!(response["status"], 503);
    assert_eq!(data.bytes as usize, rendered.len());
    assert_eq!(data.hash, hash(rendered.as_bytes()));
    assert_eq!(
        data.redacted.iter().map(String::as_str).collect::<Vec<_>>(),
        [
            "$.args[0].api-key",
            "$.args[0].body",
            "$.message",
            "$.other",
            "$.raw.authorization"
        ],
    );
    assert!(data.truncated.is_empty());
}

#[test]
fn oversized_trace_has_a_strict_encoded_size_limit() {
    let payload = json!({"blob": "\"🧪\n".repeat(TRACE_MAX_BYTES / 4)});
    let data = trace(payload.as_object().unwrap().clone());
    assert_eq!(data.payload["trace_truncated"], true);
    assert_eq!(data.truncated, ["$"]);
    assert!((data.bytes as usize) <= TRACE_MAX_BYTES);
}
