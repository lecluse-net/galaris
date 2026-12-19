//! Single-action approvals for the agent's built-in calendar. Freeze the
//! calendar, event and action versions before consent and after application.
use super::super::event_commands;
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

// Snapshot the actual projection in the write transaction. An implicit start,
// another action and a manual relaunch are never proof of a requested alarm.
async fn next_trigger(
    tx: &mut Tx<'_>,
    event: Uuid,
    action: Option<Uuid>,
) -> Result<Option<DateTime<Utc>>, InferenceError> {
    sqlx::query_scalar(
        "SELECT min(t.occurrence_at) FROM public.calendar_triggers t
         JOIN public.calendar_events e ON e.id=t.event_id AND e.revision=t.event_revision
         JOIN public.calendar_feeds f ON f.id=e.calendar_id AND f.id=t.calendar_id
         JOIN public.connections c ON c.id=f.connection_id
         WHERE e.id=$1 AND e.deleted_at IS NULL AND NOT e.conflict
           AND c.active AND f.active AND f.actions_enabled AND f.deleted_at IS NULL
           AND t.status='scheduled' AND t.completed_at IS NULL AND t.launch_number=0
           AND t.work_id IS NULL AND t.process_run_id IS NULL AND t.occurrence_at>clock_timestamp()
           AND CASE WHEN $2::uuid IS NULL THEN t.action_key LIKE 'ical:%'
                    ELSE t.action_key=$2::uuid::text END",
    )
    .bind(event)
    .bind(action)
    .fetch_one(&mut **tx)
    .await
    .map_err(storage)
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
    result["next_reminder_at"] = json!(next_trigger(tx, receipt.event_id, None).await?);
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
        let row:Option<i32>=sqlx::query_scalar("SELECT revision FROM public.calendar_actions WHERE id=$1 AND event_id=$2 AND deleted_at IS NULL FOR SHARE")
            .bind(id).bind(event.id).fetch_optional(&mut **tx).await.map_err(storage)?;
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
        json!({"eligible":eligible,"calendar":id,"timezone":feed.timezone,"owner":agent,"connection":connection,"action":action,
        "schedule":schedule,"following":following,"event":event.map(|e|json!([e.id,e.revision,e.deleted,e.content_hash,e.contact_id,e.process_definition_id,e.process_scheduled_by_agent]))}),
    )
}

pub(crate) async fn apply(
    tx: &mut Tx<'_>,
    key: &Encryption,
    connection: i32,
    op: Change,
    mut args: Value,
    operation: Uuid,
) -> Result<Value, InferenceError> {
    let (id, uid) = target(&args)?;
    let uid = uid.to_string();
    let feed = event_store::delegated_feed(tx, &[connection], id, true)
        .await
        .map_err(storage)?
        .ok_or(InferenceError::Forbidden)?;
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
        let receipt = event_commands::create_for_agent(tx, &[connection], id, key, data)
            .await
            .map_err(domain)?;
        return present(tx, feed.agent_id.ok_or(InferenceError::Forbidden)?, receipt).await;
    }
    let event = event_store::by_uid(tx, id, &uid)
        .await
        .map_err(domain)?
        .ok_or(INVALID)?;
    fields.remove("uid");
    if matches!(op, Change::Update | Change::Delete) {
        if fields.get("contact_id").is_some_and(Value::is_null) {
            fields.remove("contact_id");
        }
        let receipt = if op == Change::Update {
            let data = serde_json::from_value(args).map_err(|_| INVALID)?;
            event_commands::update_in(tx, &feed, event.id, data, key, None).await.map(|(receipt, _)| receipt)
        } else {
            let data = serde_json::from_value(args).map_err(|_| INVALID)?;
            event_commands::delete_in(tx, &feed, event.id, data, key, None).await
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
    let (result, _) = event_commands::write_action_in(tx, &feed, event.id, action, data, key, None)
        .await
        .map_err(domain)?;
    let mut receipt = json!(result);
    receipt["next_trigger_at"] = json!(next_trigger(tx, event.id, Some(result.id)).await?);
    Ok(receipt)
}
