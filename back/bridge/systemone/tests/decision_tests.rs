use std::{collections::BTreeMap, time::Duration};

use axum::{
    Json, Router,
    extract::{OriginalUri, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    routing::post,
};
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::mpsc, task::JoinHandle};

use super::{DecisionError, DecisionEvidence, DecisionFailure, Protocol};
use crate::app::{
    inference::decision::{
        DecisionQuestions, DecisionRequest, DecisionUsage, DecisionValidationError,
    },
    inference::transport::provider_transport,
};

async fn decide(
    transport: &rig_reqwest::ReqwestClient,
    base_url: &str,
    key: &str,
    request: DecisionRequest<'_>,
) -> Result<super::ProviderDecisionResponse, DecisionError> {
    super::decide(Protocol::OpenRouter, transport, base_url, key, request).await
}

const MODEL: &str = "fixture/decision";
const INSTRUCTION: &str = "Apply the supplied decision criteria.";
const PROMPT: &str = "Choisis une réponse pour l’échantillon.";
const API_KEY: &str = "synthetic-openrouter-key";

type Capture = (String, HeaderMap, Value);

struct Fixture {
    base: String,
    requests: mpsc::UnboundedReceiver<Capture>,
    task: JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn fixture(status: StatusCode, response_headers: HeaderMap, body: Vec<u8>) -> Fixture {
    type TestState = (
        mpsc::UnboundedSender<Capture>,
        StatusCode,
        HeaderMap,
        Vec<u8>,
    );

    async fn receive(
        State((captured, status, reply_headers, body)): State<TestState>,
        OriginalUri(uri): OriginalUri,
        headers: HeaderMap,
        Json(request): Json<Value>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let _ = captured.send((uri.path().to_owned(), headers, request));
        (status, reply_headers, body)
    }

    let (sender, requests) = mpsc::unbounded_channel();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().route("/{*path}", post(receive)).with_state((
        sender,
        status,
        response_headers,
        body,
    ));
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Fixture {
        base,
        requests,
        task,
    }
}

fn questions() -> DecisionQuestions {
    serde_json::from_value(json!({
        "dispatch": {
            "instructions":"Choose the permitted route.",
            "criteria":{"EXEC:standard":"Routine","EXEC:high":"Demanding"},
        },
        "language": {"type":"choice","instructions":"Choose a language.","criteria":{"fr":"French"}},
    }))
    .unwrap()
}

fn response() -> Value {
    json!({
        "id":"or_decision_synthetic",
        "model":"fixture/effective-decision",
        "answers":{
            "dispatch":{
                "type":"choice",
                "choice":"EXEC:high",
                "confidence":0.76,
                "probabilities":{"EXEC:standard":0.24,"EXEC:high":0.76},
            },
            "language":{"choice":"fr"},
        },
        "usage":{"input_tokens":42,"output_tokens":3,"cost":0.0002},
    })
}

fn request(questions: &DecisionQuestions) -> DecisionRequest<'_> {
    DecisionRequest {
        model: MODEL,
        system_prompt: INSTRUCTION,
        prompt: PROMPT,
        questions,
        timeout: Some(Duration::from_secs(5)),
    }
}

#[tokio::test]
async fn systemone_preserves_choices_and_can_use_a_key_or_an_anonymous_endpoint() {
    let data = json!({
        "model":"fixture-version",
        "answers":{
            "dispatch":{"type":"choice", "choice":"EXEC:high", "confidence":0.65,
                        "probabilities":{"EXEC:standard":0.15,"EXEC:high":0.85}},
            "language":{"type":"choice","choice":"fr","confidence":1.0}
        },
        "usage":{"input_tokens":125,"output_tokens":0,"truncated":false,"truncated_questions":[]},
        "routing":{"model":"fixture-checkpoint"}
    });
    let transport = provider_transport().unwrap();
    let questions = questions();
    for (suffix, key) in [
        ("", ""),
        ("/v1/", "test-key"),
        ("/v1/systemone", "test-key"),
    ] {
        let mut provider = fixture(
            StatusCode::OK,
            HeaderMap::new(),
            serde_json::to_vec(&data).unwrap(),
        )
        .await;
        let url = format!("{}/prefix{suffix}", provider.base);
        let response = super::decide(
            Protocol::SystemOne,
            &transport,
            &url,
            key,
            request(&questions),
        )
        .await
        .unwrap();
        let (path, headers, body) = provider.requests.try_recv().unwrap();
        assert_eq!(path, "/prefix/v1/systemone");
        assert_eq!(
            headers
                .get(header::AUTHORIZATION)
                .map(|h| h.to_str().unwrap()),
            (!key.is_empty()).then_some("Bearer test-key")
        );
        assert_eq!(body["model"], MODEL);
        assert_eq!(body["state"], format!("{INSTRUCTION}\n\n{PROMPT}"));
        assert_eq!(body["questions"], json!(questions));
        assert_eq!(response.answers["dispatch"].confidence, Some(0.65));
        assert_eq!(
            response.answers["dispatch"].probabilities.as_ref().unwrap()["EXEC:high"],
            0.85
        );
        assert_eq!(response.usage.input_tokens, 125);
        assert_eq!(response.usage.cost, None);
    }
}

#[tokio::test]
async fn systemone_keeps_valid_choices_and_usage_when_input_is_partial() {
    let transport = provider_transport().unwrap();
    let questions = questions();
    for flags in [
        json!({"truncated":true}),
        json!({"state_tokens_dropped":1}),
        json!({"truncated_questions":["dispatch"]}),
        json!({"options":{"dispatch":{"total":2,"distinct":1}}}),
    ] {
        let mut data = response();
        data["usage"]
            .as_object_mut()
            .unwrap()
            .extend(flags.as_object().unwrap().clone());
        let provider = fixture(
            StatusCode::OK,
            HeaderMap::new(),
            serde_json::to_vec(&data).unwrap(),
        )
        .await;
        let reply = super::decide(
            Protocol::SystemOne,
            &transport,
            &provider.base,
            "",
            request(&questions),
        )
        .await
        .unwrap();
        assert_eq!(reply.answers["dispatch"].choice, "EXEC:high");
        assert_eq!(reply.usage.input_tokens, 42);
        assert_eq!(reply.usage.cost, Some(0.0002));
    }
}

#[tokio::test]
async fn sends_specialized_wire_and_preserves_provider_evidence() {
    let mut provider = fixture(
        StatusCode::OK,
        HeaderMap::new(),
        serde_json::to_vec(&response()).unwrap(),
    )
    .await;
    let transport = provider_transport().unwrap();
    let questions = questions();
    let base_url = format!("{}/api/v1/", provider.base);
    let reply = decide(&transport, &base_url, API_KEY, request(&questions))
        .await
        .unwrap();
    let (path, headers, sent) = provider.requests.try_recv().unwrap();
    assert_eq!(path, "/api/alpha/decisions");
    assert_eq!(
        headers[header::AUTHORIZATION],
        "Bearer synthetic-openrouter-key"
    );
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(
        sent,
        json!({
            "model":"fixture/decision",
            "state":format!("{INSTRUCTION}\n\n{PROMPT}"),
            "questions":{
                "dispatch":{
                    "type":"choice","instructions":"Choose the permitted route.",
                    "criteria":{"EXEC:standard":"Routine","EXEC:high":"Demanding"},
                },
                "language":{"type":"choice","instructions":"Choose a language.","criteria":{"fr":"French"}},
            },
        }),
    );
    assert_eq!(reply.id.as_deref(), Some("or_decision_synthetic"));
    assert_eq!(reply.usage.input_tokens, 42);
    assert_eq!(reply.usage.output_tokens, 3);
    assert_eq!(reply.usage.cost, Some(0.0002));
    assert_eq!(
        serde_json::to_value(reply.into_result()).unwrap(),
        json!({
            "schema_version":"galaris.decision-result/v1",
            "model":"fixture/effective-decision",
            "source":"specialized",
            "fallback_reason":null,
            "answers":{
                "dispatch":{
                    "type":"choice","choice":"EXEC:high","confidence":0.76,
                    "probabilities":{"EXEC:standard":0.24,"EXEC:high":0.76},
                },
                "language":{"type":"choice","choice":"fr","confidence":null,"probabilities":null},
            },
        }),
    );
}

#[tokio::test]
async fn invalid_questions_and_endpoints_do_not_send_requests() {
    let mut provider = fixture(StatusCode::OK, HeaderMap::new(), Vec::new()).await;
    let transport = provider_transport().unwrap();
    let mut invalid = questions();
    invalid.get_mut("dispatch").unwrap().criteria.clear();
    let oversized: BTreeMap<String, String> = (0..256)
        .map(|index| (index.to_string(), "Synthetic".to_owned()))
        .collect();
    let mut oversized_question = questions();
    oversized_question.get_mut("dispatch").unwrap().criteria = oversized;
    request(&oversized_question).validate().unwrap();
    for (questions, error) in [
        (
            DecisionQuestions::new(),
            DecisionValidationError::MissingQuestions,
        ),
        (invalid, DecisionValidationError::InvalidQuestion),
    ] {
        assert_eq!(
            decide(&transport, &provider.base, API_KEY, request(&questions)).await,
            Err(DecisionError::InvalidRequest(error)),
        );
    }
    let questions = questions();
    let endpoint = super::decision_endpoint(
        Protocol::OpenRouter,
        &format!("{}?query=value#fragment", provider.base),
    )
    .unwrap();
    assert_eq!(endpoint.query(), Some("query=value"));
    assert_eq!(endpoint.fragment(), None);
    for base in [
        provider.base.replacen("http://", "http://actor:secret@", 1),
        "file:///provider".to_owned(),
    ] {
        assert!(matches!(
            super::decision_endpoint(Protocol::OpenRouter, &base),
            Err(DecisionError::Configuration(_))
        ));
        assert!(matches!(
            decide(&transport, &base, API_KEY, request(&questions)).await,
            Err(DecisionError::Configuration(_)),
        ));
    }
    assert!(matches!(
        decide(
            &transport,
            &provider.base,
            "invalid\nkey",
            request(&questions)
        )
        .await,
        Err(DecisionError::Configuration(_)),
    ));
    let mut expired = request(&questions);
    expired.timeout = Some(Duration::ZERO);
    assert_eq!(
        decide(&transport, &provider.base, API_KEY, expired).await,
        Err(DecisionError::InvalidRequest(
            DecisionValidationError::InvalidTimeout
        )),
    );
    assert!(provider.requests.try_recv().is_err());
}

#[tokio::test]
async fn differentiates_access_refusal_recoverable_status_and_invalid_payload() {
    let transport = provider_transport().unwrap();
    let questions = questions();
    for (status, expected) in [
        (
            StatusCode::UNAUTHORIZED,
            DecisionError::AccessDenied(StatusCode::UNAUTHORIZED),
        ),
        (
            StatusCode::PAYMENT_REQUIRED,
            DecisionError::AccessDenied(StatusCode::PAYMENT_REQUIRED),
        ),
        (
            StatusCode::FORBIDDEN,
            DecisionError::AccessDenied(StatusCode::FORBIDDEN),
        ),
        (
            StatusCode::TOO_MANY_REQUESTS,
            DecisionError::Unavailable(DecisionFailure::HttpStatus(StatusCode::TOO_MANY_REQUESTS)),
        ),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            DecisionError::Unavailable(DecisionFailure::HttpStatus(
                StatusCode::SERVICE_UNAVAILABLE,
            )),
        ),
        (
            StatusCode::OK,
            DecisionError::Unavailable(DecisionFailure::InvalidResponse),
        ),
    ] {
        // Status classification cannot depend on the response body being JSON.
        let mut provider = fixture(status, HeaderMap::new(), b"invalid body".to_vec()).await;
        assert_eq!(
            decide(&transport, &provider.base, API_KEY, request(&questions)).await,
            Err(expected),
        );
        assert_eq!(provider.requests.try_recv().unwrap().0, "/alpha/decisions");
        assert!(provider.requests.try_recv().is_err());
    }
}

#[tokio::test]
async fn rejected_choice_preserves_bounded_accounting_evidence() {
    let transport = provider_transport().unwrap();
    let questions = questions();
    for (pointer, value, violation) in [
        (
            "/answers/language/choice",
            json!("en"),
            DecisionValidationError::UnavailableChoice,
        ),
        (
            "/answers",
            json!({}),
            DecisionValidationError::QuestionMismatch,
        ),
    ] {
        let mut invalid = response();
        *invalid.pointer_mut(pointer).unwrap() = value;
        let provider = fixture(
            StatusCode::OK,
            HeaderMap::new(),
            serde_json::to_vec(&invalid).unwrap(),
        )
        .await;
        assert_eq!(
            decide(&transport, &provider.base, API_KEY, request(&questions)).await,
            Err(DecisionError::Unavailable(
                DecisionFailure::InvalidDecision {
                    reason: violation,
                    evidence: DecisionEvidence {
                        usage: DecisionUsage {
                            input_tokens: 42,
                            output_tokens: 3,
                            cost: Some(0.0002),
                        },
                        effective_model: Some("fixture/effective-decision".into()),
                        upstream_request_id: Some("or_decision_synthetic".into()),
                    },
                }
            )),
        );
    }

    let mut invalid = response();
    invalid["answers"]["language"]["choice"] = json!("unavailable");
    invalid["model"] = json!("m".repeat(301));
    invalid["id"] = json!("receipt\nwith a control character");
    invalid["usage"]["cost"] = json!(0);
    let provider = fixture(
        StatusCode::OK,
        HeaderMap::new(),
        serde_json::to_vec(&invalid).unwrap(),
    )
    .await;
    assert_eq!(
        decide(&transport, &provider.base, API_KEY, request(&questions)).await,
        Err(DecisionError::Unavailable(
            DecisionFailure::InvalidDecision {
                reason: DecisionValidationError::UnavailableChoice,
                evidence: DecisionEvidence {
                    usage: DecisionUsage {
                        input_tokens: 42,
                        output_tokens: 3,
                        cost: Some(0.0),
                    },
                    effective_model: None,
                    upstream_request_id: None,
                },
            }
        )),
    );
}

#[tokio::test]
async fn invalid_provider_fields_return_no_accounting_evidence() {
    let transport = provider_transport().unwrap();
    let questions = questions();
    for (pointer, value) in [
        ("/usage/cost", json!(-0.02)),
        ("/usage/input_tokens", json!(-1)),
        ("/usage/input_tokens", json!(i32::MAX)),
    ] {
        let mut invalid = response();
        *invalid.pointer_mut(pointer).unwrap() = value;
        // Even when the choice is also wrong, invalid wire fields take precedence.
        invalid["answers"]["language"]["choice"] = json!("unavailable");
        let provider = fixture(
            StatusCode::OK,
            HeaderMap::new(),
            serde_json::to_vec(&invalid).unwrap(),
        )
        .await;
        assert_eq!(
            decide(&transport, &provider.base, API_KEY, request(&questions)).await,
            Err(DecisionError::Unavailable(DecisionFailure::InvalidResponse)),
        );
    }

}

#[tokio::test]
async fn usable_decisions_survive_large_bodies_and_optional_provider_metadata() {
    let transport = provider_transport().unwrap();
    let questions = questions();
    for protocol in [Protocol::SystemOne, Protocol::OpenRouter] {
        let mut data = response();
        data.as_object_mut().unwrap().remove("model");
        data["answers"]["dispatch"]["confidence"] = json!(1.1);
        data["answers"]["dispatch"]["probabilities"] =
            json!({"EXEC:standard": 0.24, "EXEC:high": 0.70, "other": -1});
        data["answers"]["extra"] = json!({"choice":"unrelated"});
        let mut body = vec![b' '; 2_000_001];
        body.extend(serde_json::to_vec(&data).unwrap());
        let mut provider = fixture(StatusCode::OK, HeaderMap::new(), body).await;
        let reply = super::decide(
            protocol,
            &transport,
            &provider.base,
            "",
            request(&questions),
        )
        .await
        .unwrap();
        assert_eq!(reply.model, MODEL);
        assert_eq!(reply.answers.len(), questions.len());
        let answer = &reply.answers["dispatch"];
        assert_eq!(answer.choice, "EXEC:high");
        assert_eq!(answer.confidence, None);
        let scores = answer.probabilities.as_ref().unwrap();
        assert_eq!(scores["EXEC:high"], 0.70);
        assert!(!scores.contains_key("other"));
        let (_, headers, _) = provider.requests.try_recv().unwrap();
        assert!(!headers.contains_key(header::AUTHORIZATION));
    }
}

#[tokio::test]
async fn shared_transport_does_not_follow_redirects() {
    let transport = provider_transport().unwrap();
    let mut target = fixture(StatusCode::OK, HeaderMap::new(), Vec::new()).await;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::LOCATION,
        HeaderValue::from_str(&format!("{}/different-provider", target.base)).unwrap(),
    );
    let mut provider = fixture(StatusCode::TEMPORARY_REDIRECT, headers, Vec::new()).await;
    let questions = questions();
    let mut request = request(&questions);
    request.system_prompt = "";
    assert_eq!(
        decide(&transport, &provider.base, API_KEY, request).await,
        Err(DecisionError::Unavailable(DecisionFailure::HttpStatus(
            StatusCode::TEMPORARY_REDIRECT
        ))),
    );
    assert_eq!(
        provider.requests.try_recv().unwrap().2["state"],
        format!("\n\n{PROMPT}")
    );
    assert!(target.requests.try_recv().is_err());
}
