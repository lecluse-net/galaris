use std::{collections::BTreeMap, time::Duration};

use axum::{
    Json, Router,
    extract::{OriginalUri, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    routing::post,
};
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::mpsc, task::JoinHandle};

use super::MAX_RESPONSE_BYTES;
use crate::{
    app::{
        harness::decision::{
            DecisionQuestions, DecisionRequest, DecisionUsage, DecisionValidationError,
        },
        llm::rig::provider_transport,
    },
    bridge::openrouter::{
        DecisionError, DecisionEvidence, DecisionFailure, decide, decision_endpoint,
    },
};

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
    for (questions, error) in [
        (
            DecisionQuestions::new(),
            DecisionValidationError::MissingQuestions,
        ),
        (invalid, DecisionValidationError::InvalidQuestion),
        (oversized_question, DecisionValidationError::InvalidQuestion),
    ] {
        assert_eq!(
            decide(&transport, &provider.base, API_KEY, request(&questions)).await,
            Err(DecisionError::InvalidRequest(error)),
        );
    }
    let questions = questions();
    for base in [
        format!("{}?query=value", provider.base),
        format!("{}#fragment", provider.base),
        provider.base.replacen("http://", "http://actor:secret@", 1),
        "file:///provider".to_owned(),
    ] {
        assert!(matches!(
            decision_endpoint(&base),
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
            "/answers/dispatch/probabilities",
            json!({"EXEC:standard":0.24,"typo":0.76}),
            DecisionValidationError::InvalidDistribution,
        ),
        (
            "/answers/dispatch/probabilities/EXEC:high",
            json!(0.70),
            DecisionValidationError::InvalidDistribution,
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
        ("/answers/dispatch/confidence", json!(1.1)),
        ("/answers/dispatch/probabilities/EXEC:high", json!(-0.01)),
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

    let provider = fixture(
        StatusCode::OK,
        HeaderMap::new(),
        vec![b' '; MAX_RESPONSE_BYTES + 1],
    )
    .await;
    assert_eq!(
        decide(&transport, &provider.base, API_KEY, request(&questions)).await,
        Err(DecisionError::Unavailable(
            DecisionFailure::ResponseTooLarge
        )),
    );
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
