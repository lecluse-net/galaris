//! List the assigned human's live requests. Closing an attempt, changing
//! participant or cancelling the run invalidates the previously returned page.
use crate::app::process::persistence::mcp as statements;
use super::*;
use crate::app::process::capabilities::answers::Participant;
pub async fn read(
    tx: &mut Tx<'_>,
    participant: &Participant,
    args: &Map<String, Value>,
) -> Result<Value, CapabilityError> {
    if args.keys().any(|k| k != "page") {
        return Err(INVALID);
    }
    let page = match args.get("page") {
        None => 1,
        Some(p) => p.as_i64().filter(|n| *n >= 1).ok_or(INVALID)?,
    };
    let choices = participant
        .pending(tx, (page - 1).checked_mul(20).ok_or(INVALID)?)
        .await?;
    let has_more = choices.len() == 20;
    let mut items = Vec::new();
    for choice in choices {
        let meta = choice.metadata;
        if active(tx, participant, &meta).await? {
            items.push(
                json!({"reference":choice.reference,"title":choice.title,"instructions":choice.body,
                   "input":meta["input"],"outputs":meta["outputs"],"files":meta["files"]}),
            );
        }
    }
    let result = json!({"page":page,"has_more":has_more,"items":items});
    Ok(result)
}

async fn active(
    tx: &mut Tx<'_>,
    participant: &Participant,
    meta: &Value,
) -> Result<bool, CapabilityError> {
    if meta["assigned_user_id"] != participant.user {
        return Ok(false);
    }
    let Some(attempt) = meta["attempt_id"]
        .as_str()
        .and_then(|s| uuid::Uuid::parse_str(s).ok())
    else {
        return Ok(false);
    };
    let question = if meta["question_id"].is_null() {
        None
    } else {
        let Some(q) = meta["question_id"]
            .as_str()
            .and_then(|s| uuid::Uuid::parse_str(s).ok())
        else {
            return Ok(false);
        };
        Some(q.to_string())
    };
    let open=sqlx::query(statements::ACTIVE_SELECT_NODE_ATTEMPTS)
       .bind(attempt).bind(participant.user).bind(question).fetch_optional(&mut **tx).await.map_err(storage)?;
    Ok(open.is_some())
}

// A response from the same turn can legitimately remove an item from the
// page. Revalidate each prior item against a live or completed assignment.
pub async fn verify(
    tx: &mut Tx<'_>,
    participant: &Participant,
    args: &Map<String, Value>,
    result: &Value,
) -> Result<(), CapabilityError> {
    let live = read(tx, participant, args).await?;
    if &live == result {
        return Ok(());
    }
    let page = live["items"].as_array().ok_or(DENIED)?;
    let old = result["items"].as_array().ok_or(DENIED)?;
    if live["page"] != result["page"] {
        return Err(DENIED);
    }
    for item in old {
        if page.contains(item) {
            continue;
        }
        let reference = item["reference"].as_str().ok_or(DENIED)?;
        let choice = participant.request(tx, reference, None).await?;
        let meta = &choice.metadata;
        if *item
                != json!({"reference":reference,"title":choice.title,"instructions":choice.body,
                   "input":meta["input"],"outputs":meta["outputs"],"files":meta["files"]})
        {
            return Err(DENIED);
        }
        if choice.status == "PENDING" && active(tx, participant, meta).await? {
            continue;
        }
        if choice.status != "RESOLVED" {
            return Err(DENIED);
        }
        let data = choice
            .resolution
            .and_then(|mut r| r.get_mut("data").map(Value::take))
            .ok_or(DENIED)?;
        let args =
            json!({"reference":reference,"output":data,"typed_values":!meta["outputs"].is_null()});
        super::reply::evaluate(tx, participant, super::reply::Mode::Receipt, args.as_object().ok_or(DENIED)?).await?;
    }
    Ok(())
}

/// Recheck the assignment behind an activity question before repeating it.
pub async fn reminder_active(
    tx: &mut Tx<'_>,
    id: uuid::Uuid,
    agent: i32,
    user: i32,
    attempt: uuid::Uuid,
    run: &Value,
    question: &str,
    room: &str,
) -> Result<bool, sqlx::Error> {
    let active = sqlx::query_scalar::<_, uuid::Uuid>(
        statements::REMINDER_ACTIVE_SELECT_NODE_ATTEMPTS,
    )
    .bind(id)
    .bind(agent)
    .bind(user).bind(attempt).bind(run).bind(question).bind(room)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(work) = active else { return Ok(false); };
    if !crate::app::process::capabilities::work::REMINDER.emit((&mut *tx, work, id, agent, user))
        .await.map_err(crate::app::process::capabilities::unavailable)?? {
        return Ok(false);
    }
    match super::activity::owner(tx, agent).await {
        Ok(owner) => Ok(owner == user),
        Err(CapabilityError::Storage) => Err(sqlx::Error::Protocol("Activity access unavailable".into())),
        Err(_) => Ok(false),
    }
}
