use std::collections::{HashMap, HashSet, VecDeque};

use axum::http::StatusCode;
use roxmltree::{Document, Node};
use serde::Deserialize;
use serde_json::Value;

use super::super::{Changes, ID_NAMESPACES, escape, invalid, qualified};
use super::{ApiError, BPMN, KINDS, children, ncname, nodes, text};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: String,
    name: Option<String>,
    kind: Option<String>,
    parent_ref: Option<String>,
    participant_refs: Option<Vec<String>>,
    message_flow_refs: Option<Vec<String>>,
    called_collaboration_ref: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Link {
    id: String,
    name: Option<String>,
    source_ref: String,
    target_ref: String,
}

fn request_error(message: String) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn check(id: &str, name: Option<&str>, refs: &[&str]) -> Result<(), ApiError> {
    if !ncname(id) || id.chars().count() > 2048 {
        return Err(request_error(format!("Invalid process identifier: {id}")));
    }
    if name.is_some_and(|s| s.chars().count() > 1000)
        || refs
            .iter()
            .any(|s| s.is_empty() || s.chars().count() > 2048)
    {
        return Err(invalid("Invalid process conversation name or reference"));
    }
    Ok(())
}

fn occupied(id: &str) -> ApiError {
    request_error(format!("Process identifier is already used: {id}"))
}

// Process each wave of ready parents in request order, like TopologicalSorter.
fn order(requests: &[Request]) -> Result<Vec<usize>, ApiError> {
    let ids: HashMap<_, _> = requests
        .iter()
        .enumerate()
        .map(|(i, r)| (r.id.as_str(), i))
        .collect();
    let mut pending = VecDeque::new();
    let mut dependents = vec![Vec::new(); requests.len()];
    for (i, r) in requests.iter().enumerate() {
        if let Some(&parent) = r.parent_ref.as_deref().and_then(|p| ids.get(p)) {
            dependents[parent].push(i);
        } else {
            pending.push_back(i);
        }
    }
    let mut order = Vec::new();
    while let Some(i) = pending.pop_front() {
        order.push(i);
        pending.extend(&dependents[i]);
    }
    if order.len() != requests.len() {
        return Err(invalid("Process conversations cannot contain each other"));
    }
    Ok(order)
}

fn push_attr(xml: &mut String, tag: &str, value: Option<&str>) {
    if let Some(value) = value {
        xml.push_str(&format!(" {tag}=\"{}\"", escape(value)));
    }
}

fn references(
    xml: &str,
    changes: &mut Changes,
    node: Option<Node<'_, '_>>,
    prefix: Node<'_, '_>,
    request: &Request,
) -> Result<String, ApiError> {
    let mut content = String::new();
    for (tags, values) in [
        (&["participantRef"][..], request.participant_refs.as_ref()),
        (&["messageFlowRef"][..], request.message_flow_refs.as_ref()),
    ] {
        let Some(values) = values else {
            continue;
        };
        if values.len() > 1000
            || values
                .iter()
                .any(|s| s.is_empty() || s.chars().count() > 2048)
        {
            return Err(invalid("Invalid process conversation references"));
        }
        let existing: Vec<_> = node.into_iter().flat_map(|n| children(n, tags)).collect();
        if existing
            .iter()
            .map(|n| text(*n).trim().to_owned())
            .eq(values.iter().cloned())
        {
            continue;
        }
        let mut retained = HashMap::new();
        for n in existing {
            retained.insert(text(n).trim().to_owned(), &xml[n.range()]);
            changes.remove(n);
        }
        let tag = qualified(prefix, tags[0]);
        let mut body = String::new();
        for value in values {
            if let Some(raw) = retained.remove(value) {
                body.push_str(raw);
            } else {
                body.push_str(&format!("<{tag}>{}</{tag}>", escape(value)));
            }
        }
        if body.is_empty() {
            continue;
        }
        if let Some(parent) = node {
            let before = parent.children().find(|n| {
                let t = n.tag_name();
                t.namespace() == Some(BPMN)
                    && !matches!(
                        t.name(),
                        "documentation" | "extensionElements" | "participantRef"
                    )
                    && !(tags[0] == "messageFlowRef" && t.name() == "messageFlowRef")
            });
            if let Some(before) = before {
                changes.insert(before.range().start, body);
            } else {
                changes.append(parent, body);
            }
        } else {
            content.push_str(&body);
        }
    }
    Ok(content)
}

pub(in crate::app::process::collaborations) fn edit(
    xml: &str,
    identity: &str,
    edit: &Value,
) -> Result<String, ApiError> {
    let input = |key: &str| {
        edit.get(key)
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()))
    };
    let requests: Vec<Request> = serde_json::from_value(input("conversation_nodes"))
        .map_err(|_| invalid("Invalid process conversation node"))?;
    let links: Vec<Link> = serde_json::from_value(input("conversation_links"))
        .map_err(|_| invalid("Invalid process conversation link"))?;
    if requests.is_empty() && links.is_empty() {
        return Ok(xml.to_owned());
    }
    let doc = Document::parse(xml).map_err(|_| invalid("Invalid process XML"))?;
    let root = doc.root_element();
    let collaboration = children(root, &["collaboration", "globalConversation"])
        .find(|n| n.attribute("id") == Some(identity))
        .ok_or_else(|| invalid("Unknown process collaboration"))?;
    let elements: HashMap<_, _> = root
        .descendants()
        .filter(|n| {
            n.tag_name()
                .namespace()
                .is_some_and(|ns| ID_NAMESPACES.contains(&ns))
        })
        .filter_map(|n| Some((n.attribute("id")?, n)))
        .collect();
    let scope: HashSet<_> = nodes(collaboration).into_iter().collect();
    let mut changes = Changes::default();
    let mut created = HashMap::new();
    let mut nested = vec![Vec::<usize>::new(); requests.len()];
    let mut parent_nodes = vec![collaboration; requests.len()];
    let mut insertions = Vec::new();
    let mut markup = vec![String::new(); requests.len()];
    let order = order(&requests)?;
    for &i in &order {
        let r = &requests[i];
        let raw = &edit["conversation_nodes"][i];
        let refs: Vec<_> = r
            .parent_ref
            .iter()
            .chain(&r.called_collaboration_ref)
            .map(String::as_str)
            .collect();
        check(&r.id, r.name.as_deref(), &refs)?;
        let existing = elements.get(r.id.as_str()).copied();
        let kind = r
            .kind
            .as_deref()
            .or_else(|| existing.map(|n| n.tag_name().name()))
            .unwrap_or("conversation");
        if !KINDS.contains(&kind) {
            return Err(invalid("Invalid process conversation kind"));
        }
        let parent = match r.parent_ref.as_deref() {
            Some(id) if created.contains_key(id) => {
                let p: usize = created[id];
                if requests[p].kind.as_deref() != Some("subConversation") {
                    return Err(request_error(format!(
                        "Unknown process parent Sub-Conversation: {id}"
                    )));
                }
                if existing.is_some() {
                    return Err(occupied(&r.id));
                }
                nested[p].push(i);
                parent_nodes[p]
            }
            Some(id) => elements
                .get(id)
                .copied()
                .filter(|p| {
                    *p == collaboration
                        || scope.contains(p) && p.tag_name().name() == "subConversation"
                })
                .ok_or_else(|| {
                    request_error(format!("Unknown process parent Sub-Conversation: {id}"))
                })?,
            None if raw.get("parent_ref").is_none() => {
                existing.and_then(|n| n.parent()).unwrap_or(collaboration)
            }
            None => collaboration,
        };
        parent_nodes[i] = parent;
        let refs = references(xml, &mut changes, existing, existing.unwrap_or(parent), r)?;
        if let Some(n) = existing {
            if !scope.contains(&n) || n.parent() != Some(parent) || n.tag_name().name() != kind {
                return Err(occupied(&r.id));
            }
            if raw.get("name").is_some() {
                changes.attribute(n, "name", r.name.as_deref());
            }
            if raw.get("called_collaboration_ref").is_some() {
                changes.attribute(
                    n,
                    "calledCollaborationRef",
                    r.called_collaboration_ref.as_deref(),
                );
            }
        } else {
            if !r
                .parent_ref
                .as_deref()
                .is_some_and(|id| created.contains_key(id))
            {
                insertions.push(i);
            }
            created.insert(r.id.as_str(), i);
            let mut opening = format!("<{}", qualified(parent, kind));
            push_attr(&mut opening, "id", Some(&r.id));
            push_attr(&mut opening, "name", r.name.as_deref());
            push_attr(
                &mut opening,
                "calledCollaborationRef",
                r.called_collaboration_ref.as_deref(),
            );
            opening.push('>');
            opening.push_str(&refs);
            markup[i] = opening;
        }
    }
    let before = collaboration.children().find(|n| {
        let t = n.tag_name();
        t.namespace() == Some(BPMN)
            && !KINDS.contains(&t.name())
            && !matches!(
                t.name(),
                "documentation"
                    | "extensionElements"
                    | "participant"
                    | "messageFlow"
                    | "association"
                    | "group"
                    | "textAnnotation"
            )
    });
    for i in insertions {
        // Write each subtree once, including deeply nested forward references.
        let mut body = String::new();
        let mut stack = vec![(i, false)];
        while let Some((index, closing)) = stack.pop() {
            if closing {
                let kind = requests[index].kind.as_deref().unwrap_or("conversation");
                body.push_str(&format!("</{}>", qualified(parent_nodes[index], kind)));
            } else {
                body.push_str(&markup[index]);
                stack.push((index, true));
                stack.extend(nested[index].iter().rev().map(|&child| (child, false)));
            }
        }
        if let Some(next) = before.filter(|_| parent_nodes[i] == collaboration) {
            changes.insert(next.range().start, body);
        } else {
            changes.append(parent_nodes[i], body);
        }
    }
    for (i, link) in links.iter().enumerate() {
        check(
            &link.id,
            link.name.as_deref(),
            &[&link.source_ref, &link.target_ref],
        )?;
        if let Some(&n) = elements.get(link.id.as_str()) {
            if n.parent() != Some(collaboration) || !n.has_tag_name((BPMN, "conversationLink")) {
                return Err(occupied(&link.id));
            }
            changes.attribute(n, "sourceRef", Some(&link.source_ref));
            changes.attribute(n, "targetRef", Some(&link.target_ref));
            if edit["conversation_links"][i].get("name").is_some() {
                changes.attribute(n, "name", link.name.as_deref());
            }
        } else {
            let mut opening = format!("<{}", qualified(collaboration, "conversationLink"));
            push_attr(&mut opening, "id", Some(&link.id));
            push_attr(&mut opening, "sourceRef", Some(&link.source_ref));
            push_attr(&mut opening, "targetRef", Some(&link.target_ref));
            push_attr(&mut opening, "name", link.name.as_deref());
            opening.push_str("/>");
            changes.append(collaboration, opening);
        }
    }
    changes.apply(xml)
}
