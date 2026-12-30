//! Conversation scope is local to one collaboration. Imported collaborations
//! can supply call targets and interaction nodes, never extra local nodes.
use super::{
    BPMN, children, ncname,
    schema::{Bundle, qualified_reference},
    text,
};
use crate::core::http::ApiError;
use roxmltree::Node;
use std::collections::{HashMap, HashSet};

mod edit;
pub(super) use edit::edit;
#[cfg(test)]
#[path = "../tests/collaborations/conversation/mod.rs"]
mod tests;

const KINDS: &[&str] = &["conversation", "subConversation", "callConversation"];
type Violation = (Vec<String>, String);

fn nodes<'a, 'input: 'a>(parent: Node<'a, 'input>) -> Vec<Node<'a, 'input>> {
    let mut pending = vec![parent];
    let mut result = Vec::new();
    while let Some(node) = pending.pop() {
        if node != parent {
            result.push(node);
        }
        let start = pending.len();
        pending.extend(children(node, KINDS));
        pending[start..].reverse();
    }
    result
}

fn identity(node: Node<'_, '_>, position: usize) -> String {
    node.attribute("id")
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("#{}", position + 1))
}

pub(super) fn errors<'a, 'input: 'a>(
    collaboration: Node<'a, 'input>,
    is_interaction: impl Fn(Node<'a, 'input>) -> bool,
    bundle: Option<&'a Bundle<'input>>,
) -> Result<Vec<Violation>, ApiError> {
    let nodes = nodes(collaboration);
    let links: Vec<_> = children(collaboration, &["conversationLink"]).collect();
    if nodes.is_empty() && links.is_empty() {
        return Ok(Vec::new());
    }
    let root = collaboration.document().root_element();
    let namespace = root.attribute("targetNamespace").unwrap_or_default();
    let imports: HashSet<_> = children(root, &["import"])
        .filter(|n| n.attribute("importType").is_some_and(|s| s.trim() == BPMN))
        .filter_map(|n| n.attribute("namespace").map(str::trim))
        .collect();
    // Imported models already carry a symbol index for the entire document.
    let elements: HashMap<_, _> = if bundle.is_some() {
        HashMap::new()
    } else {
        root.descendants()
            .filter(|n| n.tag_name().namespace() == Some(BPMN))
            .filter_map(|n| Some((n.attribute("id")?, n)))
            .collect()
    };
    let lookup = |owner: Node<'a, 'input>, raw: &str| {
        if let Some(bundle) = bundle {
            return bundle.resolve(owner, raw);
        }
        let (name, declared) = qualified_reference(owner, raw);
        Ok(
            if ncname(name) && declared.is_none_or(|ns| ns == namespace) {
                elements.get(name).copied()
            } else {
                None
            },
        )
    };
    let imported = |owner: Node<'a, 'input>, raw: &str| {
        let (name, declared) = qualified_reference(owner, raw);
        ncname(name) && declared.is_some_and(|ns| imports.contains(ns))
    };
    let scoped_key = |owner: Node<'a, 'input>, value: &str| {
        let (name, declared) = qualified_reference(owner, value);
        (name.to_owned(), declared.unwrap_or(namespace))
    };
    let ids = |tags| {
        children(collaboration, tags)
            .filter_map(|n| n.attribute("id"))
            .collect::<HashSet<_>>()
    };
    let participants = ids(&["participant"]);
    let flows = ids(&["messageFlow"]);
    let scope: HashSet<_> = nodes.iter().copied().collect();
    let cid = collaboration.attribute("id").unwrap_or_default();
    let mut errors = Vec::new();
    if collaboration.tag_name().name() == "globalConversation" {
        let mut key = vec![cid.to_owned(), "globalConversation".into()];
        key.extend(
            nodes
                .iter()
                .chain(&links)
                .map(|n| n.attribute("id").unwrap_or_default().to_owned()),
        );
        errors.push((
            key,
            format!("Process Global Conversation {cid} cannot contain ConversationNodes or links"),
        ));
    }
    for (position, node) in nodes.into_iter().enumerate() {
        let id = identity(node, position);
        let mut report = |fields: &[&str], message: String| {
            let mut key = vec![cid.to_owned(), "conversation".into(), id.clone()];
            key.extend(fields.iter().map(|s| s.to_string()));
            errors.push((key, message));
        };
        for (tags, choices) in [
            (&["participantRef"][..], &participants),
            (&["messageFlowRef"][..], &flows),
        ] {
            let tag = tags[0];
            let mut seen = HashSet::new();
            for reference in children(node, tags) {
                let value = text(reference);
                let value = value.trim();
                let (name, ns) = scoped_key(reference, value);
                let known = ncname(&name)
                    && (ns == namespace && choices.contains(name.as_str())
                        || imported(reference, value));
                let repeated = !seen.insert((name, ns));
                if !known {
                    report(
                        &[tag, value],
                        format!("Process conversation {id} has an unknown {tag}: {value}"),
                    );
                } else if repeated {
                    report(
                        &[tag, value],
                        format!("Process conversation {id} repeats {tag}: {value}"),
                    );
                }
            }
        }
        let call = node.tag_name().name() == "callConversation";
        let called = node.attribute("calledCollaborationRef");
        let target = called
            .map(|value| lookup(node, value))
            .transpose()?
            .flatten();
        if let Some(value) = called {
            let valid = bundle.is_none() && imported(node, value)
                || target.is_some_and(|n| {
                    matches!(n.tag_name().name(), "collaboration" | "globalConversation")
                        && n.parent_element()
                            .is_some_and(|parent| parent.tag_name().name() == "definitions")
                });
            if !call || !valid {
                report(
                    &["calledCollaborationRef", value],
                    format!(
                        "Process conversation {id} has an invalid calledCollaborationRef: {value}"
                    ),
                );
            }
        }
        if !call {
            continue;
        }
        let refs: Vec<_> = children(node, &["messageFlowRef"])
            .map(|n| text(n).trim().to_owned())
            .collect();
        if !refs.is_empty() {
            let mut key = vec!["call-message-flows"];
            key.extend(refs.iter().map(String::as_str));
            report(
                &key,
                format!("Process Call Conversation {id} cannot declare messageFlowRef"),
            );
        }
        let mut mappings = children(node, &["participantAssociation"]).peekable();
        if mappings.peek().is_none() {
            continue;
        }
        let Some(called) = called else {
            report(
                &["calledCollaborationRef"],
                format!(
                    "Process Call Conversation {id} requires calledCollaborationRef when it maps Participants"
                ),
            );
            continue;
        };
        let outer_refs: HashSet<_> = children(node, &["participantRef"])
            .map(|n| scoped_key(n, &text(n)))
            .collect();
        for mapping in mappings {
            if let Some(target) = target
                && let Some(inner) = children(mapping, &["innerParticipantRef"]).next()
            {
                let value = text(inner);
                let value = value.trim();
                if !lookup(inner, value)?.is_some_and(|n| {
                    n.has_tag_name((BPMN, "participant")) && n.parent() == Some(target)
                }) {
                    report(
                        &["innerParticipantRef", called, value],
                        format!(
                            "Process Call Conversation {id} innerParticipantRef '{value}' must identify a Participant of the called Collaboration"
                        ),
                    );
                }
            }
            if let Some(outer) = children(mapping, &["outerParticipantRef"]).next()
                && !outer_refs.contains(&scoped_key(outer, &text(outer)))
            {
                let value = text(outer);
                let value = value.trim();
                report(
                    &["outerParticipantRef", value],
                    format!(
                        "Process Call Conversation {id} outerParticipantRef '{value}' must identify a Participant referenced by the call"
                    ),
                );
            }
        }
    }
    for (position, link) in links.into_iter().enumerate() {
        let id = identity(link, position);
        let refs = ["sourceRef", "targetRef"].map(|tag| link.attribute(tag).unwrap_or_default());
        let mut conversations = 0;
        let mut valid = true;
        for value in refs {
            match lookup(link, value)? {
                Some(endpoint) if scope.contains(&endpoint) => conversations += 1,
                Some(endpoint) => valid &= is_interaction(endpoint),
                None => valid &= bundle.is_none() && imported(link, value),
            }
        }
        if !valid || conversations != 1 {
            let key = [cid, "conversationLink", &id, refs[0], refs[1]].map(str::to_owned);
            errors.push((key.into(),format!("Process conversation link {id} must connect one ConversationNode to a participant, activity or event")));
        }
    }
    Ok(errors)
}
