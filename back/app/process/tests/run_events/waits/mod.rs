use super::*;

#[test]
fn qualified_messages_require_matching_non_null_typed_elements() {
    let reference = json!({"namespace":"urn:sample","id":"_ready"});
    let wait = json!({"node_key":"catch","message_ref":reference,"payload_item":{"structure":"integer","collection":true}});
    let mut event = json!({"event_id":Uuid::new_v4(),"message_ref":reference,"payload":{"type":"array","value":[{"type":"int","value":2}]}});
    let parse = |value: &Value| {
        serde_json::from_value::<Signal>(value.clone())
            .unwrap()
            .canonical()
    };
    assert!(matches(&wait, &parse(&event).unwrap()));
    event["payload"]["value"][0]["value"] = Value::Null;
    assert!(!matches(&wait, &parse(&event).unwrap()));
    event["payload"]["value"][0]["value"] = json!(true);
    assert!(parse(&event).is_err());
    event["payload"] = Value::Null;
    event["message_ref"]["extra"] = json!("unsupported");
    assert!(parse(&event).is_err());
}

#[test]
fn partial_parallel_trigger_does_not_wake_the_branch_or_beat_a_winning_timer() {
    let now = Utc::now();
    let first = json!({"node_key":"a","trigger":"one","parallel_multiple":true,"name":"one","correlation":"x"});
    let second = json!({"node_key":"a","trigger":"two","parallel_multiple":true,"name":"two","correlation":"x"});
    let mut timer =
        json!({"node_key":"a","trigger":"time","due_at":now,"parallel_multiple":true});
    assert!(!timer_wins(&[timer.clone(), first.clone()], now).unwrap());
    timer["parallel_multiple"] = json!(false);
    assert!(timer_wins(&[timer, first.clone()], now).unwrap());
    let mut context = json!({"pending_waits":[first,second]});
    capture(&mut context, &first, &json!({"name":"one"}), now).unwrap();
    assert!(context["wake_receipt"].is_null());
    assert_eq!(context["pending_waits"], json!([second]));
    capture(&mut context, &second, &json!({"name":"two"}), now).unwrap();
    let wake = &context["wake_receipt"];
    assert_eq!(wake["kind"], "multiple");
    assert_eq!(wake["triggers"][0]["event"]["name"], "one");
    assert_eq!(wake["triggers"][1]["event"]["name"], "two");
}
