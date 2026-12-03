//! Read the same small catalogue the Agent editor uses to prepare changes.

use galaris_database::{Error, PgConnection, Row, query};
use serde::Serialize;

use super::Page;

#[derive(Clone, Copy)]
pub enum Kind {
    Title,
    Group,
}

impl Kind {
    pub fn missing_message(self) -> &'static str {
        match self {
            Self::Title => "agent_api.errors.title_not_found",
            Self::Group => "agent_api.errors.group_not_found",
        }
    }
}

#[derive(Serialize)]
pub struct Entry {
    id: i32,
    agent_id: Option<i32>,
    #[serde(flatten)]
    fields: Fields,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Fields {
    Title { label: String, gender: String },
    Group { name: String, order: i32 },
}

async fn entries(
    connection: &mut PgConnection,
    kind: Kind,
    skip: i64,
    limit: i64,
    id: Option<i32>,
) -> Result<Vec<Entry>, Error> {
    let sql = match kind {
        Kind::Title => {
            "SELECT id, label, gender::text AS gender FROM public.titles
                        WHERE ($1::integer IS NULL OR id = $1) ORDER BY id OFFSET $2 LIMIT $3"
        }
        Kind::Group => {
            "SELECT id, name, \"order\" FROM public.agent_groups
                        WHERE deleted_at IS NULL AND ($1::integer IS NULL OR id = $1)
                        ORDER BY \"order\", name, id OFFSET $2 LIMIT $3"
        }
    };
    query(sql)
        .bind(id)
        .bind(skip)
        .bind(limit)
        .fetch_all(connection)
        .await?
        .into_iter()
        .map(|row| {
            let fields = match kind {
                Kind::Title => Fields::Title {
                    label: row.try_get("label")?,
                    gender: row.try_get("gender")?,
                },
                Kind::Group => Fields::Group {
                    name: row.try_get("name")?,
                    order: row.try_get("order")?,
                },
            };
            Ok(Entry {
                id: row.try_get("id")?,
                agent_id: None,
                fields,
            })
        })
        .collect()
}

pub async fn list(
    connection: &mut PgConnection,
    kind: Kind,
    page: Page,
) -> Result<Vec<Entry>, Error> {
    entries(connection, kind, page.skip, page.limit, None).await
}

pub async fn find(
    connection: &mut PgConnection,
    kind: Kind,
    id: i32,
) -> Result<Option<Entry>, Error> {
    Ok(entries(connection, kind, 0, 1, Some(id)).await?.pop())
}
