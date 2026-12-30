//! WorkMessage accepts old provider identifiers. Only attachments with a
//! recoverable local UUID reach the WorkMessageAttachment model.
use super::{ApiError, Uuid, Value, invalid};
use std::collections::HashSet;

fn local(value: &Value) -> Option<Uuid> {
    Uuid::parse_str(value.as_str()?).ok()
}

pub(super) fn validate(message: &Value) -> Result<(), ApiError> {
    let mut seen = HashSet::new();
    for (index, item) in message["attachments"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        if !item.is_object() {
            continue;
        }
        let Some(id) = local(&item["local_id"])
            .or_else(|| local(&item["id"]))
            .or_else(|| local(&message["file_ids"][index]))
        else {
            continue;
        };
        if !seen.insert(id) {
            continue;
        }
        let mime = if item["mime"].is_null() || item["mime"] == "" {
            &item["mime_type"]
        } else {
            &item["mime"]
        };
        let size = if item["size"].is_null() {
            &item["size_bytes"]
        } else {
            &item["size"]
        };
        if ["name", "kind", "uri"]
            .iter()
            .any(|key| item.get(*key).is_some_and(|v| !v.is_string()))
            || (!mime.is_null() && !mime.is_string())
            || (!size.is_null()
                && !size.is_i64()
                && !size.is_u64()
                && !size.is_boolean()
                && !size.as_f64().is_some_and(|n| n.fract() == 0.0)
                && !size
                    .as_str()
                    .is_some_and(|s| s.trim().parse::<i64>().is_ok()))
        {
            return Err(invalid());
        }
    }
    Ok(())
}

#[cfg(test)]
include!("../../tests/datasets/case_edit/topic_files/cases.rs");
