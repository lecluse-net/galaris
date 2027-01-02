//! An agent opens a Goal folder to discover the current revision and its cycles.
//! The first page includes the Goal itself, so cycle offsets start one row later.
use super::{documentation_navigation as nav, documentation_read};
use crate::app::{file_share::providers::goal::resources, inference::contracts::InferenceError};
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

#[cfg(test)]
#[path = "tests/goal_directory/mod.rs"]
mod tests;

const ROOT: &str = "galaris://goal/";
const CYCLES: &str = "galaris://goal_cycle/";
const COLLECTION: &str = "application/vnd.galaris.collection+json";
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid Goal resource arguments.");
type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) fn handles(uri: &str) -> bool {
    uri.starts_with(ROOT) || uri.starts_with(CYCLES)
}

pub(super) fn collection() -> Value {
    nav::collection_descriptor(
        ROOT,
        "Goals",
        "collection_goal",
        "goal",
        COLLECTION,
        json!({}),
    )
}

enum Route {
    Goals,
    Folder(Uuid),
    Recent(Uuid),
    Item(&'static str, Uuid),
}

fn route(uri: &str) -> Result<Route, InferenceError> {
    let (kind, path) = if let Some(path) = uri.strip_prefix(ROOT) {
        ("goal", path)
    } else {
        ("goal_cycle", uri.strip_prefix(CYCLES).ok_or(INVALID)?)
    };
    if path.is_empty() {
        return Ok(Route::Goals);
    }
    let (raw, suffix) = path
        .split_once('/')
        .map_or((path, None), |(id, s)| (id, Some(s)));
    let id = Uuid::parse_str(raw).map_err(|_| INVALID)?;
    if id.to_string() != raw {
        return Err(INVALID);
    }
    match suffix {
        None => Ok(Route::Item(kind, id)),
        Some("") => Ok(Route::Folder(id)),
        Some("cycles/") if kind == "goal" => Ok(Route::Recent(id)),
        _ => Err(INVALID),
    }
}

fn folder(goal: &Value) -> Result<Value, InferenceError> {
    let id = goal["id"].as_str().ok_or(InferenceError::Storage)?;
    Ok(
        json!({"uri":format!("{ROOT}{id}/"),"name":goal["title"],"entry_name":id,
        "is_collection":true,"media_type":COLLECTION,"capabilities":["info","list"],
        "indexing_status":"excluded","metadata":{}}),
    )
}

fn descriptor(kind: &str, row: &Value) -> Result<Value, InferenceError> {
    let id = row["id"].as_str().ok_or(InferenceError::Storage)?;
    let label = if kind == "goal" {
        row["title"]
            .as_str()
            .ok_or(InferenceError::Storage)?
            .to_owned()
    } else {
        format!(
            "{:04}",
            row["sequence"].as_i64().ok_or(InferenceError::Storage)?
        )
    };
    let mut item = json!({"uri":format!("galaris://{kind}/{id}"),"name":label,"entry_name":id,
        "is_collection":false,"media_type":format!("application/vnd.galaris.{kind}+json"),
        "indexing_status":"excluded","capabilities":["info","read"],"metadata":{"label":label}});
    for field in ["agent_id", "status", "goal_id", "work_id"] {
        if !row[field].is_null() {
            item["metadata"][field] = row[field].clone();
        }
    }
    if let Some(stamp) = ["updated_at", "finished_at", "created_at"]
        .iter()
        .find_map(|k| row[*k].as_str())
    {
        item["modified_at"] = json!(stamp);
    }
    if let Some(revision) = row["revision"].as_i64() {
        item["revision"] = json!(revision);
    }
    Ok(item)
}

pub(super) async fn authorize_observation(
    tx: &mut Tx<'_>, agent: i32, root: &str, uris: &[&str], listing: bool,
) -> Result<(), InferenceError> {
    let mut goals = std::collections::BTreeSet::new();
    let mut cycles = Vec::new();
    let mut parent = None;
    if handles(root) && let Route::Folder(id) | Route::Recent(id) = route(root)? {
        parent = Some(id);
        goals.insert(id);
    }
    for uri in uris {
        match route(uri)? {
            Route::Goals => {}
            Route::Folder(id) | Route::Recent(id) | Route::Item("goal", id) => { goals.insert(id); }
            Route::Item("goal_cycle", id) => cycles.push(id),
            _ => return Err(InferenceError::Forbidden),
        }
    }
    if goals.is_empty() && cycles.is_empty() { return Ok(()); }
    resources::authorize_observation(
        tx, agent, &goals.into_iter().collect::<Vec<_>>(), &cycles, listing && parent.is_none(), parent,
    ).await
}

#[cfg(test)]
pub(crate) async fn read(
    tx: &mut Tx<'_>,
    agent: i32,
    name: &str,
    args: Map<String, Value>,
    turn: Option<Uuid>,
) -> Result<Value, InferenceError> {
    read_with_references(tx, agent, name, args, turn, &mut None).await
}

pub(crate) async fn read_with_references(
    tx: &mut Tx<'_>, agent: i32, name: &str, args: Map<String, Value>, turn: Option<Uuid>,
    references: &mut Option<Box<super::directory_receipts::References>>,
) -> Result<Value, InferenceError> {
    if name == "file_read" {
        let (uri, offset, limit) =
            documentation_read::parse_arguments(args).map_err(|_| INVALID)?;
        let Route::Item(kind, id) = route(&uri)? else {
            return Err(INVALID);
        };
        let row = resources::fetch(tx, agent, kind, id, turn).await?;
        if let Some(parent) = row["parent_goal_id"].as_str() {
            let id = Uuid::parse_str(parent).map_err(|_| InferenceError::Storage)?;
            *references = Some(Box::new(super::directory_receipts::References::ParentGoal(id)));
        }
        let revision = row["revision"].as_i64();
        let source = nav::encode_resource(row)?;
        let mut page = nav::json_page(
            &uri,
            &format!("application/vnd.galaris.{kind}+json"),
            &source,
            offset,
            limit,
        );
        if let Some(revision) = revision {
            page["revision"] = json!(revision);
        }
        return Ok(page);
    }
    let tool = match name {
        "file_list" => nav::Tool::List,
        "file_info" => nav::Tool::Info,
        _ => return Err(INVALID),
    };
    let (uri, operation) = nav::parse_arguments(tool, args).map_err(|_| INVALID)?;
    let route = route(&uri)?;
    match operation {
        nav::Operation::Info => match route {
            Route::Goals if uri == ROOT => Ok(collection()),
            Route::Goals | Route::Recent(_) => {
                if let Route::Recent(id) = route {
                    resources::fetch(tx, agent, "goal", id, turn).await?;
                }
                Ok(nav::collection_descriptor(
                    &uri,
                    "Goal cycles",
                    "collection_goal_cycle",
                    "goal_cycle",
                    COLLECTION,
                    json!({}),
                ))
            }
            Route::Folder(id) => folder(&resources::fetch(tx, agent, "goal", id, turn).await?),
            Route::Item(kind, id) => {
                let row = resources::fetch(tx, agent, kind, id, turn).await?;
                let mut item = descriptor(kind, &row)?;
                if kind == "goal" {
                    item["name"] = json!(format!("goal-{id}.json"));
                }
                item["size"] = json!(nav::encode_resource(row)?.len());
                Ok(item)
            }
        },
        nav::Operation::List { limit, cursor } => {
            let offset = i64::try_from(nav::root_offset(&cursor).map_err(|_| INVALID)?)
                .map_err(|_| INVALID)?;
            let mut entries = Vec::new();
            let mut ancestors = Vec::new();
            match route {
                Route::Goals => {
                    for row in resources::list(tx, agent, None, offset, limit as i64 + 1).await? {
                        entries.push(folder(&row)?);
                    }
                }
                Route::Folder(id) | Route::Recent(id) => {
                    let goal = resources::fetch(tx, agent, "goal", id, turn).await?;
                    let recent = matches!(route, Route::Recent(_));
                    if !recent {
                        ancestors = vec![nav::root_descriptor(), collection(), folder(&goal)?];
                        if offset == 0 {
                            let mut entry = descriptor("goal", &goal)?;
                            entry["metadata"]["sort_order"] = json!(0);
                            entries.push(entry);
                        }
                    }
                    let fetch = (limit - entries.len() + 1) as i64;
                    let rows = if recent {
                        resources::recent_cycles(tx, agent, id, offset, fetch).await?
                    } else {
                        resources::list(tx, agent, Some(id), (offset - 1).max(0), fetch).await?
                    };
                    for row in rows {
                        let mut entry = descriptor("goal_cycle", &row)?;
                        if !recent {
                            entry["metadata"]["sort_order"] = row["sequence"].clone();
                        }
                        entries.push(entry);
                    }
                }
                Route::Item(..) => return Err(INVALID),
            }
            let more = entries.len() > limit;
            entries.truncate(limit);
            let mut page = nav::listing(
                &uri,
                entries,
                more,
                more.then(|| offset.saturating_add(limit as i64).to_string()),
            );
            page["ancestors"] = Value::Array(ancestors);
            Ok(page)
        }
    }
}

pub(super) async fn matching(
    tx: &mut Tx<'_>,
    agent: i32,
    uri: &str,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<(Value, Value)>, InferenceError> {
    let (cycles, goal) = match route(uri)? {
        Route::Goals => (uri == CYCLES, None),
        Route::Folder(id) | Route::Recent(id) => (true, Some(id)),
        Route::Item(..) => return Err(INVALID),
    };
    resources::matching(tx, agent, cycles, goal, query, offset, limit)
        .await?
        .into_iter()
        .map(|row| {
            let item = if cycles {
                descriptor("goal_cycle", &row)?
            } else {
                folder(&row)?
            };
            Ok((item, row))
        })
        .collect()
}
