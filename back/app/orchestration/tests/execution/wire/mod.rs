use super::*;
use serde_json::json;
use std::collections::HashMap;

static DIALOGUES: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(include_str!("../../../../../tests/backend/fixtures/execution_wire.json")).unwrap());

fn round_trip<T: serde::de::DeserializeOwned + Serialize>(frame: &Value) {
    let decoded: T = serde_json::from_slice(&serde_json::to_vec(frame).unwrap()).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), *frame);
}

#[test]
fn all_reference_dialogues_round_trip_with_correlated_replies_and_conclusions() {
    for name in ["approval", "standalone", "work", "conversation"] {
        let frames = DIALOGUES[name].as_array().unwrap();
        let mut requests = HashMap::new();
        let mut receipts = HashMap::new();
        let mut cursors = HashSet::new();
        let mut producers = HashMap::new();
        let mut decisions = HashMap::new();
        for frame in frames {
            let request = &frame["request_id"];
            let reply_to = match frame["type"].as_str().unwrap() {
                "submit" => {
                    round_trip::<Submit>(frame);
                    None
                }
                "get" => {
                    round_trip::<Get>(frame);
                    None
                }
                "observe" => {
                    round_trip::<Observe>(frame);
                    if let Some(after) = frame.get("after") {
                        assert!(cursors.contains(after));
                    }
                    None
                }
                "command" => {
                    round_trip::<Command>(frame);
                    None
                }
                "respond" => {
                    round_trip::<Respond>(frame);
                    None
                }
                "admission" => {
                    round_trip::<Admission>(frame);
                    Some("submit")
                }
                "receipt" => {
                    round_trip::<Receipt>(frame);
                    if let Some(original) = receipts.insert(request, frame) {
                        assert_eq!(original, frame);
                    }
                    Some(if frame["action"] == "respond" {
                        "respond"
                    } else {
                        "command"
                    })
                }
                "snapshot" => {
                    round_trip::<Snapshot>(frame);
                    Some("get")
                }
                "event" => {
                    round_trip::<Event>(frame);
                    let event = &frame["event"];
                    if let Some(producer) = event.get("producer") {
                        let (sequence, closed) =
                            producers.entry(producer).or_insert((0_u64, false));
                        assert!(!*closed);
                        *sequence += 1;
                        assert_eq!(event["sequence"], *sequence);
                        *closed = event["kind"] == "result";
                        assert_eq!(producer["level"], frames[0]["level"]);
                        assert_eq!(producer["origin"], frames[0]["origin"]);
                        if event["message"]["kind"] == "dispatch" {
                            decisions.insert(producer, &event["message"]["decision"]);
                        }
                        if *closed {
                            assert_eq!(
                                event["result"].get("dispatch"),
                                decisions.get(producer).copied()
                            );
                        }
                    }
                    Some("observe")
                }
                "error" => {
                    round_trip::<Error>(frame);
                    Some("command")
                }
                other => panic!("unrecognized frame {other}"),
            };
            if let Some(cursor) = frame.get("cursor") {
                cursors.insert(cursor);
            }
            if let Some(execution) = frame.get("execution_id") {
                assert_eq!(*execution, frames[1]["execution_id"]);
            }
            if let Some(operation) = reply_to {
                assert_eq!(requests.get(request), Some(&operation));
            } else {
                requests.insert(request, frame["type"].as_str().unwrap());
            }
        }
        assert!(producers.values().all(|(_, closed)| *closed));
    }
}

#[test]
fn rejects_unknown_fields_wrong_types_and_invalid_run_or_producer_combinations() {
    let approval = &DIALOGUES["approval"];
    let physical = &DIALOGUES["standalone"];
    let work = &DIALOGUES["work"];
    let round = &DIALOGUES["conversation"];
    assert_eq!(validate(&json!({"version":2})), Err("unsupported_version"));
    assert!(Submit::try_from(approval[5].clone()).is_err());
    for (frame, path, bad) in [
        (&approval[0], "/request_id", json!(Uuid::nil())),
        (
            &approval[0],
            "/request_id",
            json!("AAAAAAAA-0000-4000-8000-000000000001"),
        ),
        (&approval[0], "/content/llm/id", json!(0)),
        (
            &approval[0],
            "/content/prompts",
            json!([approval[0]["content"]["prompts"][0]]),
        ),
        (&approval[0], "/content/tools", Value::Null),
        (
            &approval[0],
            "/limits/model_calls",
            json!(9007199254740992_u64),
        ),
        (&approval[0], "/purpose", json!("  ")),
        (&approval[4], "/event/result/waits", json!([])),
        (
            &approval[4],
            "/event/producer/call_id",
            json!(Uuid::new_v4()),
        ),
        (&approval[4], "/event/sequence", json!(0)),
        (&approval[6], "/status/state", json!("completed")),
        (&approval[8], "/answer/decision", json!("maybe")),
        (&approval[8], "/expected_revision", json!(0)),
        (&approval[14], "/event/result/completeness", json!("none")),
        (&approval[14], "/event/result/outcome", json!("failed")),
        (
            &approval[14],
            "/event/result/effects/0/status",
            json!("unknown"),
        ),
        (
            &approval[14],
            "/event/result/effects/0/receipt_ref",
            json!(""),
        ),
        (&physical[0], "/limits/tool_calls", json!(1)),
        (
            &physical[5],
            "/event/result/effects",
            approval[14]["event"]["result"]["effects"].clone(),
        ),
        (&physical[5], "/event/result/model_id", Value::Null),
        (
            &work[3],
            "/event/message/decision",
            json!({"route":"end","source":"policy"}),
        ),
        (&round[3], "/event/message/decision/route", json!("plan")),
        (&round[6], "/event/result/dispatch/route", json!("plan")),
        (
            &round[6],
            "/event/result/dispatch",
            json!({"route":"end","source":"policy"}),
        ),
    ] {
        let mut invalid = frame.clone();
        *invalid.pointer_mut(path).unwrap() = bad;
        assert!(validate(&invalid).is_err(), "{path}");
    }
    for (frame, path, field) in [
        (&approval[0], "", "authority"),
        (&approval[0], "/content/llm", "api_key"),
        (&approval[8], "/answer", "arguments"),
        (&approval[14], "/event/result", "metadata"),
        (&physical[5], "/event/result", "dispatch"),
        (&work[0], "/content", "llm"),
    ] {
        let mut invalid = frame.clone();
        invalid.pointer_mut(path).unwrap()[field] = json!({});
        assert!(validate(&invalid).is_err(), "{field}");
    }
    let mut result = physical[5].clone();
    result["event"]["result"]["structured_output"] = Value::Null;
    round_trip::<Event>(&result);
    result["event"]["result"]
        .as_object_mut()
        .unwrap()
        .remove("structured_output");
    assert!(validate(&result).is_err());
    result["event"]["result"]["completeness"] = json!("none");
    result["event"]["result"]["proposals"] = json!([approval[3]["event"]["message"]["proposal"]]);
    round_trip::<Event>(&result);
}

#[test]
fn admission_requires_one_current_prompt_unique_catalogues_and_ordered_tool_history() {
    let approval = &DIALOGUES["approval"];
    let mut frame = approval[0].clone();
    let proposal = &approval[3]["event"]["message"]["proposal"];
    let call = json!({"kind":"tool_call","proposal":proposal});
    let parts = json!([{"kind":"resource","resource":{"uri":"document://example"}}]);
    let result = json!({"kind":"tool_result","proposal_id":proposal["proposal_id"],"parts":parts,"is_error":false});
    let current = json!({"kind":"current","parts":parts});
    frame["content"]["prompts"] = json!([call, result, current]);
    round_trip::<Submit>(&frame);
    for prompts in [
        json!([current, current]),
        json!([result, call, current]),
        json!([call, result, result, current]),
        json!([call, result, call, current]),
    ] {
        frame["content"]["prompts"] = prompts;
        assert_eq!(validate(&frame), Err(INVALID));
    }
    frame["content"]["prompts"] = json!([current]);
    let tool = &approval[0]["content"]["tools"][0];
    frame["content"]["tools"] = json!([tool, tool]);
    assert_eq!(validate(&frame), Err(INVALID));
}

#[test]
fn validates_local_schema_graphs_without_expanding_or_limiting_their_size() {
    let mut frame = DIALOGUES["standalone"][0].clone();
    frame["output"]["schema"] = json!({
        "definitions":{"name":{"type":"string"}},
        "properties":{"title":{"$ref":"#/definitions/name"}}
    });
    round_trip::<Submit>(&frame);
    frame["output"]["schema"] = json!({
        "$defs": {"step":{"type":"object", "properties":{
            "steps":{"type":"array","items":{"$ref":"#/$defs/step"}}
        }}},
        "$ref":"#/$defs/step"
    });
    round_trip::<Submit>(&frame);
    frame["output"]["schema"] = json!({
        "type":"object","properties":{"child":{"$ref":"#"},"$ref":{"type":"string"}}
    });
    frame["limits"]["deadline_at"] = json!("2032-01-03T08:30:00+02:00");
    round_trip::<Submit>(&frame);
    let mut nested = json!({"type":"integer"});
    for _ in 0..40 {
        nested = json!({"type":"array","items":nested});
    }
    let properties = (0..4100)
        .map(|i| (format!("p{i}"), json!({"$ref":"#/$defs/shared"})))
        .collect::<serde_json::Map<String, Value>>();
    frame["output"]["schema"] = json!({"$defs":{"shared":nested},"properties":properties});
    round_trip::<Submit>(&frame);
    for bad in [
        json!({"allOf":[{"$ref":"#"}]}),
        json!({"type":"not_a_type"}),
        json!({"$ref":"#/definitions/missing"}),
        json!({"items":{"$ref":"https://example.invalid/schema"}}),
        json!({"$recursiveRef":"#"}),
        json!({"definitions":{"loop":{"$ref":"#/definitions/loop"}}}),
    ] {
        frame["output"]["schema"] = bad;
        assert!(validate(&frame).is_err());
    }
}

#[test]
fn only_answers_bound_to_open_questions_or_allowed_approvals_are_valid() {
    let approval = &DIALOGUES["approval"];
    let mut wait = approval[4]["event"]["result"]["waits"][0].clone();
    let mut answer = approval[8]["answer"].clone();
    assert!(validate_answer(&wait, &answer).is_ok());
    answer["remember"] = json!(true);
    assert_eq!(validate_answer(&wait, &answer), Err("forbidden"));
    wait["allow_remember"] = json!(true);
    assert!(validate_answer(&wait, &answer).is_ok());
    wait["expires_at"] = json!("2000-01-01T00:00:00Z");
    assert_eq!(validate_answer(&wait, &answer), Err("wait_closed"));
    for automatic in ["capacity", "dependency", "reconciliation"] {
        assert_eq!(
            validate_answer(&json!({"kind":automatic}), &answer),
            Err("wait_closed")
        );
    }
    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    let wait = json!({"kind":"clarification","questions":[
        {"question_id":a,"text":"Choose","choices":["one","two"]},
        {"question_id":b,"text":"Describe"}
    ]});
    let first = json!({"question_id":a,"value":"one"});
    let second = json!({"question_id":b,"value":"three"});
    let mut answer = json!({"kind":"clarification","answers":[second,first]});
    assert!(validate_answer(&wait, &answer).is_ok());
    for invalid in [
        json!([first]),
        json!([first, first]),
        json!([second,{"question_id":a,"value":"three"}]),
    ] {
        answer["answers"] = invalid;
        assert_eq!(validate_answer(&wait, &answer), Err(INVALID));
    }
}
