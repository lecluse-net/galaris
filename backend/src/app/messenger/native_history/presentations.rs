use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};
use uuid::Uuid;

const MAX_PRESENTATIONS: usize = 4;

#[derive(Deserialize, Serialize, PartialEq)]
pub(crate) struct Presentation {
    id: Uuid,
    source: String,
    pub(crate) connection_id: i32,
    pub(crate) service_id: i32,
    pub(crate) tool_name: String,
    pub(crate) resource_uri: Option<String>,
    table: Table,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Table {
    title: String,
    columns: Vec<String>,
    rows: Vec<Vec<Cell>>,
}

#[derive(Deserialize, Serialize, PartialEq)]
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
            item.resource_uri = item.resource_uri.filter(|uri| {
                uri.starts_with("ui://") && uri.len() > 5 && !uri.chars().any(char::is_control)
            });
            Some(item)
        })
        .collect::<Option<_>>()
        .unwrap_or_default()
}

pub(crate) fn table(value: Value) -> Option<Value> {
    let table: Table = serde_json::from_value(value).ok()?;
    if !table.is_valid() {
        return None;
    }
    serde_json::to_value(table).ok()
}

/// Resolve the same projected message as history. Never use a client-supplied
/// service, account, tool or URI, including on subsequent filter requests.
pub(crate) async fn find(
    db: &mut super::Tx<'_>,
    target: &super::super::native_input::Target,
    message: Uuid,
    presentation: Uuid,
) -> Result<Option<Presentation>, sqlx::Error> {
    let visible = super::CHAT_VISIBLE_MESSAGES;
    let stored = sqlx::query_scalar::<_, Option<String>>(&format!(
        "SELECT (message.metadata->'galaris.mcp-presentations/v1')::text
         FROM public.messenger_messages message
         CROSS JOIN (SELECT $1::uuid AS room_id, $2::integer AS connection_id,
                            $3::integer AS service_id, true AS native) scope
         WHERE {visible} AND message.id=$4 AND message.direction='outbound'
         FOR SHARE OF message"
    ))
    .bind(target.room_id)
    .bind(target.connection_id)
    .bind(target.service_id)
    .bind(message)
    .fetch_optional(&mut **db)
    .await?
    .flatten();
    let mut entries = stored
        .as_deref()
        .map(project)
        .unwrap_or_default()
        .into_iter()
        .filter(|item| item.id == presentation);
    let first = entries.next();
    Ok(first.filter(|entry| entry.resource_uri.is_some() && entries.next().is_none()))
}
