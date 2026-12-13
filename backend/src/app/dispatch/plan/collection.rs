//! Strict, finite manifest read from an acknowledged Data document.
//! Keys and labels are opaque. An item cannot supply tools or authority.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub(crate) const MAX_CHARS: usize = 2_000_000;
pub(crate) const MAX_ITEMS: usize = 1_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    inventory_uri: String,
}

/// Historical document aliases are normalized only for the subsequent
/// verified Data lookup. A text document cannot qualify as an inventory.
pub(crate) fn inventory_uri(response: &str) -> Option<String> {
    let response = response.trim();
    let response = match response.strip_prefix("```") {
        Some(block) => {
            let (language, body) = block.split_once('\n')?;
            if !language.trim().is_empty() && !language.trim().eq_ignore_ascii_case("json") {
                return None;
            }
            body.strip_suffix("```")?.trim()
        }
        None => response,
    };
    let Receipt { inventory_uri } =
        if response.starts_with("data://") || response.starts_with("document://") {
            Receipt {
                inventory_uri: response.to_owned(),
            }
        } else {
            serde_json::from_str(response).ok()?
        };
    let raw = inventory_uri
        .strip_prefix("data://")
        .or_else(|| inventory_uri.strip_prefix("document://"))?;
    let id = Uuid::parse_str(raw).ok()?;
    (id.to_string().eq_ignore_ascii_case(raw)).then(|| format!("data://{id}"))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Inventory {
    schema_version: String,
    collection_work: String,
    complete: bool,
    item_count: usize,
    items: Vec<Item>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Item {
    pub key: String,
    pub label: String,
    inputs: BTreeMap<String, String>,
}

impl Inventory {
    pub(crate) fn parse(text: &str, root: Uuid) -> Option<Self> {
        if text.chars().count() > MAX_CHARS {
            return None;
        }
        let inventory: Self = serde_json::from_str(text).ok()?;
        let mut keys = BTreeSet::new();
        if inventory.schema_version != "galaris.collection/v1"
            || inventory.collection_work != format!("galaris://work/{root}")
            || !inventory.complete
            || inventory.item_count > MAX_ITEMS
            || inventory.item_count != inventory.items.len()
            || !inventory.items.iter().all(|item| {
                let valid = |text: &str, limit: usize| {
                    !text.contains('\0') && text.chars().count() <= limit
                };
                !item.key.is_empty()
                    && valid(&item.key, 500)
                    && keys.insert(&item.key)
                    && !item.label.trim().is_empty()
                    && valid(&item.label, 200)
                    && item.inputs.len() <= 32
                    && item
                        .inputs
                        .iter()
                        .all(|(k, v)| !k.contains('\0') && valid(v, 4000))
            })
        {
            return None;
        }
        Some(inventory)
    }

    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    pub(crate) fn wave(&self, allocated: usize, limit: usize) -> Option<&[Item]> {
        self.items
            .get(allocated..allocated.saturating_add(limit).min(self.items.len()))
    }
}
