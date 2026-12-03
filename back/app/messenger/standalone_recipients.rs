//! Available native Chat connections and private room naming suggestions.

use std::collections::{HashMap, HashSet};

use galaris_database::{Error, PgConnection, Row, query};
use serde::Serialize;

use super::{
    standalone_room_create::available_label, standalone_room_read::CHAT_CONNECTION_CHANNEL,
};

#[derive(Serialize)]
pub struct Catalogue {
    agents: Vec<Recipient>,
    total: i64,
}

#[derive(Serialize)]
struct Recipient {
    agent_id: i32,
    connection_id: i32,
    code: String,
    display_name: String,
    suggested_room_label: String,
    active: bool,
}

/// The caller has cut the list to its authorized Agent scope and owns a
/// single PostgreSQL read snapshot. No room or identity is reserved here.
pub async fn list(
    db: &mut PgConnection,
    owner: i32,
    allowed: &[i32],
    search: &str,
    page: i64,
    page_size: Option<i64>,
) -> Result<Catalogue, Error> {
    if allowed.is_empty() {
        return Ok(Catalogue {
            agents: Vec::new(),
            total: 0,
        });
    }

    // Keep an exact count even when the requested page is beyond the end.
    // Position tests a literal substring, not SQL wildcard patterns.
    let catalogue = format!(
        "WITH matches AS MATERIALIZED (
            SELECT a.id AS agent_id, c.id AS connection_id, a.code, a.first_name, a.last_name
            FROM public.connections c
            JOIN public.services s ON s.id=c.service_id
            JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
            WHERE a.id=ANY($1) AND s.code='chat' AND c.active
              AND lower({CHAT_CONNECTION_CHANNEL}) IN ('true','1')
              AND ($2='' OR position($2 IN lower(trim(concat_ws(' ', a.first_name, a.last_name))))>0
                         OR position($2 IN lower(a.code))>0)
        )
        SELECT t.total, p.*
        FROM (SELECT count(*) AS total FROM matches) t
        LEFT JOIN (
            SELECT * FROM matches ORDER BY first_name, last_name, agent_id
            LIMIT $3 OFFSET $4
        ) p ON true
        ORDER BY p.first_name, p.last_name, p.agent_id",
    );
    let search = search.trim().to_lowercase();
    let offset = page_size.map_or(0, |limit| {
        page.saturating_sub(1).max(0).saturating_mul(limit)
    });
    let rows = query(&catalogue)
        .bind(allowed)
        .bind(search)
        .bind(page_size)
        .bind(offset)
        .fetch_all(&mut *db)
        .await?;
    let mut total = 0;
    let mut agents = Vec::new();
    for row in rows {
        total = row.try_get("total")?;
        let Some(agent_id) = row.try_get::<Option<i32>, _>("agent_id")? else {
            continue;
        };
        let code: String = row.try_get("code")?;
        let name = format!(
            "{} {}",
            row.try_get::<&str, _>("first_name")?,
            row.try_get::<&str, _>("last_name")?,
        );
        let name = name.trim();
        let display_name = if name.is_empty() {
            code.clone()
        } else {
            name.to_owned()
        };
        agents.push(Recipient {
            agent_id,
            connection_id: row.try_get("connection_id")?,
            code,
            display_name,
            suggested_room_label: String::new(),
            active: true,
        });
    }
    if !agents.is_empty() {
        let connections = agents
            .iter()
            .map(|agent| agent.connection_id)
            .collect::<Vec<_>>();
        let mut labels = room_labels(db, owner, &connections).await?;
        for agent in &mut agents {
            let existing = labels.entry(agent.connection_id).or_default();
            agent.suggested_room_label = available_label(&agent.display_name, existing);
        }
    }
    Ok(Catalogue { agents, total })
}

async fn room_labels(
    db: &mut PgConnection,
    owner: i32,
    connections: &[i32],
) -> Result<HashMap<i32, HashSet<String>>, Error> {
    let rows = query(
        "SELECT r.connection_id, COALESCE(m.custom_label, r.label) AS label
         FROM public.messenger_rooms r
         JOIN public.messenger_room_users m ON m.room_id=r.id AND m.role='owner'
         JOIN public.messenger_users u ON u.id=m.user_id AND NOT u.is_ai AND u.deleted_at IS NULL
         WHERE r.connection_id=ANY($1) AND r.kind='direct' AND r.conversation_type='text'
           AND r.deleted_at IS NULL AND u.external_id=$2",
    )
    .bind(connections)
    .bind(format!("user:{owner}"))
    .fetch_all(db)
    .await?;
    let mut labels: HashMap<i32, HashSet<String>> = HashMap::new();
    for row in rows {
        labels
            .entry(row.try_get("connection_id")?)
            .or_default()
            .insert(row.try_get("label")?);
    }
    Ok(labels)
}
