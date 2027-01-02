//! Flat Galaris collections. Each domain filters and locks its own records.
//! File Sharing handles canonical URIs, descriptors and character paging.
use super::{documentation_navigation as nav, documentation_read};
use crate::app::{
    file_share::{
        execution_port::work, providers::{calendar, code, contact, project, topic}, round_requests,
    },
    inference::contracts::InferenceError,
};
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

#[cfg(test)]
#[path = "tests/resource_directory/mod.rs"]
mod tests;

type Tx<'a> = Transaction<'a, Postgres>;
type Result<T> = std::result::Result<T, InferenceError>;
const INVALID: InferenceError =
    InferenceError::InvalidRequest("Invalid Galaris resource arguments.");

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Work,
    Contact,
    Code,
    Voice,
    Text,
    Project,
    ProjectTask,
    Calendar,
    Topic,
}

struct Directory {
    kind: Kind,
    key: &'static str,
    label: &'static str,
}

const DIRECTORIES: &[Directory] = &[
    Directory {
        kind: Kind::Work,
        key: "work",
        label: "Work",
    },
    Directory {
        kind: Kind::Contact,
        key: "contact",
        label: "Contacts",
    },
    Directory {
        kind: Kind::Code,
        key: "code",
        label: "Code repositories",
    },
    Directory {
        kind: Kind::Voice,
        key: "voice",
        label: "Voice conversations",
    },
    Directory {
        kind: Kind::Text,
        key: "text",
        label: "Text conversations",
    },
    Directory {
        kind: Kind::Project,
        key: "project",
        label: "Projects",
    },
    Directory {
        kind: Kind::ProjectTask,
        key: "task",
        label: "Project tasks",
    },
    Directory {
        kind: Kind::Calendar,
        key: "calendar",
        label: "Calendars",
    },
    Directory {
        kind: Kind::Topic,
        key: "topic",
        label: "Topics",
    },
];

fn parse(uri: &str) -> Result<(&'static Directory, &str)> {
    let (key, path) = uri
        .strip_prefix("galaris://")
        .and_then(|s| s.split_once('/'))
        .ok_or(INVALID)?;
    let key = if key == "project_task" { "task" } else { key };
    let dir = DIRECTORIES.iter().find(|d| d.key == key).ok_or(INVALID)?;
    Ok((dir, path))
}

/// Historical task locators are accepted on input. Descriptors always use
/// the canonical collection name. Both must still identify the same object.
pub(super) fn same_target(request: &str, returned: &str) -> bool {
    matches!((parse(request), parse(returned)),
        (Ok((from, a)), Ok((to, b))) if from.kind == to.kind && a == b)
}

pub(crate) fn handles(uri: &str) -> bool {
    parse(uri).is_ok()
}

pub(super) fn collections() -> impl Iterator<Item = Value> {
    DIRECTORIES.iter().map(Directory::collection)
}

pub(super) fn roots() -> impl Iterator<Item = String> {
    DIRECTORIES.iter().map(Directory::root)
}

fn uuid(raw: &str) -> Result<Uuid> {
    Uuid::parse_str(raw)
        .ok()
        .filter(|id| id.to_string() == raw)
        .ok_or(INVALID)
}

fn number(raw: &str) -> Result<i32> {
    raw.parse::<i32>()
        .ok()
        .filter(|id| *id > 0 && id.to_string() == raw)
        .ok_or(INVALID)
}

impl Directory {
    fn root(&self) -> String {
        format!("galaris://{}/", self.key)
    }
    fn media(&self) -> String {
        format!("application/vnd.galaris.{}+json", self.key)
    }
    fn collection(&self) -> Value {
        nav::collection_descriptor(
            &self.root(),
            self.label,
            &format!("collection_{}", self.key),
            self.key,
            "application/vnd.galaris.collection+json",
            json!({}),
        )
    }

    async fn fetch(&self, tx: &mut Tx<'_>, agent: i32, path: &str) -> Result<Value> {
        match self.kind {
            Kind::Work => work::resources::fetch(tx, agent, uuid(path)?).await,
            Kind::Contact => contact::directory_resources::fetch(tx, agent, uuid(path)?).await,
            Kind::Code => code::resources::fetch(tx, agent, uuid(path)?).await,
            Kind::Voice | Kind::Text => {
                Box::pin(round_requests::fetch(
                    tx,
                    agent,
                    self.key,
                    uuid(path)?,
                ))
                .await
            }
            Kind::Project => Box::pin(project::resources::agent_projects(
                tx, agent, Some(number(path)?), "", 0, 1,
            )).await?.pop().ok_or(InferenceError::Forbidden),
            Kind::ProjectTask => {
                Box::pin(project::resources::fetch(tx, agent, number(path)?)).await
            }
            Kind::Calendar => calendar::resources::fetch(tx, agent, number(path)?).await,
            Kind::Topic => topic::resources::fetch(tx, agent, uuid(path)?).await,
        }
    }

    async fn rows(
        &self,
        tx: &mut Tx<'_>,
        agent: i32,
        query: &str,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<Value>> {
        match self.kind {
            Kind::Work if query.is_empty() => work::resources::list(tx, agent, offset, limit).await,
            Kind::Work => work::resources::matching(tx, agent, query, offset, limit).await,
            Kind::Contact => {
                Box::pin(contact::directory_resources::matching(
                    tx, agent, query, offset, limit,
                ))
                .await
            }
            Kind::Code => code::resources::matching(tx, agent, query, offset, limit).await,
            Kind::Voice | Kind::Text => {
                round_requests::matching(tx, agent, self.key, query, offset, limit).await
            }
            Kind::Project => Box::pin(project::resources::agent_projects(
                tx, agent, None, query, offset, limit,
            )).await,
            Kind::ProjectTask => {
                Box::pin(project::resources::matching(
                    tx, agent, query, offset, limit,
                ))
                .await
            }
            Kind::Calendar => calendar::resources::matching(tx, agent, query, offset, limit).await,
            Kind::Topic => topic::resources::matching(tx, agent, query, offset, limit).await,
        }
    }

    fn descriptor(&self, row: &Value) -> Result<Value> {
        let source = if matches!(self.kind, Kind::Voice | Kind::Text) && row["round"].is_object() {
            &row["round"]
        } else {
            row
        };
        let identity = if self.kind == Kind::Contact {
            &row["memory_item_id"]
        } else {
            &source["id"]
        };
        let id = match identity {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => return Err(InferenceError::Storage),
        };
        let key = self.key;
        let label = match self.kind {
            Kind::Contact => row["display_name"].as_str(),
            Kind::ProjectTask | Kind::Topic => row["title"].as_str(),
            Kind::Voice | Kind::Text => row["room"]["label"]
                .as_str()
                .or_else(|| row["room_label"].as_str()),
            _ => row["label"].as_str(),
        }
        .filter(|s| !s.is_empty());
        let label = if matches!(self.kind, Kind::Voice | Kind::Text) {
            let medium = if self.kind == Kind::Voice {
                "Voice"
            } else {
                "Text"
            };
            label
                .map(|name| format!("{medium} conversation — {name}"))
                .unwrap_or_else(|| format!("{medium} conversation round {id}"))
        } else {
            label
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{} {id}", self.label))
        };
        let label = if self.kind == Kind::ProjectTask { project::resources::task_label(row) } else { label };
        let name = if matches!(self.kind, Kind::Project | Kind::ProjectTask | Kind::Contact | Kind::Calendar | Kind::Topic) {
            label.clone()
        } else {
            format!("{key}-{id}.json")
        };
        let mut item = json!({"uri":format!("{}{id}",self.root()),"name":name,"entry_name":id,
            "is_collection":false,"media_type":self.media(),"indexing_status":"excluded",
            "capabilities":["info","read"],"metadata":{"label":label}});
        for k in [
            "agent_id",
            "requester_agent_id",
            "status",
            "goal_id",
            "work_id",
            "service_code",
        ] {
            if !row[k].is_null() {
                item["metadata"][k] = row[k].clone();
            }
        }
        if self.kind == Kind::Project {
            item["metadata"]["icon"] = row["icon"].clone();
        }
        if matches!(self.kind, Kind::Work | Kind::Voice | Kind::Text)
            && !source["created_at"].is_null()
        {
            item["metadata"]["created_at"] = source["created_at"].clone();
        }
        if let Some(stamp) = ["updated_at", "finished_at", "created_at"]
            .iter()
            .find_map(|k| source[*k].as_str())
        {
            item["modified_at"] = json!(stamp);
        }
        self.version(row, &mut item);
        Ok(item)
    }

    fn version(&self, row: &Value, target: &mut Value) {
        if let Some(revision) = row["revision"].as_i64() {
            target["revision"] = json!(revision);
        }
        if self.kind == Kind::Contact
            && let Some(etag) = row["etag"].as_str()
        {
            target["etag"] = json!(etag);
        }
    }
}

pub(crate) async fn authorize_observation(
    tx: &mut Tx<'_>, agent: i32, uris: &[&str], listing: bool,
) -> Result<()> {
    let denied = InferenceError::Forbidden;
    let mut grouped = std::collections::BTreeMap::new();
    for uri in uris {
        let (dir, path) = parse(uri).map_err(|_| denied)?;
        if path.is_empty() { continue; }
        let (_, paths) = grouped.entry(dir.key).or_insert_with(|| (dir.kind, Vec::new()));
        paths.push(path);
    }
    for (key, (kind, paths)) in grouped {
        let numbers = || paths.iter().map(|p| number(p).map_err(|_| denied)).collect::<Result<Vec<_>>>();
        let uuids = || paths.iter().map(|p| uuid(p).map_err(|_| denied)).collect::<Result<Vec<_>>>();
        match kind {
            Kind::Work => work::resources::authorize_observation(tx, agent, &uuids()?).await?,
            Kind::Contact => contact::directory_resources::authorize_observation(tx, agent, &uuids()?, listing).await?,
            Kind::Code => code::resources::authorize_observation(tx, agent, &uuids()?).await?,
            Kind::Voice | Kind::Text => round_requests::authorize_observation(tx, agent, key, &uuids()?).await?,
            Kind::Project | Kind::ProjectTask => {
                let scope = project::resources::Observation::resources(kind == Kind::Project, &numbers()?);
                Box::pin(scope.authorize(tx, agent, if listing { "list" } else { "get" }, None)).await?;
            }
            Kind::Calendar => calendar::resources::authorize_observation(tx, agent, &numbers()?).await?,
            Kind::Topic => topic::resources::authorize_observation(tx, agent, &uuids()?).await?,
        }
    }
    Ok(())
}

pub(crate) async fn read(
    tx: &mut Tx<'_>,
    agent: i32,
    name: &str,
    args: Map<String, Value>,
) -> Result<Value> {
    read_with_references(tx, agent, name, args, &mut None).await
}

pub(crate) async fn read_with_references(
    tx: &mut Tx<'_>, agent: i32, name: &str, args: Map<String, Value>,
    references: &mut Option<Box<super::directory_receipts::References>>,
) -> Result<Value> {
    let tool = match name {
        "file_read" => {
            let (uri, offset, limit) =
                documentation_read::parse_arguments(args).map_err(|_| INVALID)?;
            let (dir, path) = parse(&uri)?;
            let row = dir.fetch(tx, agent, path).await?;
            if dir.kind == Kind::ProjectTask {
                let scope = project::resources::Observation::detail(&row)?;
                *references = Some(Box::new(super::directory_receipts::References::Task(scope)));
            } else if matches!(dir.kind, Kind::Voice | Kind::Text)
                && let Some(scope) = round_requests::file(&row)?
            {
                *references = Some(Box::new(super::directory_receipts::References::Round(scope)));
            }
            let mut page = json!({});
            dir.version(&row, &mut page);
            let source = nav::encode_resource(row)?;
            let mut result = nav::json_page(&uri, &dir.media(), &source, offset, limit);
            if let (Some(target), Value::Object(version)) = (result.as_object_mut(), page) {
                target.extend(version);
            }
            return Ok(result);
        }
        "file_list" => nav::Tool::List,
        "file_info" => nav::Tool::Info,
        _ => return Err(INVALID),
    };
    let (uri, op) = nav::parse_arguments(tool, args).map_err(|_| INVALID)?;
    let (dir, path) = parse(&uri)?;
    match op {
        nav::Operation::Info if path.is_empty() => Ok(dir.collection()),
        nav::Operation::Info => {
            let row = dir.fetch(tx, agent, path).await?;
            let mut entry = dir.descriptor(&row)?;
            entry["size"] = json!(nav::encode_resource(row)?.len());
            Ok(entry)
        }
        nav::Operation::List { limit, cursor } if path.is_empty() => {
            let offset = i64::try_from(nav::root_offset(&cursor).map_err(|_| INVALID)?)
                .map_err(|_| INVALID)?;
            let rows = dir.rows(tx, agent, "", offset, limit as i64 + 1).await?;
            let more = rows.len() > limit;
            let entries = rows
                .iter()
                .take(limit)
                .map(|row| dir.descriptor(row))
                .collect::<Result<Vec<_>>>()?;
            Ok(nav::listing(
                &uri,
                entries,
                more,
                more.then(|| offset.saturating_add(limit as i64).to_string()),
            ))
        }
        nav::Operation::List { .. } => Err(INVALID),
    }
}

pub(super) async fn matching(
    tx: &mut Tx<'_>,
    agent: i32,
    uri: &str,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<(Value, Value)>> {
    let (dir, path) = parse(uri)?;
    if !path.is_empty() {
        return Err(INVALID);
    }
    dir.rows(tx, agent, query, offset, limit)
        .await?
        .into_iter()
        .map(|row| Ok((dir.descriptor(&row)?, row)))
        .collect()
}
