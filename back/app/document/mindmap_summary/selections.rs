//! Native mind map selectors used by File Sharing, in addition to the live
//! resource grants and the Document account's delegated scope.

use super::{Map, Node, extract, validate};
use crate::app::document::{data_lifecycle, text_edit};
use crate::app::harness::contracts::InferenceError;
use crate::core::{editorial::safe_text, params::stored_value_in};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

const INVALID: InferenceError =
    InferenceError::InvalidRequest("Invalid mind map or branch selection.");
type Result<T> = std::result::Result<T, InferenceError>;
type Tx<'a> = Transaction<'a, Postgres>;

pub(in crate::app::document) async fn scope(
    tx: &mut Tx<'_>,
    agent: i32,
    document: Uuid,
) -> Result<()> {
    let scope = crate::app::services::native_capabilities::lock_local_scope(tx, agent, "document")
        .await
        .map_err(|_| InferenceError::Storage)?
        .filter(|s| matches!(s.as_str(), "personal" | "team" | "all"))
        .ok_or(InferenceError::Forbidden)?;
    sqlx::query_scalar::<_, bool>(
        "SELECT true FROM public.documents d
          WHERE d.id=$1 AND d.document_format='mindmap' AND d.deleted_at IS NULL
            AND (d.owner_agent_id IS NULL OR d.owner_agent_id=$2 OR $3='all'
              OR ($3='team' AND EXISTS (SELECT FROM public.agent_team_peers m
                  WHERE m.agent_id=$2 AND m.peer_id=d.owner_agent_id)))
          FOR SHARE OF d",
    )
    .bind(document)
    .bind(agent)
    .bind(scope)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;
    Ok(())
}

pub(in crate::app::document) async fn prepare(
    tx: &mut Tx<'_>,
    source: String,
    existing: Option<(Uuid, &Value)>,
) -> Result<(String, String)> {
    let quota = data_lifecycle::source_limit(
        stored_value_in(&mut **tx, "MEMORY_RESOURCE_MAX_BYTES")
            .await
            .map_err(|_| InferenceError::Storage)?,
    );
    if source.len() > quota || !safe_text(&source) {
        return Err(INVALID);
    }
    let mut map: Map = serde_json::from_str(&source).map_err(|_| INVALID)?;
    validate(&map).map_err(|_| INVALID)?;
    let mut changed = false;
    for node in &mut map.nodes {
        if !node.body_html.is_empty() {
            let html = text_edit::mindmap_body(node.body_html.clone(), quota, existing)
                .map_err(|_| INVALID)?;
            changed |= html != node.body_html;
            node.body_html = html;
        }
        if !node.icon.is_empty() {
            let icon =
                data_lifecycle::organization::validate_personal_icon(Some(node.icon.clone()))
                    .await
                    .map_err(|_| INVALID)?
                    .unwrap_or_default();
            changed |= icon != node.icon;
            node.icon = icon;
        }
    }
    let source = if changed {
        serde_json::to_string(&map).map_err(|_| INVALID)?
    } else {
        source
    };
    if source.len() > quota {
        return Err(INVALID);
    }
    let search = extract(&source).map_err(|_| INVALID)?;
    Ok((source, search))
}

fn branch(map: &Map, selector: &str) -> Result<(usize, bool)> {
    let (id, body) = selector
        .strip_suffix("/body_html")
        .map_or((selector, false), |id| (id, true));
    let index = map
        .nodes
        .iter()
        .position(|node| node.id == id)
        .ok_or(INVALID)?;
    Ok((index, body))
}

pub(in crate::app::document) fn read(source: &str, selector: &str) -> Result<(String, String)> {
    let map: Map = serde_json::from_str(source).map_err(|_| INVALID)?;
    let ordered = validate(&map).map_err(|_| INVALID)?;
    let value = if selector == "/nodes" {
        let root = &ordered[0].id;
        let nodes = ordered
            .iter()
            .map(|node| {
                let mut item = json!(node);
                let fields = item
                    .as_object_mut()
                    .expect("a node serializes to an object");
                fields.remove("body_html");
                fields.remove("icon");
                item["has_body"] = json!(!node.body_html.is_empty());
                item["selector"] = json!(node.id);
                item
            })
            .collect::<Vec<_>>();
        json!({"root_id":root, "nodes":nodes})
    } else {
        let (index, body) = branch(&map, selector)?;
        if body {
            return Ok((map.nodes[index].body_html.clone(), "text/html".into()));
        }
        json!(map.nodes[index])
    };
    Ok((value.to_string(), "application/json".into()))
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Add {
        node_id: String,
        parent_id: String,
        title: String,
        index: Option<usize>,
        #[serde(default)]
        note: String,
        #[serde(default)]
        link: String,
        #[serde(default)]
        body_html: String,
        #[serde(default)]
        icon: String,
        checked: Option<bool>,
    },
    Edit {
        node_id: String,
        title: Option<String>,
        note: Option<String>,
        link: Option<String>,
        icon: Option<String>,
        body_html: Option<String>,
        #[serde(
            default,
            deserialize_with = "crate::app::document::summary_http::manual::present"
        )]
        checked: Option<Option<bool>>,
    },
    Move {
        node_id: String,
        parent_id: String,
        index: Option<usize>,
    },
    Remove {
        node_id: String,
    },
}

fn place(nodes: &mut Vec<Node>, node: Node, index: Option<usize>) -> Result<()> {
    let mut siblings = nodes
        .iter()
        .enumerate()
        .filter(|(_, other)| other.parent == node.parent)
        .map(|(i, _)| i);
    let at = if let Some(position) = index {
        for _ in 0..position {
            siblings.next().ok_or(INVALID)?;
        }
        siblings.next().unwrap_or(nodes.len())
    } else {
        nodes.len()
    };
    nodes.insert(at, node);
    Ok(())
}

fn apply(map: &mut Map, command: Command) -> Result<()> {
    let nodes = &mut map.nodes;
    let position = |id: &str| nodes.iter().position(|node| node.id == id);
    match command {
        Command::Add {
            node_id,
            parent_id,
            title,
            index,
            note,
            link,
            body_html,
            icon,
            checked,
        } => {
            if position(&node_id).is_some() || position(&parent_id).is_none() {
                return Err(INVALID);
            }
            place(
                nodes,
                Node {
                    id: node_id,
                    parent: Some(parent_id),
                    title,
                    note,
                    link,
                    body_html,
                    icon,
                    _checked: checked,
                    value: None,
                },
                index,
            )?;
        }
        Command::Edit {
            node_id,
            title,
            note,
            link,
            body_html,
            icon,
            checked,
        } => {
            let index = position(&node_id).ok_or(INVALID)?;
            let node = &mut nodes[index];
            if let Some(value) = title {
                node.title = value;
            }
            if let Some(value) = note {
                node.note = value;
            }
            if let Some(value) = link {
                node.link = value;
            }
            if let Some(value) = body_html {
                node.body_html = value;
            }
            if let Some(value) = icon {
                node.icon = value;
            }
            if let Some(value) = checked {
                node._checked = value;
            }
        }
        Command::Move {
            node_id,
            parent_id,
            index,
        } => {
            let old = position(&node_id).ok_or(INVALID)?;
            if nodes[old].parent.is_none() {
                return Err(INVALID);
            }
            let mut ancestor = position(&parent_id).ok_or(INVALID)?;
            loop {
                if ancestor == old {
                    return Err(INVALID);
                }
                let Some(parent) = &nodes[ancestor].parent else {
                    break;
                };
                ancestor = position(parent).ok_or(INVALID)?;
            }
            let mut node = nodes.remove(old);
            node.parent = Some(parent_id);
            place(nodes, node, index)?;
        }
        Command::Remove { node_id } => {
            if nodes[position(&node_id).ok_or(INVALID)?].parent.is_none() {
                return Err(INVALID);
            }
            let mut children = BTreeMap::<_, Vec<_>>::new();
            for node in nodes.iter() {
                if let Some(parent) = &node.parent {
                    children.entry(parent).or_default().push(node.id.clone());
                }
            }
            let mut pending = vec![node_id];
            let mut removed = BTreeSet::new();
            while let Some(id) = pending.pop() {
                pending.extend(children.remove(&id).unwrap_or_default());
                removed.insert(id);
            }
            nodes.retain(|node| !removed.contains(&node.id));
            map.connectors
                .retain(|c| !removed.contains(&c.source) && !removed.contains(&c.target));
        }
    }
    Ok(())
}

pub(in crate::app::document) fn replace(
    source: &str,
    selector: &str,
    replacement: &str,
    edit: bool,
) -> Result<String> {
    let mut map: Map = serde_json::from_str(source).map_err(|_| INVALID)?;
    validate(&map).map_err(|_| INVALID)?;
    if edit {
        if selector != "/nodes" {
            return Err(INVALID);
        }
        let commands: Vec<Command> = serde_json::from_str(replacement).map_err(|_| INVALID)?;
        for command in commands {
            apply(&mut map, command)?;
        }
    } else {
        let (index, body) = branch(&map, selector)?;
        let node = &mut map.nodes[index];
        if body {
            node.body_html = replacement.to_owned();
        } else {
            let new: Node = serde_json::from_str(replacement).map_err(|_| INVALID)?;
            if new.id != node.id || new.parent != node.parent {
                return Err(INVALID);
            }
            *node = new;
        }
    }
    validate(&map).map_err(|_| INVALID)?;
    serde_json::to_string(&map).map_err(|_| INVALID)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_maps_keep_order_and_selectors_reject_cycles_and_root_removal() {
        let mut nodes = vec![json!({"id":"root","parent":null,"title":"Root"})];
        for i in 1..=2001 {
            let parent = if i == 1 {
                "root".to_owned()
            } else {
                (i - 1).to_string()
            };
            nodes.push(json!({"id":i.to_string(),"parent":parent,"title":"a".repeat(501)}));
        }
        let source = json!({"version":1,"nodes":nodes}).to_string();
        let body = "<p>A note</p>";
        let source = replace(&source, "2001/body_html", body, false).unwrap();
        assert_eq!(read(&source, "2001/body_html").unwrap().0, body);
        let all: Value = serde_json::from_str(&read(&source, "/nodes").unwrap().0).unwrap();
        assert_eq!(all["nodes"][2001]["has_body"], true);
        assert!(all["nodes"][2001].get("body_html").is_none());
        for command in [
            json!({"operation":"remove","node_id":"root"}),
            json!({"operation":"move","node_id":"1","parent_id":"2001"}),
        ] {
            assert!(replace(&source, "/nodes", &json!([command]).to_string(), true).is_err());
        }
        let operations = json!([
            {"operation":"add","node_id":"x","parent_id":"1","title":"Other"},
            {"operation":"edit","node_id":"x","checked":true},
            {"operation":"move","node_id":"x","parent_id":"root","index":0},
            {"operation":"remove","node_id":"1"}
        ]);
        let source = replace(&source, "/nodes", &operations.to_string(), true).unwrap();
        let all: Value = serde_json::from_str(&read(&source, "/nodes").unwrap().0).unwrap();
        assert_eq!(all["nodes"].as_array().unwrap().len(), 2);
        assert_eq!(all["nodes"][1]["checked"], true);
    }
}
