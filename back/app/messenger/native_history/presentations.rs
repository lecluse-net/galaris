use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};
use uuid::Uuid;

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
        !self.columns.is_empty() && self.rows.iter().all(|row| row.len() == self.columns.len())
    }
}

pub(super) fn project(value: &str) -> Vec<Presentation> {
    let Ok(Value::Array(entries)) = serde_json::from_str(value) else {
        return Vec::new();
    };
    entries
        .into_iter()
        .filter_map(|entry| {
            let mut item: Presentation = serde_json::from_value(entry).ok()?;
            if !item.table.is_valid()
            {
                return None;
            }
            item.resource_uri = item.resource_uri.filter(|uri| {
                uri.starts_with("ui://") && uri.len() > 5 && !uri.chars().any(char::is_control)
            });
            Some(item)
        })
        .collect()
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
    let stored = sqlx::query_scalar::<_, Option<String>>(sqlx::AssertSqlSafe(format!(
        "SELECT (message.metadata->'galaris.mcp-presentations/v1')::text
         FROM public.messenger_messages message
         CROSS JOIN (SELECT $1::uuid AS room_id, $2::integer AS connection_id,
                            $3::integer AS service_id, true AS native) scope
         WHERE {visible} AND message.id=$4 AND message.direction='outbound'
         FOR SHARE OF message"
    )))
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
