//! Single-action approvals for the agent's built-in calendar. Freeze the
//! calendar, event and action versions before consent and dispatch.
use super::super::{event_commands, execution_read};
use super::*;
use grants::Change;
use uuid::Uuid;

pub(crate) fn schema(change: Change) -> Value {
    let mut schema = match change {
        Change::Create => super::schema(Operation::Create),
        Change::Update | Change::Delete => {
            let mut fields = json!({"calendar_id":{"type":"integer"},"uid":{"type":"string","minLength":1,"maxLength":255},
                "expected_revision":{"type":"integer","minimum":1},"scope":{"enum":["series","occurrence","following"]},
                "recurrence_key":{"type":["string","null"],"maxLength":100}});
            if change == Change::Update {
                for name in [
                    "summary",
                    "start",
                    "end",
                    "description",
                    "location",
                    "rrule",
                    "contact_id",
                ] {
                    fields[name] = json!({"type":["string","null"]});
                }
                fields["reminder_minutes_before"] = json!({"type":["integer","null"]});
                fields["clear_reminder"] = json!({"type":"boolean"});
                fields["clear_contact"] = json!({"type":"boolean"});
                fields["process_code"] =
                    json!({"type":["string","null"],"minLength":1,"maxLength":255});
                fields["clear_process"] = json!({"type":"boolean"});
            }
            json!({"type":"object","properties":fields,"required":["calendar_id","uid","expected_revision"],"additionalProperties":false})
        }
        Change::Action => json!({"type":"object","properties":{
            "calendar_id":{"type":"integer"},"uid":{"type":"string","minLength":1,"maxLength":255},
            "instructions":{"type":"string","minLength":1,"maxLength":20000},
            "offset_minutes":{"type":"integer","minimum":-525600,"maximum":525600},
            "anchor":{"enum":["start","end"]},"recurrence_key":{"type":["string","null"],"maxLength":100},
            "active":{"type":"boolean"},"max_lateness_minutes":{"type":"integer","minimum":0,"maximum":10080},
            "action_id":{"type":["string","null"],"format":"uuid"},"expected_revision":{"type":["integer","null"],"minimum":1}
        },"required":["calendar_id","uid","instructions"],"additionalProperties":false}),
    };
    schema["properties"]["service_code"] = json!({"enum":[null,"calendar"]});
    schema["properties"]["account_email"] = json!({"type":"null"});
    schema
}

async fn scheduled(
    tx: &mut Tx<'_>,
    agent: i32,
    args: &Value,
) -> Result<Option<(i32, i32, String)>, InferenceError> {
    if args.get("process_definition_id").is_some() {
        return Err(INVALID);
    }
    if args["process_code"].is_null() {
        return Ok(None);
    }
    if args["clear_process"] == true {
        return Err(INVALID);
    }
    let code = args["process_code"]
        .as_str()
        .filter(|v| !v.is_empty() && v.chars().count() <= 255)
        .ok_or(INVALID)?;
    crate::app::process::scheduled_admission::scheduled_target(tx, agent, code)
        .await
        .map_err(storage)?
        .map(Some)
        .ok_or(InferenceError::Forbidden)
}

pub(super) async fn resolve_schedule(
    tx: &mut Tx<'_>,
    agent: i32,
    args: &mut Value,
) -> Result<bool, InferenceError> {
    let process = scheduled(tx, agent, args).await?;
    let fields = args.as_object_mut().ok_or(INVALID)?;
    fields.remove("process_code");
    let clear = fields
        .remove("clear_process")
        .map(|v| v.as_bool().ok_or(INVALID))
        .transpose()?
        .unwrap_or(false);
    if process.is_some() || clear {
        fields.insert("process_definition_id".into(), json!(process.map(|p| p.0)));
        return Ok(true);
    }
    Ok(false)
}

pub(super) async fn present(
    tx: &mut Tx<'_>,
    agent: i32,
    receipt: event_store::Receipt,
) -> Result<Value, InferenceError> {
    let process = if let Some(process) = receipt.process_definition_id {
        crate::app::process::scheduled_definition::options(tx, agent, Some(process))
            .await
            .map_err(storage)?
            .pop()
    } else {
        None
    };
    let mut result = json!(receipt);
    result
        .as_object_mut()
        .ok_or(InferenceError::Storage)?
        .remove("process_definition_id");
    result["process_code"] = json!(process.as_ref().and_then(|v| v.code.as_ref()));
    result["process_label"] = json!(process.as_ref().map(|v| &v.label));
    result["next_reminder_at"] = json!(execution_read::next_trigger(tx, receipt.event_id, None).await.map_err(storage)?);
    Ok(result)
}

fn target(args: &Value) -> Result<(i32, &str), InferenceError> {
    let id = args["calendar_id"]
        .as_i64()
        .and_then(|v| i32::try_from(v).ok())
        .ok_or(INVALID)?;
    let uid = args["uid"]
        .as_str()
        .filter(|v| !v.is_empty() && v.trim() == *v)
        .ok_or(INVALID)?;
    Ok((id, uid))
}

pub(crate) async fn snapshot(
    tx: &mut Tx<'_>,
    agent: i32,
    connection: i32,
    op: Change,
    args: &Value,
    operation: Uuid,
) -> Result<Value, InferenceError> {
    let (id, uid) = target(args)?;
    if let Some(contact) = args["contact_id"].as_str() {
        let contact = contact.parse::<Uuid>().map_err(|_| INVALID)?;
        if !crate::app::contact::reference::validate(tx, agent, contact)
            .await
            .map_err(storage)?
        {
            return Err(INVALID);
        }
    }
    let feed = event_store::delegated_feed(tx, &[connection], id, true)
        .await
        .map_err(storage)?
        .ok_or(InferenceError::Forbidden)?;
    if feed.agent_id.ok_or(InferenceError::Forbidden)? != agent
        || !feed.active
        || feed.source_kind != "internal"
        || (op != Change::Action && !feed.writable)
        || (op == Change::Action && !feed.actions_enabled)
    {
        return Err(InferenceError::Forbidden);
    }
    let schedule = scheduled(tx, agent, args).await?;
    let event = event_store::by_uid(tx, id, uid).await.map_err(domain)?;
    // A following-series edit may create a second event. Its revision
    // belongs to the approval witness just as much as the original event.
    let following =
        if op == Change::Update && args["scope"] == "following" && !args["rrule"].is_null() {
            let boundary = args["recurrence_key"].as_str().ok_or(INVALID)?;
            let derived = event_commands::following_uid(uid, boundary);
            event_store::by_uid(tx, id, &derived)
                .await
                .map_err(domain)?
                .map(|e| {
                    json!([
                        e.id,
                        e.revision,
                        e.deleted,
                        e.content_hash,
                        e.contact_id,
                        e.process_definition_id,
                        e.process_scheduled_by_agent
                    ])
                })
        } else {
            None
        };
    if op != Change::Create && event.is_none()
        || event
            .as_ref()
            .is_some_and(|e| (e.deleted && op != Change::Delete) || e.conflict)
    {
        return Err(InferenceError::Forbidden);
    }
    let action = if op == Change::Action {
        let event = event.as_ref().ok_or(INVALID)?;
        let id = match args["action_id"].as_str() {
            Some(value) => value.parse::<Uuid>().map_err(|_| INVALID)?,
            None => Uuid::new_v5(&event.id, operation.to_string().as_bytes()),
        };
        let row = execution_read::lock_action_revision(tx, event.id, id).await.map_err(storage)?;
        if !args["action_id"].is_null() && (row.is_none() || args["expected_revision"].is_null()) {
            return Err(INVALID);
        }
        json!([id, row])
    } else {
        Value::Null
    };
    let eligible = match op {
        Change::Create => event.is_none(),
        Change::Update | Change::Delete => event
            .as_ref()
            .is_some_and(|e| !e.deleted && args["expected_revision"] == e.revision),
        Change::Action if args["action_id"].is_null() => {
            action[1].is_null() && args["expected_revision"].is_null()
        }
        Change::Action => action[1] == args["expected_revision"],
    };
    Ok(
        json!({"eligible":eligible,"calendar":id,"timezone":feed.timezone,"owner":agent,"connection":feed.connection_id,"action":action,
        "schedule":schedule,"following":following,"event":event.map(|e|json!([e.id,e.revision,e.deleted,e.content_hash,e.contact_id,e.process_definition_id,e.process_scheduled_by_agent]))}),
    )
}

/// Keep the same account, feed, event, action and linked resources during
/// replay. Subsequent revisions and payload hashes are not permissions.
pub(crate) fn receipt_scope(snapshot: &mut Value) -> Result<(), InferenceError> {
    let denied = InferenceError::Forbidden;
    for key in ["event", "following"] {
        if let Some(event) = snapshot.get_mut(key).filter(|v| !v.is_null()) {
            let row = event.as_array_mut().filter(|row| row.len() == 7).ok_or(denied)?;
            row[1] = Value::Null;
            row[3] = Value::Null;
        }
    }
    if let Some(action) = snapshot.get_mut("action").filter(|v| !v.is_null()) {
        let row = action.as_array_mut().filter(|row| row.len() == 2).ok_or(denied)?;
        if row[1].is_null() {
            return Err(denied);
        }
        row[1] = Value::Null;
    }
    Ok(())
}

pub(crate) async fn apply(
    tx: &mut Tx<'_>,
    key: &Encryption,
    connection: i32,
    op: Change,
    args: Value,
    operation: Uuid,
) -> Result<Value, InferenceError> {
    let (id, _) = target(&args)?;
    let feed = event_store::delegated_feed(tx, &[connection], id, true)
        .await
        .map_err(storage)?
        .ok_or(InferenceError::Forbidden)?;
    apply_locked(tx, key, feed, op, args, operation).await
}

/// A concrete-account write already holds this exact feed for update.
pub(super) async fn apply_locked(
    tx: &mut Tx<'_>,
    key: &Encryption,
    feed: event_store::Feed,
    op: Change,
    mut args: Value,
    operation: Uuid,
) -> Result<Value, InferenceError> {
    let (id, uid) = target(&args)?;
    if feed.id != id {
        return Err(InferenceError::Forbidden);
    }
    let uid = uid.to_string();
    if matches!(op, Change::Create | Change::Update) {
        resolve_schedule(
            tx,
            feed.agent_id.ok_or(InferenceError::Forbidden)?,
            &mut args,
        )
        .await?;
    }
    let fields = args.as_object_mut().ok_or(INVALID)?;
    for name in ["calendar_id", "service_code", "account_email"] {
        fields.remove(name);
    }
    if op == Change::Create {
        if let Some(zone) = fields.remove("timezone_name") {
            fields.insert("timezone".into(), zone);
        }
        let data = serde_json::from_value(args).map_err(|_| INVALID)?;
        let receipt = event_commands::create_locked_for_agent(tx, &feed, key, data)
            .await
            .map_err(domain)?;
        return present(tx, feed.agent_id.ok_or(InferenceError::Forbidden)?, receipt).await;
    }
    let event = event_store::EventKey::Uid(&uid);
    fields.remove("uid");
    if matches!(op, Change::Update | Change::Delete) {
        if fields.get("contact_id").is_some_and(Value::is_null) {
            fields.remove("contact_id");
        }
        let receipt = if op == Change::Update {
            let data = serde_json::from_value(args).map_err(|_| INVALID)?;
            event_commands::update_in(tx, &feed, event, data, key, None).await.map(|(receipt, _)| receipt)
        } else {
            let data = serde_json::from_value(args).map_err(|_| INVALID)?;
            event_commands::delete_in(tx, &feed, event, data, key, None).await
        }
        .map_err(domain)?;
        return present(tx, feed.agent_id.ok_or(InferenceError::Forbidden)?, receipt).await;
    }
    let action: Option<Uuid> =
        serde_json::from_value(fields.remove("action_id").unwrap_or(Value::Null))
            .map_err(|_| INVALID)?;
    if action.is_none() {
        if !args["expected_revision"].is_null() {
            return Err(INVALID);
        }
        args["request_key"] = json!(operation);
    }
    let data = serde_json::from_value(args).map_err(|_| INVALID)?;
    let (result, _) = event_commands::write_action_in(tx, &feed, event, action, data, key, None)
        .await
        .map_err(domain)?;
    let mut receipt = json!(result);
    receipt["next_trigger_at"] = json!(execution_read::next_trigger(tx, result.event_id, Some(result.id)).await.map_err(storage)?);
    Ok(receipt)
}
