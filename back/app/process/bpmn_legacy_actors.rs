//! Validate actor assignments carried by Document-era workflow extensions.

use super::{BPMN, Element, trim_legacy, valid_id};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Agent,
    Human,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Actor {
    id: String,
    name: String,
    kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    color: Option<String>,
    agent_id: Option<i64>,
    user_id: Option<i64>,
}

pub(super) type Roles = BTreeMap<String, Kind>;

const RESERVED: [(&str, Kind); 3] = [
    ("_launching_agent", Kind::Agent),
    ("_agent_manager", Kind::Human),
    ("_conversation_participant", Kind::Human),
];

pub(super) fn validated(local: &[Actor], parent: Option<&Roles>) -> Option<Roles> {
    let mut known = parent.cloned().unwrap_or_else(|| {
        RESERVED
            .into_iter()
            .map(|(id, kind)| (id.to_owned(), kind))
            .collect()
    });
    let mut identifiers = HashSet::new();
    for actor in local {
        if !valid_id(&actor.id)
            || trim_legacy(&actor.name).is_empty()
            || actor.name.chars().count() > 255
            || RESERVED.iter().any(|(id, _)| *id == actor.id)
            || !identifiers.insert(actor.id.as_str())
            || actor
                .agent_id
                .is_some_and(|id| id <= 0 || actor.kind != Kind::Agent)
            || actor
                .user_id
                .is_some_and(|id| id <= 0 || actor.kind != Kind::Human)
            || actor.color.as_deref().is_some_and(|color| {
                !matches!(
                    color,
                    "yellow"
                        | "orange"
                        | "salmon"
                        | "red"
                        | "fuchsia"
                        | "violet"
                        | "iris"
                        | "blue"
                        | "cyan"
                        | "green"
                        | "gray"
                )
            })
        {
            return None;
        }
        known.insert(actor.id.clone(), actor.kind);
    }
    Some(known)
}

pub(super) fn is_editor_lane_set(element: &Element) -> bool {
    element.only(&["id"])
        && element.quiet()
        && element.id().is_some()
        && element.items.iter().all(|lane| {
            lane.is(BPMN, "lane")
                && lane.only(&["id", "name"])
                && lane.id().is_some()
                && lane.quiet()
                && lane.items.iter().all(|reference| {
                    reference.is(BPMN, "flowNodeRef")
                        && reference.only(&[])
                        && reference.leaf()
                        && valid_id(trim_legacy(&reference.text))
                })
        })
}
