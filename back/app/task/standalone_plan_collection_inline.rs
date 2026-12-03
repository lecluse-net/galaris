//! Derive a bounded inventory from a literal ordered list, never from inference.

use super::Item;
use galaris_editorial::visible_text;
use std::collections::{BTreeMap, BTreeSet};

const MAX_INLINE_ITEMS: usize = 16;

/// The Task already stores normalized rich text. Accept one final plain
/// ordered list with no nesting, numbering overrides or inferred fields.
pub(super) fn explicit_ask_items(objective: &str) -> Option<Vec<Item>> {
    let (intro, list) = objective.trim().split_once("<ol>")?;
    if !intro.starts_with("<p>")
        || !intro.trim_end().ends_with("</p>")
        || ["<ol", "<ul", "<li"].iter().any(|tag| intro.contains(tag))
        || visible_text(intro, false).ok()?.trim().is_empty()
    {
        return None;
    }
    let mut list = list.strip_suffix("</ol>")?.trim();
    let mut items = Vec::new();
    let mut labels = BTreeSet::new();
    while !list.is_empty() {
        let (raw, remaining) = list.strip_prefix("<li>")?.split_once("</li>")?;
        if raw.contains('<') || items.len() >= MAX_INLINE_ITEMS {
            return None;
        }
        let label = visible_text(raw, false).ok()?.trim().to_owned();
        if !(1..=200).contains(&label.chars().count())
            || label.chars().any(char::is_control)
            || !labels.insert(label.clone())
        {
            return None;
        }
        items.push(Item {
            key: (items.len() + 1).to_string(),
            inputs: BTreeMap::from([("detail".into(), label.clone())]),
            label,
        });
        list = remaining.trim();
    }
    (!items.is_empty()).then_some(items)
}
