//! Changes to pools, links and diagrams form one optimistic definition revision.
use super::super::definition_archive::{self, WRITE};
use super::*;
use crate::core::authorize;
use axum::extract::rejection::JsonRejection;
use std::collections::HashMap;

const DI: &str = "http://www.omg.org/spec/BPMN/20100524/DI";
const INPUT: &str = "Invalid BPMN collaboration edit";
const LISTS: [&str; 8] = [
    "participants",
    "message_flows",
    "conversation_nodes",
    "conversation_links",
    "remove_participants",
    "remove_message_flows",
    "remove_conversation_nodes",
    "remove_conversation_links",
];

pub(super) async fn save(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((code, identity)): Path<(String, String)>,
    input: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, WRITE).await?;
    let Json(edit) = input.map_err(|_| invalid(INPUT))?;
    let expected = request(&edit)?;
    let mut tx = state.pool.begin().await?;
    let current = definition_archive::lock(&mut tx, &code, &actor, &headers).await?;
    if current.revision != expected {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Process revision changed; reload before saving",
        ));
    }
    let previous = &current.bpmn_xml;
    let content = update(previous, &identity, &edit)?;
    if content == *previous {
        tx.commit().await?;
        return catalogue(previous, expected).map(Json);
    }
    let sources = sqlx::query_scalar::<_, Option<Value>>(
        "SELECT bpmn_sources FROM public.process_definition_revisions WHERE process_id=$1 AND revision=$2"
    ).bind(current.id).bind(expected).fetch_optional(&mut *tx).await?.flatten();
    let revision = expected
        .checked_add(1)
        .ok_or_else(|| invalid("Process revision limit reached"))?;
    let result = catalogue(&content, revision)?;
    let sources = validate(&content, &identity, previous, sources.as_ref()).await?;
    let revised = definition_archive::store_revision(
        &mut tx,
        current.id,
        actor.user.id,
        &content,
        sources.as_ref(),
    )
    .await?;
    crate::core::events::Fact::ProcessDefinitionRevised
        .commit_if(tx, revised)
        .await?;
    Ok(Json(result))
}

async fn validate(
    xml: &str,
    identity: &str,
    previous: &str,
    sources: Option<&Value>,
) -> Result<Option<Value>, ApiError> {
    let bundle = schema::validate(xml, sources).await?;
    if let Some(bundle) = bundle {
        let saved = schema::Bundle::new(previous, sources.ok_or_else(|| invalid(INPUT))?)?;
        let root = bundle.roots().next().ok_or_else(|| invalid(INPUT))?;
        let old = saved.roots().next().ok_or_else(|| invalid(INPUT))?;
        flows::validate(root, identity, old, Some(&bundle), Some(&saved))?;
        Ok(Some(bundle.sources()))
    } else {
        let doc = parse(xml)?;
        let old = parse(previous)?;
        check_references(doc.root_element(), old.root_element(), identity)?;
        flows::validate(doc.root_element(), identity, old.root_element(), None, None)?;
        Ok(None)
    }
}

// Without a saved bundle only named imports can satisfy external references.
// In particular a newly assigned message flow endpoint must be local, even
// though an older model may contain unresolved imported endpoints.
fn check_references(root: Node<'_, '_>, old: Node<'_, '_>, identity: &str) -> Result<(), ApiError> {
    let current = elements(root);
    let previous = elements(old);
    let collaboration = *current.get(identity).ok_or_else(|| invalid(INPUT))?;
    let namespace = root.attribute("targetNamespace").unwrap_or_default();
    let imports = children(root, &["import"])
        .filter(|n| n.attribute("importType").is_some_and(|s| s.trim() == BPMN))
        .filter_map(|n| n.attribute("namespace").map(str::trim))
        .collect::<HashSet<_>>();
    for node in children(
        collaboration,
        &["participant", "messageFlow", "conversationLink"],
    ) {
        let Some(id) = node.attribute("id") else {
            continue;
        };
        for key in ["processRef", "messageRef", "sourceRef", "targetRef"] {
            let Some(value) = node.attribute(key) else {
                continue;
            };
            if previous.get(id).and_then(|n| n.attribute(key)) == Some(value) {
                continue;
            }
            let (local, ns) = schema::qualified_reference(node, value);
            let external = ns.is_some_and(|s| imports.contains(s))
                && !(node.tag_name().name() == "messageFlow" && key != "messageRef");
            let known = ns.is_none_or(|s| s == namespace)
                && current.get(local).is_some_and(|target| match key {
                    "processRef" => {
                        target.has_tag_name((BPMN, "process"))
                            && target.parent_element() == Some(root)
                    }
                    "messageRef" => {
                        target.has_tag_name((BPMN, "message"))
                            && target.parent_element() == Some(root)
                    }
                    _ => true,
                });
            if !ncname(local) || !(external || known) {
                return Err(ApiError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("Unknown BPMN {key}: {value}"),
                ));
            }
        }
    }
    Ok(())
}

fn parse(xml: &str) -> Result<Document<'_>, ApiError> {
    Document::parse(xml).map_err(|_| invalid("Invalid BPMN XML"))
}

fn list<'a>(edit: &'a Value, key: &str) -> &'a [Value] {
    edit[key].as_array().map_or(&[], Vec::as_slice)
}

fn valid_name(name: &Value) -> bool {
    name.is_null() || name.as_str().is_some_and(|s| s.chars().count() <= 1000)
}

fn checked_id(value: &Value) -> Result<&str, ApiError> {
    value
        .as_str()
        .filter(|s| !s.is_empty() && s.chars().count() <= 2048)
        .ok_or_else(|| invalid(INPUT))
}

fn request(edit: &Value) -> Result<i32, ApiError> {
    let keys = edit.as_object().ok_or_else(|| invalid(INPUT))?.keys();
    if keys.into_iter().any(|key| {
        !matches!(key.as_str(), "expected_revision" | "name" | "kind")
            && !LISTS.contains(&key.as_str())
    }) || !valid_name(&edit["name"])
        || !(edit["kind"].is_null()
            || matches!(
                edit["kind"].as_str(),
                Some("collaboration" | "globalConversation")
            ))
    {
        return Err(invalid(INPUT));
    }
    let mut ids = HashSet::new();
    for key in LISTS {
        if let Some(value) = edit.get(key)
            && value.as_array().is_none_or(|a| a.len() > 1000)
        {
            return Err(invalid(INPUT));
        }
        for item in list(edit, key) {
            let id = if key.starts_with("remove_") {
                checked_id(item)?
            } else {
                checked_id(&item["id"])?
            };
            if !ids.insert(id) {
                return Err(invalid(
                    "Each BPMN identifier may be edited only once per request",
                ));
            }
            if matches!(key, "participants" | "message_flows") {
                if !valid_name(&item["name"]) {
                    return Err(invalid(INPUT));
                }
                for (field, v) in item.as_object().ok_or_else(|| invalid(INPUT))? {
                    match (key, field.as_str()) {
                        (_, "id" | "name") => {}
                        ("participants", "process_ref") | ("message_flows", "message_ref")
                            if v.is_null() => {}
                        ("participants", "process_ref")
                        | ("message_flows", "message_ref" | "source_ref" | "target_ref") => {
                            checked_id(v)?;
                        }
                        _ => return Err(invalid(INPUT)),
                    }
                }
                if key == "message_flows" {
                    checked_id(&item["source_ref"])?;
                    checked_id(&item["target_ref"])?;
                }
            }
        }
    }
    let revision = &edit["expected_revision"];
    revision
        .as_i64()
        .and_then(|n| i32::try_from(n).ok())
        .or_else(|| revision.as_str()?.trim().parse().ok())
        .filter(|n| *n > 0)
        .ok_or_else(|| invalid(INPUT))
}

fn elements<'a, 'input: 'a>(root: Node<'a, 'input>) -> HashMap<&'a str, Node<'a, 'input>> {
    root.descendants()
        .filter(|n| {
            n.tag_name()
                .namespace()
                .is_some_and(|ns| ID_NAMESPACES.contains(&ns))
        })
        .filter_map(|n| Some((n.attribute("id")?, n)))
        .collect()
}

fn ensure_collaboration(xml: &str, identity: &str, edit: &Value) -> Result<String, ApiError> {
    let doc = parse(xml)?;
    let root = doc.root_element();
    let mut changes = Changes::default();
    if let Some(node) = elements(root).get(identity) {
        if node.parent_element() != Some(root)
            || node.tag_name().namespace() != Some(BPMN)
            || !matches!(
                node.tag_name().name(),
                "collaboration" | "globalConversation"
            )
            || edit["kind"]
                .as_str()
                .is_some_and(|kind| kind != node.tag_name().name())
        {
            return Err(invalid("BPMN identifier is already used"));
        }
        if let Some(name) = edit.get("name") {
            changes.attribute(*node, "name", name.as_str());
        }
    } else {
        if !ncname(identity) {
            return Err(invalid("Invalid BPMN identifier"));
        }
        let tag = qualified(root, edit["kind"].as_str().unwrap_or("collaboration"));
        let name = edit["name"]
            .as_str()
            .map(|n| format!(" name=\"{}\"", escape(n)))
            .unwrap_or_default();
        let fragment = format!("<{tag} id=\"{identity}\"{name}/>");
        if let Some(before) = root.children().find(|n| {
            n.tag_name().namespace() == Some(DI) || n.has_tag_name((BPMN, "relationship"))
        }) {
            changes.insert(before.range().start, fragment);
        } else {
            changes.append(root, fragment);
        }
    }
    changes.apply(xml)
}

fn update(xml: &str, identity: &str, edit: &Value) -> Result<String, ApiError> {
    catalogue(xml, 1)?;
    let content = ensure_collaboration(xml, identity, edit)?;
    let content = pools_and_flows(&content, identity, edit)?;
    let content = conversation::edit(&content, identity, edit)?;
    let content = detach_edges(xml, &content, identity)?;
    removal::remove(&content, identity, edit)
}

fn pools_and_flows(xml: &str, identity: &str, edit: &Value) -> Result<String, ApiError> {
    let doc = parse(xml)?;
    let nodes = elements(doc.root_element());
    let parent = *nodes.get(identity).ok_or_else(|| invalid(INPUT))?;
    let mut changes = Changes::default();
    for (key, kind) in [
        ("participants", "participant"),
        ("message_flows", "messageFlow"),
    ] {
        let tag = qualified(parent, kind);
        let before = parent.children().find(|n| {
            n.tag_name().namespace() == Some(BPMN)
                && !matches!(
                    n.tag_name().name(),
                    "documentation" | "extensionElements" | "participant"
                )
                && !(kind == "messageFlow" && n.tag_name().name() == "messageFlow")
        });
        for item in list(edit, key) {
            let id = checked_id(&item["id"])?;
            let attrs = [
                ("name", "name"),
                ("process_ref", "processRef"),
                ("source_ref", "sourceRef"),
                ("target_ref", "targetRef"),
                ("message_ref", "messageRef"),
            ];
            if let Some(&node) = nodes.get(id) {
                if node.parent_element() != Some(parent) || !node.has_tag_name((BPMN, kind)) {
                    return Err(invalid("BPMN identifier is already used"));
                }
                for (field, name) in attrs {
                    if let Some(value) = item.get(field) {
                        changes.attribute(node, name, value.as_str());
                    }
                }
            } else {
                if !ncname(id) {
                    return Err(invalid("Invalid BPMN identifier"));
                }
                let mut fragment = format!("<{tag} id=\"{id}\"");
                for (field, name) in attrs {
                    if let Some(value) = item[field].as_str() {
                        fragment.push_str(&format!(" {name}=\"{}\"", escape(value)));
                    }
                }
                fragment.push_str("/>");
                if let Some(target) = before {
                    changes.insert(target.range().start, fragment);
                } else {
                    changes.append(parent, fragment);
                }
            }
        }
    }
    changes.apply(xml)
}

fn detach_edges(previous: &str, xml: &str, identity: &str) -> Result<String, ApiError> {
    let old = parse(previous)?;
    let doc = parse(xml)?;
    let root = doc.root_element();
    let old_nodes = elements(old.root_element());
    let nodes = elements(root);
    let namespace = root.attribute("targetNamespace").unwrap_or_default();
    let endpoint = |node: Node<'_, '_>, key: &str| {
        let (id, ns) = schema::qualified_reference(node, node.attribute(key).unwrap_or_default());
        (id.to_owned(), ns.unwrap_or(namespace).to_owned())
    };
    let mut changes = Changes::default();
    for edge in root
        .descendants()
        .filter(|n| n.has_tag_name((DI, "BPMNEdge")))
    {
        let (id, ns) =
            schema::qualified_reference(edge, edge.attribute("bpmnElement").unwrap_or_default());
        if ns.is_some_and(|n| n != namespace) {
            continue;
        }
        let Some(&node) = nodes.get(id) else {
            continue;
        };
        if node.parent_element().and_then(|p| p.attribute("id")) != Some(identity)
            || !matches!(node.tag_name().name(), "messageFlow" | "conversationLink")
        {
            continue;
        }
        for (attr, attachment) in [
            ("sourceRef", "sourceElement"),
            ("targetRef", "targetElement"),
        ] {
            if old_nodes
                .get(id)
                .is_none_or(|old| endpoint(*old, attr) != endpoint(node, attr))
            {
                changes.attribute(edge, attachment, None);
            }
        }
    }
    changes.apply(xml)
}

#[cfg(test)]
pub(super) mod tests;
