//! Process definitions and read-only run snapshots. Process owns access,
//! lineage and filtering. No resource read advances or refreshes an engine.
use super::{documentation_navigation as nav, documentation_read, documentation_uri::decode};
use crate::app::{
    inference::contracts::InferenceError,
    process::resources::{self, attachments, provenance, runs},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;
type Result<T> = std::result::Result<T, InferenceError>;
const ROOT: &str = "galaris://processes/";
const EXTERNAL: &str = "galaris://process/";
pub(super) const RUNS: &str = "galaris://processes/runs/";
const INVALID: InferenceError =
    InferenceError::InvalidRequest("Invalid Process resource arguments.");
const JSON: &str = "application/json";
const MEDIA: &str = "application/vnd.galaris.process+json";

pub(crate) fn handles(uri: &str) -> bool {
    uri.starts_with(ROOT) || uri.starts_with(EXTERNAL)
}

fn folder(uri: &str, name: &str, key: &str) -> Value {
    nav::collection_descriptor(
        uri,
        name,
        &format!("collection_{key}"),
        key,
        "application/vnd.galaris.collection+json",
        json!({}),
    )
}

pub(super) fn collection() -> Value {
    folder(ROOT, "Processes", "process")
}

enum Target {
    Definitions(bool),
    Definition(String, bool),
    Runs,
    Run(Uuid),
    Data(Uuid),
    Attachments(Uuid),
    Attachment(Uuid, Uuid),
    Origin(Uuid, String),
}

fn identifier(raw: &str) -> Result<Uuid> {
    Uuid::parse_str(raw)
        .ok()
        .filter(|id| id.to_string() == raw)
        .ok_or(INVALID)
}

fn parse(uri: &str) -> Result<Target> {
    if uri.contains(['?', '#', '\\']) {
        return Err(INVALID);
    }
    if let Some(path) = uri.strip_prefix(RUNS) {
        if path.is_empty() {
            return Ok(Target::Runs);
        }
        let (raw, rest) = path
            .split_once('/')
            .map_or((path, None), |(a, b)| (a, Some(b)));
        let id = identifier(raw)?;
        return match rest {
            None => Ok(Target::Run(id)),
            Some("data") => Ok(Target::Data(id)),
            Some("attachments/") => Ok(Target::Attachments(id)),
            Some(path) if path.starts_with("attachments/") => Ok(Target::Attachment(
                id,
                identifier(&path["attachments/".len()..])?,
            )),
            Some(path) if path.starts_with("input-provenance/") => {
                let name = decode(&path["input-provenance/".len()..]).map_err(|_| INVALID)?;
                if name.is_empty() || path.ends_with('/') {
                    return Err(INVALID);
                }
                Ok(Target::Origin(id, name))
            }
            _ => Err(INVALID),
        };
    }
    let native = uri.starts_with(ROOT);
    let path = uri
        .strip_prefix(if native { ROOT } else { EXTERNAL })
        .ok_or(INVALID)?;
    if path.is_empty() {
        return Ok(Target::Definitions(native));
    }
    let key = decode(path).map_err(|_| INVALID)?;
    if key.contains(['/', '\\'])
        || key.trim().is_empty()
        || key.chars().count() > 255
        || matches!(key.as_str(), "." | "..")
    {
        return Err(INVALID);
    }
    Ok(Target::Definition(key, native))
}

fn entry(uri: &str, name: &str, media: &str) -> Value {
    json!({"uri":uri,"entry_name":uri.rsplit('/').next(),"name":name,"media_type":media,
        "is_collection":false,"indexing_status":"excluded","capabilities":["info","read"],"metadata":{}})
}

fn definition(row: &Value) -> Result<Value> {
    let key = row["native_code"]
        .as_str()
        .or_else(|| row["workflow_id"].as_str())
        .ok_or(InferenceError::Storage)?;
    let uri = row["resource_uri"]
        .as_str()
        .ok_or(InferenceError::Storage)?;
    parse(uri)?;
    let mut item = entry(uri, &format!("process-{key}.json"), MEDIA);
    item["entry_name"] = json!(key);
    for field in ["service_code", "native_code", "label"] {
        if !row[field].is_null() {
            item["metadata"][field] = row[field].clone();
        }
    }
    if let Some(stamp) = row["updated_at"]
        .as_str()
        .or_else(|| row["created_at"].as_str())
    {
        item["modified_at"] = json!(stamp);
    }
    if row["revision"].is_number() {
        item["revision"] = row["revision"].clone();
    }
    Ok(item)
}

fn run_descriptor(row: &Value) -> Result<Value> {
    let id = row["id"].as_str().ok_or(InferenceError::Storage)?;
    let label = row["label"]
        .as_str()
        .or_else(|| row["process_label"].as_str())
        .unwrap_or(id);
    let name = format!(
        "{label} · {} · {:.8}",
        row["status"].as_str().unwrap_or_default(),
        id
    );
    let mut item = entry(&format!("{RUNS}{id}"), &name, JSON);
    item["modified_at"] = row["created_at"].clone();
    Ok(item)
}

fn attachment(row: Value) -> Result<Value> {
    let uri = row["uri"].as_str().ok_or(InferenceError::Storage)?;
    let mut item = entry(
        uri,
        row["name"].as_str().ok_or(InferenceError::Storage)?,
        row["media_type"]
            .as_str()
            .unwrap_or("application/octet-stream"),
    );
    for field in ["checksum", "size"] {
        if !row[field].is_null() {
            item[field] = row[field].clone();
        }
    }
    Ok(item)
}

pub(super) async fn reply_names(
    tx: &mut Tx<'_>, run: Uuid, agent: i32, user: i32, references: &[String],
) -> Result<Vec<(String, String)>> {
    let files: Vec<_> = references.iter().filter_map(|uri| match parse(uri) {
        Ok(Target::Attachment(id, file)) if id == run => Some(file),
        _ => None,
    }).collect();
    attachments::reply_names(tx, run, agent, user, &files).await.map_err(Into::into)
}

pub(super) async fn matching(
    tx: &mut Tx<'_>,
    agent: i32,
    uri: &str,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<(Value, Value)>> {
    match parse(uri)? {
        Target::Definitions(_) => resources::matching(tx, agent, query, offset, limit)
            .await?
            .into_iter()
            .map(|row| Ok((definition(&row)?, row)))
            .collect(),
        Target::Runs => runs::matching(tx, agent, query, offset, limit)
            .await?
            .into_iter()
            .map(|row| Ok((run_descriptor(&row)?, row)))
            .collect(),
        _ => Err(INVALID),
    }
}

pub(super) async fn authorize_observation(
    tx: &mut Tx<'_>, agent: i32, root: &str, uris: &[&str], listing: bool,
) -> Result<()> {
    let mut keys = [Vec::new(), Vec::new()];
    let mut runs = Vec::new();
    let mut native = std::collections::BTreeSet::new();
    let mut files = std::collections::BTreeMap::<_, Vec<_>>::new();
    if handles(root) && let Target::Attachments(id) = parse(root)? {
        native.insert(id);
    }
    for uri in uris {
        match parse(uri)? {
            Target::Definitions(_) | Target::Runs => {}
            Target::Definition(key, local) => keys[usize::from(local)].push(key),
            Target::Run(id) => runs.push(id),
            Target::Data(id) | Target::Attachments(id) => { native.insert(id); }
            Target::Attachment(id, file) => files.entry(id).or_default().push(file),
            Target::Origin(id, name) => {
                // Metadata admission checks the launcher and the declared input,
                // without fetching any input value or resolving its references.
                Box::pin(provenance::fetch(tx, agent, id, &name, true)).await?;
            }
        }
    }
    for (index, group) in keys.into_iter().enumerate() {
        if !group.is_empty() {
            resources::authorize_definitions(tx, agent, &group, index == 1, listing).await?;
        }
    }
    if !runs.is_empty() { runs::authorize_observation(tx, agent, &runs, false).await?; }
    for (id, entries) in files {
        attachments::authorize_observation(tx, agent, id, &entries).await?;
        native.remove(&id);
    }
    if !native.is_empty() {
        runs::authorize_observation(tx, agent, &native.into_iter().collect::<Vec<_>>(), true).await?;
    }
    Ok(())
}

async fn listing(
    tx: &mut Tx<'_>,
    agent: i32,
    uri: &str,
    limit: usize,
    cursor: &str,
) -> Result<Value> {
    let offset =
        i64::try_from(nav::root_offset(cursor).map_err(|_| INVALID)?).map_err(|_| INVALID)?;
    let mut entries = Vec::new();
    let count = limit as i64 + 1;
    match parse(uri)? {
        Target::Definitions(native) => {
            if native && offset == 0 {
                entries.push(folder(RUNS, "Runs", "runs"));
            }
            let start = (offset - i64::from(native)).max(0);
            let rows =
                resources::matching(tx, agent, "", start, count - entries.len() as i64).await?;
            for row in rows {
                entries.push(definition(&row)?);
            }
        }
        Target::Runs => {
            for row in runs::matching(tx, agent, "", offset, count).await? {
                entries.push(run_descriptor(&row)?);
            }
        }
        Target::Attachments(id) => {
            for row in attachments::list(tx, agent, id, offset, count).await? {
                entries.push(attachment(row)?);
            }
        }
        _ => return Err(INVALID),
    }
    let more = entries.len() > limit;
    entries.truncate(limit);
    Ok(nav::listing(
        uri,
        entries,
        more,
        more.then(|| offset.saturating_add(limit as i64).to_string()),
    ))
}

fn selection(selector: Option<&str>) -> Result<(i64, i64, &'static [&'static str])> {
    let Some(s) = selector else {
        return Ok((1, 0, &[]));
    };
    let (prefix, raw) = s.rsplit_once('/').ok_or(INVALID)?;
    if !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(INVALID);
    }
    let n = raw.parse::<i64>().map_err(|_| INVALID)?;
    match prefix {
        "/nodes" if n > 0 => Ok((
            n,
            0,
            &["nodes", "page", "page_size", "total", "next_node_page"],
        )),
        "/events" => Ok((1, n, &["events", "event_cursor", "next_event_cursor"])),
        _ => Err(INVALID),
    }
}

async fn open(
    tx: &mut Tx<'_>,
    agent: i32,
    uri: &str,
    selector: Option<&str>,
    range: Option<(usize, usize)>,
    references: &mut Option<Box<super::directory_receipts::References>>,
) -> Result<Value> {
    let target = parse(uri)?;
    if selector.is_some() && !matches!(target, Target::Run(_)) {
        return Err(INVALID);
    }
    let (mut item, body) = match target {
        Target::Definitions(_) if range.is_none() => {
            return Ok(folder(uri, "Processes", "process"));
        }
        Target::Runs if range.is_none() => return Ok(folder(uri, "Runs", "runs")),
        Target::Attachments(id) if range.is_none() => {
            attachments::list(tx, agent, id, 0, 1).await?;
            return Ok(folder(uri, "attachments", "attachments"));
        }
        Target::Attachment(id, file) => {
            let (meta, bytes) = attachments::fetch(tx, agent, id, file, range.is_some()).await?;
            let item = attachment(meta)?;
            let Some((offset, limit)) = range else {
                return Ok(item);
            };
            let (source, encoding) = match String::from_utf8(bytes.ok_or(InferenceError::Storage)?)
            {
                Ok(s) => (s, "utf-8"),
                Err(e) => (STANDARD.encode(e.as_bytes()), "base64"),
            };
            let mut page = nav::json_page(
                uri,
                item["media_type"].as_str().ok_or(InferenceError::Storage)?,
                &source,
                offset,
                limit,
            );
            page["encoding"] = json!(encoding);
            return Ok(page);
        }
        Target::Definition(key, native) => {
            let row = Box::pin(resources::fetch(tx, agent, &key, native)).await?;
            let item = definition(&row)?;
            (item, nav::encode_resource(row)?)
        }
        Target::Run(id) => {
            let (page, after, fields) = selection(selector)?;
            let mut row = Box::pin(runs::fetch(tx, agent, id, page, after)).await?;
            let mut item = run_descriptor(&row)?;
            item["name"] = row["label"]
                .as_str()
                .or_else(|| row["process_label"].as_str())
                .map_or_else(|| json!(id), |s| json!(s));
            if let Some(key) = fields.first() {
                if !row[*key].is_array() {
                    return Err(INVALID);
                }
                row.as_object_mut()
                    .ok_or(InferenceError::Storage)?
                    .retain(|k, _| fields.contains(&k.as_str()));
            }
            (
                item,
                serde_json::to_string_pretty(&row).map_err(|_| InferenceError::Storage)?,
            )
        }
        Target::Data(id) => {
            let (data, revision) = runs::data(tx, agent, id).await?;
            let mut item = entry(uri, "data.json", JSON);
            item["revision"] = json!(revision);
            (
                item,
                serde_json::to_string_pretty(&data).map_err(|_| InferenceError::Storage)?,
            )
        }
        Target::Origin(id, name) => {
            let row = Box::pin(provenance::fetch(tx, agent, id, &name, range.is_none())).await?;
            let current = &row["current"];
            let sources = [current, &current["resource"], &current["resource"]["conversion"]["source"]]
                .into_iter().filter(|part| part["accessible"] == true)
                .filter_map(|part| part["reference"].as_str().map(str::to_owned))
                .collect::<Vec<_>>();
            if !sources.is_empty() {
                *references = Some(Box::new(super::directory_receipts::References::ProcessSources(id, sources)));
            }
            let item = entry(uri, "input-provenance.json", JSON);
            if range.is_none() {
                return Ok(item);
            }
            (
                item,
                serde_json::to_string_pretty(&row).map_err(|_| InferenceError::Storage)?,
            )
        }
        _ => return Err(INVALID),
    };
    if let Some((offset, limit)) = range {
        let mut page = nav::json_page(
            uri,
            item["media_type"].as_str().ok_or(InferenceError::Storage)?,
            &body,
            offset,
            limit,
        );
        if item["revision"].is_number() {
            page["revision"] = item["revision"].clone();
        }
        Ok(page)
    } else {
        item["size"] = json!(body.len());
        Ok(item)
    }
}

#[cfg(test)]
pub(crate) async fn read(
    tx: &mut Tx<'_>,
    agent: i32,
    name: &str,
    args: Map<String, Value>,
) -> Result<Value> {
    read_with_references(tx, agent, name, args, &mut None).await
}

pub(crate) async fn read_with_references(
    tx: &mut Tx<'_>, agent: i32, name: &str, mut args: Map<String, Value>,
    references: &mut Option<Box<super::directory_receipts::References>>,
) -> Result<Value> {
    let tool = match name {
        "file_read" => {
            let selector = match args.remove("selector") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s),
                _ => return Err(INVALID),
            };
            let (uri, offset, limit) =
                documentation_read::parse_arguments(args).map_err(|_| INVALID)?;
            return open(tx, agent, &uri, selector.as_deref(), Some((offset, limit)), references).await;
        }
        "file_info" => nav::Tool::Info,
        "file_list" => nav::Tool::List,
        _ => return Err(INVALID),
    };
    let (uri, op) = nav::parse_arguments(tool, args).map_err(|_| INVALID)?;
    match op {
        nav::Operation::Info => open(tx, agent, &uri, None, None, references).await,
        nav::Operation::List { limit, cursor } => listing(tx, agent, &uri, limit, &cursor).await,
    }
}

pub(crate) fn agent_attachment_sql() -> String {
    include_str!("process_attachment.sql")
        .replace("/* local delegation */", crate::app::file_share::providers::services::process_administration_sql())
}
