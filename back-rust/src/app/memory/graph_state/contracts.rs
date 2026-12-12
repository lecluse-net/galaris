use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::app::memory::projection::{digest, strip};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::app::memory) struct Context {
    pub agent_id: i32,
    #[serde(default)]
    pub query: String,
    pub topic_item_id: Option<Uuid>,
    pub contact_item_id: Option<Uuid>,
}

impl Context {
    pub fn key(&self) -> String {
        // Python json.dumps(identity, ensure_ascii=False) separates fields
        // with a comma and a space. Existing views must retain their key.
        let identity = [
            json!("2d-v1"),
            json!(strip(&self.query)),
            json!(
                self.topic_item_id
                    .map(|id| id.to_string())
                    .unwrap_or_default()
            ),
            json!(
                self.contact_item_id
                    .map(|id| id.to_string())
                    .unwrap_or_default()
            ),
        ];
        digest(&format!("[{}]", identity.map(|v| v.to_string()).join(", ")))
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Point {
    x: f64,
    y: f64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Camera {
    center: Option<[f64; 2]>,
    zoom: f64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Camera3d {
    position: [f64; 3],
    target: [f64; 3],
    #[serde(default = "initial_version")]
    layout_version: i32,
}

fn initial_version() -> i32 {
    1
}

#[derive(Deserialize, Serialize, Default)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Preferences {
    hidden_entity_kinds: Vec<String>,
    expanded_branches: Vec<Uuid>,
    camera: Option<Camera>,
    camera_3d: Option<Camera3d>,
    resource_branches: BTreeMap<Uuid, i32>,
}

impl Preferences {
    pub fn parse(value: Value) -> Option<Self> {
        if !value.is_object() {
            return None;
        }
        let p: Self = serde_json::from_value(value).ok()?;
        let valid = p.hidden_entity_kinds.len() <= 9
            && p.hidden_entity_kinds.iter().all(|kind| {
                matches!(
                    kind.as_str(),
                    "memory"
                        | "document"
                        | "attachment"
                        | "folder"
                        | "file"
                        | "directory"
                        | "topic"
                        | "contact"
                        | "conversation"
                )
            })
            && p.expanded_branches.len() <= 10_000
            && p.resource_branches.len() <= 10_000
            && p.resource_branches
                .values()
                .all(|pages| (1..=10_000).contains(pages))
            && p.camera
                .as_ref()
                .is_none_or(|c| (0.2..=1_000_000.0).contains(&c.zoom))
            && p.camera_3d.as_ref().is_none_or(|c| {
                (1..=2).contains(&c.layout_version)
                    && c.position.iter().chain(&c.target).all(|n| n.abs() <= 1e15)
            });
        valid.then_some(p)
    }

    pub fn keys(&self) -> HashSet<Uuid> {
        self.expanded_branches
            .iter()
            .chain(self.resource_branches.keys())
            .copied()
            .collect()
    }

    pub fn filter(&mut self, allowed: &HashSet<Uuid>) {
        self.expanded_branches.retain(|id| allowed.contains(id));
        self.resource_branches.retain(|id, _| allowed.contains(id));
    }
}

#[derive(Deserialize)]
pub(super) struct Write {
    pub expected_revision: i32,
    #[serde(default)]
    pub reset_layout: bool,
    #[serde(default)]
    pub positions: BTreeMap<Uuid, Point>,
    #[serde(default)]
    pub preferences: Map<String, Value>,
    #[serde(flatten)]
    pub context: Context,
}

impl Write {
    pub fn valid(&mut self) -> bool {
        // Null camera patches clear the viewport. Other null fields are omitted.
        self.preferences.retain(|key, value| {
            !value.is_null()
                || !matches!(
                    key.as_str(),
                    "hidden_entity_kinds" | "expanded_branches" | "resource_branches"
                )
        });
        self.expected_revision >= 0
            && self.positions.len() <= 500
            && self
                .positions
                .values()
                .all(|p| p.x.abs() <= 1e15 && p.y.abs() <= 1e15)
            && Preferences::parse(Value::Object(self.preferences.clone())).is_some()
    }
}
