//! Browser reads of personal Memory and the Galaris resource namespace.
//! A File role alone never grants access to projections from another domain.
use axum::{
    Json,
    body::{Body, Bytes},
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{content, uri};
use crate::{
    app::file_share::access,
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};

mod data;
pub(in crate::app::file_share) mod extra;
#[cfg(test)]
#[path = "../tests/console_browser/native/mod.rs"]
mod tests;

type Tx = Transaction<'static, Postgres>;
type Reply = Result<Json<Value>, ApiError>;

const DOMAINS: &[(&str, &str, &[&str])] = &[
    ("contact", "Contacts", &["CONTACT_ACCESS", "CONTACT_EDIT"]),
    ("code", "Code repositories", &["CODE_ACCESS"]),
    ("work", "Work", &["WORK_ACCESS", "WORK_EDIT"]),
    (
        "voice",
        "Voice conversations",
        &["VOICE_HISTORY_ACCESS", "VOICE_HISTORY_CONTROL"],
    ),
    (
        "text",
        "Text conversations",
        &["CONVERSATION_ACCESS", "CONVERSATION_CONTROL"],
    ),
    ("goal", "Goals", &["GOAL_ACCESS", "GOAL_EDIT"]),
    ("project", "Projects", &["PROJECT_ACCESS", "PROJECT_EDIT"]),
    (
        "task",
        "Project tasks",
        &["PROJECT_ACCESS", "PROJECT_EDIT"],
    ),
    ("agent", "Agent profiles", &["AGENT_ACCESS", "AGENT_EDIT"]),
    (
        "process",
        "Processes",
        &["PROCESS_READ", "PROCESS_EDIT", "PROCESS_ADMIN"],
    ),
    (
        "calendar",
        "Calendars",
        &["CALENDAR_ACCESS", "CALENDAR_EDIT"],
    ),
    ("topic", "Topics", &["TOPIC_ACCESS"]),
    ("skill", "Skills", &["SKILL_ACCESS", "SKILL_EDIT"]),
];
const MEMORY: &[&str] = &["MEMORY_ACCESS", "MEMORY_EDIT", "MEMORY_ADMIN"];

fn invalid() -> ApiError {
    super::invalid(&HeaderMap::new())
}

pub(super) fn page_index(raw: &str) -> Result<usize, ApiError> {
    match raw.parse::<usize>() {
        Ok(index) => Ok(index),
        Err(e) if *e.kind() == std::num::IntErrorKind::PosOverflow
            && raw.strip_prefix('+').unwrap_or(raw).bytes().all(|b| b.is_ascii_digit()) =>
        {
            Ok(usize::MAX)
        }
        Err(_) => Err(invalid()),
    }
}

// SQL-backed providers accept usize but bind LIMIT and OFFSET as bigint.
// A larger request already covers every row representable by PostgreSQL.
pub(super) fn sql_count(value: usize) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn missing() -> ApiError {
    super::unavailable(&HeaderMap::new())
}

struct Reference<'a> {
    kind: &'a str,
    id: Option<&'a str>,
    avatar: bool,
}

fn parse(uri: &str) -> Result<Reference<'_>, ApiError> {
    let (kind, id, avatar) = if uri == "galaris://" {
        ("", None, false)
    } else if let Some(id) = uri.strip_prefix("memory://") {
        ("memory", (!id.is_empty()).then_some(id), false)
    } else {
        let (kind, rest) = uri
            .strip_prefix("galaris://")
            .and_then(|s| s.split_once('/'))
            .ok_or_else(invalid)?;
        if kind != "goal_cycle" && !DOMAINS.iter().any(|d| d.0 == kind) {
            return Err(missing());
        }
        let avatar = kind == "agent" && rest.ends_with("/avatar");
        let rest = if avatar {
            rest.strip_suffix("/avatar").ok_or_else(invalid)?
        } else {
            rest
        };
        if avatar && rest.is_empty() {
            return Err(invalid());
        }
        (kind, (!rest.is_empty()).then_some(rest), avatar)
    };
    if let Some(id) = id {
        if matches!(kind, "agent" | "calendar") {
            if !id
                .parse::<i32>()
                .is_ok_and(|v| v > 0 && v.to_string() == id)
            {
                return Err(invalid());
            }
        } else if !Uuid::parse_str(id).is_ok_and(|v| v.to_string() == id) {
            return Err(invalid());
        }
    }
    Ok(Reference { kind, id, avatar })
}

async fn begin(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    kind: &str,
) -> Result<(Tx, std::collections::BTreeSet<String>), ApiError> {
    let kind = if kind == "goal_cycle" { "goal" } else { kind };
    let codes: Vec<_> = if kind == "memory" {
        MEMORY.to_vec()
    } else {
        DOMAINS
            .iter()
            .filter(|d| kind.is_empty() || d.0 == kind)
            .flat_map(|d| d.2.iter().copied())
            .collect()
    };
    access::for_agent_with_grants(state, actor, &HeaderMap::new(), agent, &codes, &[]).await
}

fn extra_kind(kind: &str) -> bool {
    matches!(kind, "process" | "processes" | "skill" | "project" | "task" | "project_task")
}
fn extra_uri(uri: &str) -> bool {
    uri.strip_prefix("galaris://")
        .and_then(|v| v.split('/').next())
        .is_some_and(extra_kind)
}

fn nested_goal(uri: &str) -> Option<&str> {
    let path = uri.strip_prefix("galaris://goal/")?.strip_suffix('/')?;
    let id = path.strip_suffix("/cycles").unwrap_or(path);
    Uuid::parse_str(id)
        .ok()
        .filter(|v| v.to_string() == id)
        .map(|_| id)
}

async fn goal_folder(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    id: &str,
) -> Result<(Value, Value), ApiError> {
    let (mut tx, _) = begin(state, actor, agent, "goal").await?;
    let row = data::fetch(&mut tx, "goal", agent, Some(id), "", 0, 1)
        .await?
        .pop()
        .ok_or_else(missing)?;
    tx.commit().await?;
    let mut collection = folder("goal");
    collection["uri"] = json!(format!("galaris://goal/{id}/"));
    collection["entry_name"] = json!(id);
    collection["name"] = row["title"].clone();
    collection["label_code"] = Value::Null;
    Ok((collection, describe("goal", &row)))
}

pub(in crate::app::file_share) fn folder(kind: &str) -> Value {
    let (uri, title, label) = match kind {
        "" => (
            "galaris://".to_owned(),
            "Galaris",
            "scheme_galaris".to_owned(),
        ),
        "memory" => (
            "memory://".to_owned(),
            "Galaris memory",
            "scheme_memory".to_owned(),
        ),
        "process" => (
            "galaris://processes/".to_owned(),
            "Processes",
            "collection_process".to_owned(),
        ),
        "goal_cycle" => (
            "galaris://goal_cycle/".to_owned(),
            "Goal cycles",
            "collection_goal_cycle".to_owned(),
        ),
        _ => (
            format!("galaris://{kind}/"),
            DOMAINS
                .iter()
                .find(|d| d.0 == kind)
                .map(|d| d.1)
                .unwrap_or(kind),
            format!("collection_{kind}"),
        ),
    };
    let entry = match kind {
        "" => "galaris",
        "process" => "processes",
        _ => kind,
    };
    json!({"uri":uri,"entry_name":entry,"name":title,"label_code":label,
        "is_collection":true,"media_type":"application/vnd.galaris.collection+json",
        "capabilities":["info","list","search"],"metadata":{},"indexing_status":"excluded"})
}

fn describe(kind: &str, row: &Value) -> Value {
    let id = if kind == "contact" {
        &row["memory_item_id"]
    } else {
        &row["id"]
    };
    let id = id
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| id.to_string());
    if kind == "memory" {
        return json!({"uri":format!("memory://{id}"),"entry_name":id,"name":row["name"],
            "media_type":row["media_type"],"size":row["size"],"revision":row["revision"],
            "checksum":row["checksum"],"modified_at":row["updated_at"],"metadata":row["metadata"],
            "is_collection":false,"indexing_status":"excluded","capabilities":["copy","info","read","search"]});
    }
    let label = match kind {
        "contact" => row["display_name"].as_str(),
        "agent" | "topic" | "goal" => row["title"].as_str(),
        _ => row["label"].as_str(),
    }
    .unwrap_or(&id);
    let name = if matches!(
        kind,
        "calendar" | "contact" | "topic" | "goal" | "goal_cycle" | "project" | "task"
    ) {
        label.to_owned()
    } else {
        format!("{kind}-{id}.json")
    };
    let mut metadata = json!({"label":label});
    for key in [
        "agent_id",
        "requester_agent_id",
        "goal_id",
        "work_id",
        "status",
        "service_code",
    ] {
        if !row[key].is_null() {
            metadata[key] = row[key].clone()
        }
    }
    if matches!(kind, "text" | "voice" | "work") {
        metadata["created_at"] = row["created_at"].clone()
    }
    let modified = ["updated_at", "finished_at", "created_at"]
        .iter()
        .find_map(|k| row[*k].as_str());
    json!({"uri":format!("galaris://{kind}/{id}"),"entry_name":id,"name":name,
        "is_collection":false,"media_type":format!("application/vnd.galaris.{kind}+json"),
        "modified_at":modified,"revision":row["revision"],"etag":row["etag"],"metadata":metadata,
        "indexing_status":"excluded","capabilities":["info","read"]})
}

async fn page(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    management: bool,
    limit: usize,
    cursor: Option<&str>,
    query: Option<&str>,
) -> Reply {
    let reference = parse(uri)?;
    if reference.id.is_some()
        || limit == 0
        || query.is_some_and(|q| q.trim().is_empty())
    {
        return Err(invalid());
    }
    let root_search = reference.kind.is_empty() && query.is_some();
    let (start, cursor) = match cursor.and_then(|v| v.split_once(':')) {
        Some((kind, offset)) if root_search => (
            DOMAINS
                .iter()
                .position(|d| d.0 == kind)
                .ok_or_else(invalid)?,
            offset,
        ),
        _ => (0, cursor.unwrap_or("0")),
    };
    let offset = page_index(cursor)?;
    let (mut tx, grants) = begin(state, actor, agent, reference.kind).await?;
    let mut rows = Vec::new();
    let mut remaining = offset;
    let mut next = None;
    for &(kind, _, rights) in
        DOMAINS
            .iter()
            .skip(start)
            .chain(std::iter::once(&("memory", "Galaris memory", MEMORY)))
    {
        if reference.kind.is_empty() {
            if kind == "memory" || !access::any(&grants, rights) {
                continue;
            }
            if query.is_none() {
                if remaining > 0 {
                    remaining -= 1;
                    continue;
                }
                rows.push(folder(kind));
                if rows.len() > limit {
                    break;
                }
                continue;
            }
        } else if kind != reference.kind {
            continue;
        }
        let size = limit.saturating_add(1) - rows.len();
        let q = query.unwrap_or("").trim();
        if kind == "skill" {
            continue;
        }
        let items = if extra_kind(kind) {
            extra::fetch(&mut tx, actor, agent, management, kind, q, remaining, size).await?
        } else {
            data::fetch(&mut tx, kind, agent, None, q, remaining, size)
                .await?
                .iter()
                .map(|item| describe(kind, item))
                .collect()
        };
        if root_search && items.len() == size {
            next = Some(format!("{kind}:{}", remaining.saturating_add(size - 1)));
        }
        remaining = 0;
        for descriptor in items {
            rows.push(if query.is_some(){
                json!({"resource":descriptor,"excerpt":descriptor["metadata"]["label"].as_str().or_else(||descriptor["name"].as_str())})
            }else{descriptor});
        }
        if rows.len() > limit {
            break;
        }
    }
    tx.commit().await?;
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next = next.or_else(|| more.then(|| (offset.saturating_add(limit)).to_string()));
    Ok(Json(match query {
        None => {
            json!({"uri":uri,"entries":rows,"ancestors":[],"truncated":more,"next_cursor":next,"indexing_status":"excluded"})
        }
        Some(q) => {
            json!({"uri":uri,"query":q,"mode":"name","hits":rows,"truncated":more,"next_cursor":next,"indexing_status":"excluded","degraded":false,"candidate_window_exhausted":false})
        }
    }))
}
pub(super) async fn entries(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    _management: bool,
    limit: usize,
    cursor: Option<&str>,
) -> Reply {
    if extra_uri(uri) {
        return extra::entries(state, actor, agent, uri, _management, limit, cursor).await;
    }
    if let Some(id) = nested_goal(uri) {
        let (collection, entry) = goal_folder(state, actor, agent, id).await?;
        let visible = page_index(cursor.unwrap_or("0"))? == 0
            && !uri.ends_with("/cycles/");
        let entries: Vec<Value> = visible.then_some(entry).into_iter().collect();
        return Ok(Json(
            json!({"uri":uri,"entries":entries,"ancestors":[folder(""),folder("goal"),collection],
            "indexing_status":"excluded","truncated":false,"next_cursor":null}),
        ));
    }
    page(state, actor, agent, uri, _management, limit, cursor, None).await
}
pub(super) async fn search(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    _management: bool,
    query: &str,
    cursor: Option<&str>,
) -> Reply {
    if extra_uri(uri) {
        return extra::search(state, actor, agent, uri, _management, query, cursor).await;
    }
    page(
        state,
        actor,
        agent,
        uri,
        _management,
        50,
        cursor,
        Some(query),
    )
    .await
}

async fn open(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
) -> Result<(Value, Option<Bytes>), ApiError> {
    let reference = parse(uri)?;
    let kind = reference.kind;
    let (mut tx, _) = begin(state, actor, agent, kind).await?;
    let Some(id) = reference.id else {
        tx.commit().await?;
        return Ok((folder(kind), None));
    };
    let mut row = data::fetch(&mut tx, kind, agent, Some(id), "", 0, 1)
        .await?
        .pop()
        .ok_or_else(missing)?;
    let mut descriptor = describe(kind, &row);
    let bytes = data::content(&mut tx, agent, &reference, &mut row, &mut descriptor).await?;
    descriptor["size"] = json!(bytes.len());
    tx.commit().await?;
    Ok((descriptor, Some(bytes)))
}

pub(super) async fn info(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    _management: bool,
    rights: super::MetadataAccess,
) -> Reply {
    if extra_uri(uri) {
        return extra::info(state, actor, agent, uri, _management, rights).await;
    }
    if let Some(id) = nested_goal(uri) {
        let (mut collection, _) = goal_folder(state, actor, agent, id).await?;
        if uri.ends_with("/cycles/") {
            collection = folder("goal_cycle");
            collection["uri"] = json!(uri);
            collection["entry_name"] = json!("cycles");
        }
        return Ok(Json(collection));
    }
    Ok(Json(open(state, actor, agent, uri).await?.0))
}

pub(super) async fn content(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    _management: bool,
    preview: bool,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    if extra_uri(uri) {
        return extra::content(state, actor, agent, uri, _management, preview, headers).await;
    }
    let (item, bytes) = open(state, actor, agent, uri).await?;
    let bytes = bytes.ok_or_else(invalid)?;
    bytes_response(&item, bytes, preview, headers)
}

pub(super) fn bytes_response(
    item: &Value,
    bytes: Bytes,
    preview: bool,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let (media, disposition) =
        content::presentation(item["media_type"].as_str().ok_or_else(invalid)?, preview);
    let size = bytes.len() as u64;
    let mut builder = Response::builder()
        .header(header::CONTENT_TYPE, media)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'",
        )
        .header(
            header::CONTENT_DISPOSITION,
            format!(
                "{disposition}; filename*=UTF-8''{}",
                uri::encode(item["name"].as_str().ok_or_else(invalid)?, b"")
            ),
        );
    let ranges: Vec<_> = headers.get_all(header::RANGE).iter().collect();
    let body = match ranges.as_slice() {
        [] => bytes,
        [range] => {
            let Some((start, len)) = range
                .to_str()
                .ok()
                .and_then(|v| content::parse_range(v, size))
            else {
                return content::unsatisfiable(size);
            };
            builder = builder.status(StatusCode::PARTIAL_CONTENT).header(
                header::CONTENT_RANGE,
                format!("bytes {start}-{}/{}", start + len - 1, size),
            );
            bytes.slice(start as usize..(start + len) as usize)
        }
        _ => return content::unsatisfiable(size),
    };
    builder
        .header(header::CONTENT_LENGTH, body.len())
        .body(Body::from(body))
        .map_err(|_| ApiError::internal())
}
