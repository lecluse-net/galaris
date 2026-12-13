use super::edit;
use crate::app::{
    harness::contracts::InferenceError, services::native_capabilities::TopicChange as Op,
};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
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
    json!({"title":{"type":"string","maxLength":500},"description":{"type":"string","maxLength":4000},
            "keywords":{"type":["array","null"],"maxItems":20,"items":{"type":"string"}}})
}
pub(super) async fn create(
    tx: &mut Tx<'_>,
    user: i32,
    args: Value,
) -> Result<Value, InferenceError> {
    let schema = super::tools::Operation::Create.definition();
    if !jsonschema::validator_for(&schema["inputSchema"])
        .map_err(|_| InferenceError::Storage)?
        .is_valid(&args)
    {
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
    (json!(current) == *result)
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
            props["items"] = json!({"type":"array","minItems":1,"maxItems":500,"items":selector});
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
    .validate()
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
    let rows: Vec<(Uuid,i32)>=sqlx::query_as("SELECT id,revision FROM public.topics WHERE id=ANY($1) AND deleted_at IS NULL ORDER BY id FOR UPDATE")
        .bind(&ids).fetch_all(&mut **tx).await.map_err(storage)?;
    // The approval ledger fingerprints both sides of a committed mutation.
    // A retired source cannot justify another merge but remains identifiable.
    if rows.len() != ids.len() {
        if op == Op::Merge && rows.first().map(|r| r.0) == Some(ids[1]) {
            let retired:Option<i32>=sqlx::query_scalar("SELECT revision FROM public.topics WHERE id=$1 AND deleted_at IS NOT NULL FOR SHARE")
                .bind(ids[0]).fetch_optional(&mut **tx).await.map_err(storage)?;
            if let Some(revision) = retired {
                return Ok(json!({"eligible":false,"retired":revision,"target":rows}));
            }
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
                        let latest:Option<String>=sqlx::query_scalar("SELECT metadata->'split_topic_ids'->>-1 FROM public.topics WHERE id=$1")
                            .bind(ids[0]).fetch_one(&mut **tx).await.map_err(storage)?;
                        latest
                            .and_then(|s| s.parse::<Uuid>().ok())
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
            // Membership can change without advancing the Topic revision.
            let stamp:String=sqlx::query_scalar("SELECT encode(sha256(convert_to(coalesce(string_agg(kind||':'||ref,',' ORDER BY kind,ref),''),'UTF8')),'hex') FROM (
            SELECT 'work' AS kind,id::text ref FROM public.work WHERE topic_id=$1
            UNION ALL SELECT 'msg',id::text FROM public.messenger_messages WHERE topic_id=$1
            UNION ALL SELECT 'room',id::text FROM public.messenger_rooms WHERE topic_id=$1
            UNION ALL SELECT 'round',id::text FROM public.conversation_rounds WHERE topic_id=$1
            UNION ALL SELECT 'document',id::text FROM public.documents WHERE topic_id=$1
            UNION ALL SELECT 'data',id::text FROM public.datasets WHERE topic_id=$1
            UNION ALL SELECT 'edge',l.target_item_id::text FROM public.memory_links l JOIN public.topics t ON t.memory_item_id=l.source_item_id
            WHERE t.id=$1 AND l.deleted_at IS NULL AND l.relation_type='topic_contains') members")
                .bind(ids[0]).fetch_one(&mut **tx).await.map_err(storage)?;
            state["members"] = json!(stamp);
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
    let mut page = super::tools::items(tx, agent, user, source, None, 0, 500, Some(&ids)).await?;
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
    let mut links = vec![];
    let mut counts = [0usize; 4];
    for item in selected.as_array().ok_or(INVALID)? {
        let key = id(&item["item_id"])?;
        let (index, sql) = match item["item_type"].as_str() {
            Some("work") => (
                0,
                "UPDATE public.work SET topic_id=$2,revision=revision+CASE WHEN lease_token IS NULL THEN 1 ELSE 0 END WHERE topic_id=$1 AND id=$3 AND deleted_at IS NULL AND agent_id=$4",
            ),
            Some("message") => (
                1,
                "UPDATE public.messenger_messages SET topic_id=$2 WHERE topic_id=$1 AND id=$3 AND deleted_at IS NULL AND connection_id IN (SELECT id FROM public.connections WHERE agent_id=$4 AND active)",
            ),
            Some("conversation_round" | "voice_turn") => {
                let voice = item["item_type"] == "voice_turn";
                let changed=sqlx::query("UPDATE public.conversation_rounds SET topic_id=$2 WHERE topic_id=$1 AND id=$3 AND room_id IN (SELECT r.id FROM public.messenger_rooms r JOIN public.connections c ON c.id=r.connection_id WHERE r.deleted_at IS NULL AND c.active AND c.agent_id=$4) AND (voice_session_id IS NOT NULL)=$5")
                    .bind(source).bind(target).bind(key).bind(agent).bind(voice).execute(&mut **tx).await.map_err(storage)?;
                if changed.rows_affected() != 1 {
                    return Err(InferenceError::Forbidden);
                }
                counts[if voice { 3 } else { 2 }] += 1;
                continue;
            }
            Some("memory" | "document") => {
                links.push(key);
                continue;
            }
            _ => return Err(INVALID),
        };
        let changed = sqlx::query(sql)
            .bind(source)
            .bind(target)
            .bind(key)
            .bind(agent)
            .execute(&mut **tx)
            .await
            .map_err(storage)?;
        if changed.rows_affected() != 1 {
            return Err(InferenceError::Forbidden);
        }
        counts[index] += 1;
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
        crate::app::memory::topic_projection::move_topic_links(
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
            json!({"topic":dest,"moved_memory_links":links.len(),"reassigned_work_items":counts[0],"reassigned_messages":counts[1],"reassigned_conversation_rounds":counts[2],"reassigned_voice_turns":counts[3],"reassigned_voice_sessions":0}),
        )
    } else {
        let moved = selection(tx, agent, user, target, args).await?;
        Ok(json!({"source_topic_id":source,"target_topic_id":target,"item":moved[0]}))
    }
}
