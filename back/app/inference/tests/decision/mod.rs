use serde_json::json;

use super::*;

#[test]
fn text_decision_keeps_provenance_without_fabricating_confidence() {
    let value = DecisionResult::from_text(
        "fixture/text".into(),
        BTreeMap::from([("dispatch".into(), "EXEC:standard".into())]),
        "Decision provider returned HTTP 503.".into(),
    );
    let mut questions: DecisionQuestions = serde_json::from_value(json!({
        "dispatch": {"instructions":"Choose a route.","criteria":{"EXEC:standard":"Allowed"}},
    }))
    .unwrap();
    assert_eq!(validate_questions(&questions), Ok(()));
    assert_eq!(value.validate(&questions), Ok(()));
    questions.get_mut("dispatch").unwrap().criteria =
        BTreeMap::from([("EXEC:high".into(), "Allowed".into())]);
    assert_eq!(
        value.validate(&questions),
        Err(DecisionValidationError::UnavailableChoice),
    );
    assert_eq!(
        serde_json::to_value(value).unwrap(),
        json!({
            "schema_version": "galaris.decision-result/v1",
            "source": "text",
            "model": "fixture/text",
            "fallback_reason": "Decision provider returned HTTP 503.",
            "answers": {
                "dispatch": {
                    "type": "choice",
                    "choice": "EXEC:standard",
                    "probabilities": null,
                    "confidence": null,
                },
            },
        }),
    );
}

#[test]
fn specialized_decision_preserves_provenance_and_confidence() {
    let reply: ProviderDecisionResponse = serde_json::from_value(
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
    ).unwrap();
    assert_eq!(
        serde_json::to_value(DecisionResult::from(reply)).unwrap(),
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
