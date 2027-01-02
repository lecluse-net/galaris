use super::edit;
use crate::app::inference::contracts::InferenceError;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use std::sync::LazyLock;
use uuid::Uuid;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TopicChange { Update, Merge, Move, Split }

impl TopicChange {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Update => "topic_update",
            Self::Merge => "topic_merge",
            Self::Move => "topic_item_move",
            Self::Split => "topic_split",
        }
    }
    pub(crate) fn description(self) -> &'static str {
        match self {
            Self::Update => "Replace title, description and keywords at the expected Topic revision.",
            Self::Merge => "Move all assignments and links into another Topic and retire the source.",
            Self::Move => "Move one exact item between Topics after checking the current assignment.",
            Self::Split => "Move selected items out of a source Topic into a new Topic.",
        }
    }
}

use TopicChange as Op;

type Tx<'a> = Transaction<'a, Postgres>;
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid Topic change.");
fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}
fn error(e: edit::EditError) -> InferenceError {
    match e {
        edit::EditError::Storage(_) => InferenceError::Storage,
        edit::EditError::InvalidDraft => INVALID,
        _ => InferenceError::Forbidden,
    }
}
pub(super) fn draft_schema() -> Value {
    json!({"title":{"type":"string"},"description":{"type":"string"},
            "keywords":{"type":["array","null"],"items":{"type":"string"}}})
}
pub(super) async fn create(
    tx: &mut Tx<'_>,
    user: i32,
    args: Value,
) -> Result<Value, InferenceError> {
    static INPUT: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
        let schema = super::tools::Operation::Create.definition();
        jsonschema::validator_for(&schema["inputSchema"]).expect("valid built-in Topic creation schema")
    });
    if !INPUT.is_valid(&args) {
        return Err(INVALID);
    }
    Ok(json!(
        edit::create(tx, draft(&args)?, user, None)
            .await
            .map_err(error)?
    ))
}
pub(crate) async fn verify_created(tx: &mut Tx<'_>, result: &Value) -> Result<(), InferenceError> {
    let current = super::read::detail(tx, id(&result["id"])?)
        .await
        .map_err(storage)?
        .ok_or(InferenceError::Forbidden)?;
    // A subsequent edit does not negate an already committed creation.
    // The creation identity and live resource must still match.
    let live = json!(current);
    let same_creation = live["created_at"] == result["created_at"]
        && live["memory_item_id"] == result["memory_item_id"];
    let earlier = result["revision"]
        .as_i64()
        .is_some_and(|revision| revision > 0 && revision < i64::from(current.revision));
    (live == *result || (same_creation && earlier))
        .then_some(())
        .ok_or(InferenceError::Forbidden)
}
pub(crate) fn schema(op: Op) -> Value {
    let id = json!({"type":"string","format":"uuid"});
    let selector = json!({"type":"object","properties":{"item_id":id,"item_type":{"enum":["work","message","voice_turn","conversation_round","memory","document"]}},"required":["item_id","item_type"],"additionalProperties":false});
    let (properties, required) = match op {
        Op::Move => {
            let mut props = selector["properties"].clone();
            props["source_topic_id"] = id.clone();
            props["target_topic_id"] = id;
            (
                props,
                json!(["source_topic_id", "target_topic_id", "item_type", "item_id"]),
            )
        }
        Op::Split => {
            let mut props = draft_schema();
            props["source_topic_id"] = id;
            props["items"] = json!({"type":"array","minItems":1,"items":selector});
            (props, json!(["source_topic_id", "items", "title"]))
        }
        Op::Update => {
            let mut props = draft_schema();
            props["topic_id"] = id;
            props["expected_revision"] = json!({"type":"integer","minimum":1,"maximum":2147483647});
            (props, json!(["topic_id", "expected_revision", "title"]))
        }
        Op::Merge => (
            json!({"source_topic_id":id,"target_topic_id":id}),
            json!(["source_topic_id", "target_topic_id"]),
        ),
    };
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}
fn id(v: &Value) -> Result<Uuid, InferenceError> {
    serde_json::from_value(v.clone()).map_err(|_| INVALID)
}
fn draft(args: &Value) -> Result<edit::Draft, InferenceError> {
    edit::Draft {
        title: args["title"].as_str().ok_or(INVALID)?.to_owned(),
        description: args["description"].as_str().unwrap_or_default().into(),
        keywords: serde_json::from_value::<Option<Vec<String>>>(args["keywords"].clone())
            .map_err(|_| INVALID)?
            .unwrap_or_default(),
    }
    .managed()
    .map_err(error)
}

pub(crate) async fn snapshot(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    op: Op,
    args: &Value,
) -> Result<Value, InferenceError> {
    let ids = match op {
        Op::Update => {
            draft(args)?;
            vec![id(&args["topic_id"])?]
        }
        Op::Split => {
            draft(args)?;
            vec![id(&args["source_topic_id"])?]
        }
        Op::Move | Op::Merge => vec![id(&args["source_topic_id"])?, id(&args["target_topic_id"])?],
    };
    // The approval ledger fingerprints both sides of a committed mutation.
    // A retired source cannot justify another merge but remains identifiable.
    let locked = super::read::lock_change(tx, &ids, op == Op::Merge).await.map_err(storage)?;
    let rows = locked.revisions;
    if rows.len() != ids.len() {
        if op == Op::Merge && rows.first().map(|r| r.0) == Some(ids[1])
            && let Some(revision) = locked.retired
        {
            return Ok(json!({"eligible":false,"retired":revision,"target":rows}));
        }
        return Err(InferenceError::Forbidden);
    }
    let mut state = json!({"revisions":rows,"eligible":true});
    match op {
        Op::Move | Op::Split => {
            use sha2::{Digest, Sha256};
            let selected = match selection(tx, agent, user, ids[0], args).await {
                Ok(items) => items,
                Err(InferenceError::Forbidden) => {
                    state["eligible"] = json!(false);
                    // The split appends its new Topic under the same source lock.
                    let dest = if op == Op::Split {
                        locked.last_split
                            .ok_or(InferenceError::Forbidden)?
                    } else {
                        ids[1]
                    };
                    state["destination"] = json!(
                        super::read::detail(tx, dest)
                            .await
                            .map_err(storage)?
                            .ok_or(InferenceError::Forbidden)?
                    );
                    selection(tx, agent, user, dest, args).await?
                }
                Err(e) => return Err(e),
            };
            state["selection"] = json!(Sha256::digest(selected.to_string().as_bytes()).to_vec());
        }
        Op::Update => state["eligible"] = json!(args["expected_revision"] == rows[0].1),
        Op::Merge => {
            state["members"] = json!(locked.members.ok_or(InferenceError::Storage)?);
        }
    }
    Ok(state)
}

pub(crate) async fn apply(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    op: Op,
    args: &Value,
) -> Result<Value, InferenceError> {
    match op {
        Op::Move | Op::Split => transfer(tx, agent, user, args).await,
        Op::Update => Ok(json!(
            edit::update(
                tx,
                id(&args["topic_id"])?,
                serde_json::from_value(args["expected_revision"].clone()).map_err(|_| INVALID)?,
                draft(args)?,
                user
            )
            .await
            .map_err(error)?
        )),
        Op::Merge => Ok(json!(
            edit::merge(
                tx,
                id(&args["source_topic_id"])?,
                id(&args["target_topic_id"])?,
                user,
                false
            )
            .await
            .map_err(error)?
        )),
    }
}

async fn selection(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    source: Uuid,
    args: &Value,
) -> Result<Value, InferenceError> {
    let selectors = args["items"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(args));
    let mut keys = std::collections::BTreeSet::new();
    for item in selectors {
        keys.insert((
            item["item_type"].as_str().ok_or(INVALID)?,
            id(&item["item_id"])?,
        ));
    }
    let ids = keys.iter().map(|(_, i)| *i).collect::<Vec<_>>();
    // A single-kind selection needs only that section of the authorized
    // dossier. In particular a Work move never loads the document list.
    let kind = keys.first().zip(keys.last())
        .filter(|(first, last)| first.0 == last.0)
        .map(|(first, _)| first.0.to_owned());
    let mut page =
        super::content::items(tx, agent, user, source, kind, 0, i64::MAX, Some(&ids)).await?;
    let rows = page["items"]
        .as_array_mut()
        .ok_or(InferenceError::Storage)?;
    rows.retain(|row| {
        row["item_type"]
            .as_str()
            .zip(id(&row["item_id"]).ok())
            .is_some_and(|key| keys.contains(&key))
    });
    if rows.len() != keys.len() || rows.is_empty() {
        return Err(InferenceError::Forbidden);
    }
    rows.sort_by(|a, b| {
        a["item_id"]
            .as_str()
            .cmp(&b["item_id"].as_str())
            .then_with(|| a["item_type"].as_str().cmp(&b["item_type"].as_str()))
    });
    Ok(page["items"].take())
}

async fn transfer(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    args: &Value,
) -> Result<Value, InferenceError> {
    let source = id(&args["source_topic_id"])?;
    let selected = selection(tx, agent, user, source, args).await?;
    let split = args.get("items").is_some();
    let mut dest = if split {
        edit::create_record(tx, draft(args)?, user, None, "tool_split")
            .await
            .map_err(error)?
    } else {
        super::read::detail(tx, id(&args["target_topic_id"])?)
            .await
            .map_err(storage)?
            .ok_or(InferenceError::Forbidden)?
    };
    let target = dest.id;
    let mut links = Vec::new();
    let mut work = Vec::new();
    let mut messages = Vec::new();
    let mut rounds = Vec::new();
    let mut turns = Vec::new();
    for item in selected.as_array().ok_or(INVALID)? {
        let key = id(&item["item_id"])?;
        match item["item_type"].as_str() {
            Some("work") => work.push(key),
            Some("message") => messages.push(key),
            Some("conversation_round") => rounds.push(key),
            Some("voice_turn") => turns.push(key),
            Some("memory" | "document") => links.push(key),
            _ => return Err(INVALID),
        }
    }
    // Each owner repeats its live scope in the write. A partial batch cannot
    // be published if even one item changed after selection.
    if !work.is_empty()
        && crate::app::work::move_topic_items(tx, source, target, agent, &work)
            .await.map_err(storage)? != work.len() as u64
    {
        return Err(InferenceError::Forbidden);
    }
    if !messages.is_empty()
        && crate::app::messenger::move_topic_items(tx, source, target, agent, &messages)
            .await.map_err(storage)? != messages.len() as u64
    {
        return Err(InferenceError::Forbidden);
    }
    for (ids, voice) in [(&rounds, false), (&turns, true)] {
        if !ids.is_empty()
            && crate::app::topic::round_requests::move_topic_items(tx, source, target, agent, ids, voice)
                .await.map_err(storage)? != ids.len() as u64
        {
            return Err(InferenceError::Forbidden);
        }
    }
    if !links.is_empty() {
        let from = super::read::detail(tx, source)
            .await
            .map_err(storage)?
            .and_then(|t| t.memory_item_id)
            .ok_or(InferenceError::Forbidden)?;
        edit::materialize_projection(tx, &mut dest, user)
            .await
            .map_err(error)?;
        super::projections::move_topic_links(
            tx,
            (source, from),
            (
                target,
                dest.memory_item_id.ok_or(InferenceError::Forbidden)?,
            ),
            Some(&links),
        )
        .await
        .map_err(|e| error(e.into()))?;
    }
    if split {
        edit::add_relation(tx, source, "split_topic_ids", target, user)
            .await
            .map_err(storage)?;
        Ok(
            json!({"topic":dest,"moved_memory_links":links.len(),"reassigned_work_items":work.len(),
                "reassigned_messages":messages.len(),"reassigned_conversation_rounds":rounds.len(),
                "reassigned_voice_turns":turns.len(),"reassigned_voice_sessions":0}),
        )
    } else {
        let moved = selection(tx, agent, user, target, args).await?;
        Ok(json!({"source_topic_id":source,"target_topic_id":target,"item":moved[0]}))
    }
}
