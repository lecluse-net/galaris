use super::*;

pub(in crate::app::process) fn matches(wait: &Value, event: &Value) -> bool {
    let address =
        if !wait["completion_activity"].is_null() || !event["completion_activity"].is_null() {
            wait["completion_activity"] == event["completion_activity"]
        } else if !wait["signal_ref"].is_null() || !event["signal_ref"].is_null() {
            wait["signal_ref"] == event["signal_ref"]
        } else {
            (!wait["name"].is_null() || !wait["message_ref"].is_null())
                && wait["name"] == event["name"]
                && wait["message_ref"] == event["message_ref"]
                && wait["correlation"] == event["correlation"]
        };
    wait["node_key"].is_string() && address && matches_payload(wait, &event["payload"])
}

fn matches_payload(wait: &Value, payload: &Value) -> bool {
    let item = &wait["payload_item"];
    if item.is_null() {
        return wait["payload_type"].is_null()
            || (!payload["value"].is_null() && payload["type"] == wait["payload_type"]);
    }
    let kind = match item["structure"].as_str() {
        Some("boolean") => "bool",
        Some("integer") => "int",
        Some("double") => "float",
        Some("object") => "object",
        Some("string") => "string",
        _ => return false,
    };
    if item["collection"] == true {
        payload["type"] == "array"
            && payload["value"].as_array().is_some_and(|items| {
                items
                    .iter()
                    .all(|v| v["type"] == kind && !v["value"].is_null())
            })
    } else {
        payload["type"] == kind && !payload["value"].is_null()
    }
}

fn same_branch(a: &Value, b: &Value) -> bool {
    a["node_key"] == b["node_key"] && a["flow"] == b["flow"]
}

fn instant(value: &Value) -> Result<DateTime<Utc>, ApiError> {
    value
        .as_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| invalid("Invalid wait timestamp"))
}

pub(in crate::app::process) fn timer_wins(
    pending: &[Value],
    at: DateTime<Utc>,
) -> Result<bool, ApiError> {
    let due = pending
        .iter()
        .map(|w| {
            if w["due_at"].is_null() {
                Ok(false)
            } else {
                Ok(instant(&w["due_at"])? <= at)
            }
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    Ok(pending.iter().zip(&due).any(|(wait, is_due)| {
        *is_due
            && (wait["parallel_multiple"] != true
                || pending
                    .iter()
                    .zip(&due)
                    .all(|(other, fired)| *fired || !same_branch(other, wait)))
    }))
}

pub(in crate::app::process) fn capture(
    context: &mut Value,
    wait: &Value,
    event: &Value,
    at: DateTime<Utc>,
) -> Result<(), ApiError> {
    let mut wake = json!({"kind":"event","node_key":wait["node_key"],"flow":wait["flow"],"at":at,"event":event});
    if !wait["trigger"].is_null() {
        wake["trigger"] = wait["trigger"].clone();
        let mut parts = Vec::new();
        let mut latest = at;
        if wait["parallel_multiple"] == true {
            let branch = wait["flow"].as_str().unwrap_or("");
            if let Some(previous) = context["multiple_wait_receipts"][branch].as_array() {
                for part in previous {
                    latest = latest.max(instant(&part["at"])?);
                    let mut part = part.clone();
                    // Partial receipts omit nulls until the whole branch has fired.
                    part["flow"] = wait["flow"].clone();
                    if part["event"].is_null() {
                        part["event"] = Value::Null;
                    }
                    parts.push(part);
                }
            }
            let pending = context["pending_waits"]
                .as_array()
                .ok_or_else(|| invalid("Invalid pending waits"))?;
            let pending: Vec<_> = pending.iter().filter(|w| *w != wait).cloned().collect();
            if pending.iter().any(|w| same_branch(w, wait)) {
                parts.push(wake);
                for part in &mut parts {
                    if let Some(o) = part.as_object_mut() {
                        o.retain(|_, v| !v.is_null());
                    }
                }
                context["multiple_wait_receipts"][branch] = Value::Array(parts);
                context["pending_waits"] = Value::Array(pending);
                return Ok(());
            }
        }
        parts.push(wake);
        wake = json!({"kind":"multiple","node_key":wait["node_key"],"flow":wait["flow"],"at":latest,"event":null,"triggers":parts});
    }
    context["wake_receipt"] = wake;
    Ok(())
}

#[cfg(test)]
mod tests {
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
}
