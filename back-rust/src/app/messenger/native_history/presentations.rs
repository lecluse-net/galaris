use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};
use uuid::Uuid;

const MAX_PRESENTATIONS: usize = 4;

#[derive(Deserialize, Serialize)]
pub(super) struct Presentation {
    id: Uuid,
    source: String,
    connection_id: i32,
    service_id: i32,
    tool_name: String,
    resource_uri: Option<String>,
    table: Table,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Table {
    title: String,
    columns: Vec<String>,
    rows: Vec<Vec<Cell>>,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum Cell {
    Text(String),
    Boolean(bool),
    Number(Number),
    Empty(()),
}

impl Table {
    fn is_valid(&self) -> bool {
        fn valid_label(label: &str) -> bool {
            (1..=200).contains(&label.chars().count())
        }
        valid_label(&self.title)
            && (1..=16).contains(&self.columns.len())
            && self.columns.iter().all(|label| valid_label(label))
            && self.rows.len() <= 100
            && self.rows.iter().all(|row| {
                row.len() == self.columns.len()
                    && row.iter().all(|cell| match cell {
                        Cell::Text(text) => text.chars().count() <= 1000,
                        _ => true,
                    })
            })
            && serde_json::to_vec(self).is_ok_and(|bytes| bytes.len() <= 64_000)
    }
}

/// Validate stored tables exactly as they are published, keeping app operations
/// disabled until a live resource can be resolved under the current authority.
pub(super) fn project(value: &str) -> Vec<Presentation> {
    let Ok(Value::Array(entries)) = serde_json::from_str(value) else {
        return Vec::new();
    };
    entries
        .into_iter()
        .take(MAX_PRESENTATIONS)
        .map(|entry| {
            let mut item: Presentation = serde_json::from_value(entry).ok()?;
            if item.source.chars().count() > 200
                || item.tool_name.chars().count() > 255
                || item
                    .resource_uri
                    .as_ref()
                    .is_some_and(|uri| uri.chars().count() > 1000)
                || !item.table.is_valid()
            {
                return None;
            }
            item.resource_uri = None;
            Some(item)
        })
        .collect::<Option<_>>()
        .unwrap_or_default()
}
