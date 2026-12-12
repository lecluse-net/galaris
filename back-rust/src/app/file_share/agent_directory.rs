//! Character-paged JSON for a live directory entry. Work and File Sharing
//! admission precede dispatch and are repeated for every receipt verification.
use super::{documentation_navigation as nav, documentation_read};
use crate::app::{agent::directory::profile, harness::contracts::InferenceError};
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};

const ROOT: &str = "galaris://agent/";
const MEDIA: &str = "application/vnd.galaris.agent+json";
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid agent profile arguments.");

fn descriptor(id: i32, title: &str) -> Value {
    json!({"uri":format!("{ROOT}{id}"),"name":format!("agent-{id}.json"),
        "entry_name":id.to_string(),"is_collection":false,"media_type":MEDIA,
        "indexing_status":"excluded","capabilities":["info","read"],"metadata":{"label":title}})
}

pub(super) fn collection() -> Value {
    nav::collection_descriptor(
        ROOT,
        "Agent profiles",
        "collection_agent",
        "agent",
        "application/vnd.galaris.collection+json",
        json!({}),
    )
}

fn identifier(uri: &str) -> Result<i32, InferenceError> {
    let id = uri.strip_prefix(ROOT).ok_or(INVALID)?;
    id.parse::<i32>()
        .ok()
        .filter(|v| *v > 0 && v.to_string() == id)
        .ok_or(INVALID)
}

pub(crate) async fn read(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    name: &str,
    args: Map<String, Value>,
) -> Result<Value, InferenceError> {
    if name == "file_read" {
        let (uri, offset, limit) =
            documentation_read::parse_arguments(args).map_err(|_| INVALID)?;
        let payload = profile::resource(tx, agent, identifier(&uri)?).await?;
        let source = serde_json::to_string_pretty(&payload).map_err(|_| InferenceError::Storage)?;
        let total = source.chars().count();
        let start = offset.min(total);
        let end = (start + limit).min(total);
        let content: String = source.chars().skip(start).take(end - start).collect();
        let mut page = json!({"uri":uri,"indexing_status":"excluded","media_type":MEDIA,"encoding":"utf-8",
            "content":content,"start":start,"end":end,"total":total});
        if end < total {
            page["next_offset"] = json!(end);
        }
        return Ok(page);
    }
    let tool = match name {
        "file_info" => nav::Tool::Info,
        "file_list" => nav::Tool::List,
        _ => return Err(INVALID),
    };
    let (uri, operation) = nav::parse_arguments(tool, args).map_err(|_| INVALID)?;
    match operation {
        nav::Operation::Info if uri == ROOT => Ok(collection()),
        nav::Operation::Info => {
            let id = identifier(&uri)?;
            let payload = profile::resource(tx, agent, id).await?;
            let mut item = descriptor(id, &payload.title);
            item["size"] = json!(
                serde_json::to_vec_pretty(&payload)
                    .map_err(|_| InferenceError::Storage)?
                    .len()
            );
            Ok(item)
        }
        nav::Operation::List { limit, cursor } if uri == ROOT => {
            let offset = nav::root_offset(&cursor).map_err(|_| INVALID)?;
            let rows = profile::resources(
                tx,
                agent,
                i64::try_from(offset).map_err(|_| INVALID)?,
                limit as i64 + 1,
            )
            .await?;
            let more = rows.len() > limit;
            let entries = rows
                .into_iter()
                .take(limit)
                .map(|(id, title)| descriptor(id, &title))
                .collect();
            Ok(nav::listing(
                ROOT,
                entries,
                more,
                more.then(|| (offset + limit).to_string()),
            ))
        }
        _ => Err(INVALID),
    }
}
