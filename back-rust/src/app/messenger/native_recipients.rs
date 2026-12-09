//! Available native Chat connections for a caller's dialogue scope.

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use sqlx::{FromRow, Postgres, Transaction};

use super::native_room::next_label;

const AVAILABLE: &str = "FROM public.connections c
    JOIN public.services s ON s.id = c.service_id AND s.code = 'chat'
    JOIN public.agents a ON a.id = c.agent_id AND a.deleted_at IS NULL
    LEFT JOIN public.connection_params setting
      ON setting.connection_id = c.id AND setting.param_name = 'chat.channel_enabled'
    WHERE c.active AND a.id = ANY($1)
      AND lower(coalesce(
        CASE WHEN s.global_params->'chat.channel_enabled'->>'forced' = 'true'
                  AND nullif(s.global_params->'chat.channel_enabled'->>'value', '') IS NOT NULL
             THEN s.global_params->'chat.channel_enabled'->>'value'
             ELSE coalesce(nullif(setting.param_value, ''),
                           nullif(s.global_params->'chat.channel_enabled'->>'value', ''),
                           nullif(s.connection_schema->'params'->'chat.channel_enabled'->>'default', ''))
        END, 'true'
      )) IN ('true', '1')
      AND ($2 = '' OR strpos(lower(trim(concat_ws(' ', a.first_name, a.last_name))), $2) > 0
                  OR strpos(lower(a.code), $2) > 0)";

#[derive(FromRow, Serialize)]
struct Agent {
    agent_id: i32,
    connection_id: i32,
    code: String,
    display_name: String,
    active: bool,
    #[sqlx(default)]
    suggested_room_label: String,
}

#[derive(Serialize)]
pub(crate) struct RecipientCatalog {
    agents: Vec<Agent>,
    total: i64,
}

pub(crate) async fn list(
    db: &mut Transaction<'_, Postgres>,
    requester: i32,
    agent_ids: &[i32],
    search: &str,
    page: i64,
    page_size: Option<i64>,
) -> Result<RecipientCatalog, sqlx::Error> {
    if agent_ids.is_empty() {
        return Ok(RecipientCatalog {
            agents: Vec::new(),
            total: 0,
        });
    }
    let search = search.trim().to_lowercase();
    let total = sqlx::query_scalar(&format!("SELECT count(*) {AVAILABLE}"))
        .bind(agent_ids)
        .bind(&search)
        .fetch_one(&mut **db)
        .await?;
    let mut agents: Vec<Agent> = sqlx::query_as(&format!(
        "SELECT a.id AS agent_id, c.id AS connection_id, a.code,
                coalesce(nullif(trim(concat_ws(' ', a.first_name, a.last_name)), ''), a.code) AS display_name,
                true AS active
         {AVAILABLE}
         ORDER BY a.first_name, a.last_name, a.id, c.id OFFSET $3 LIMIT $4",
    ))
    .bind(agent_ids)
    .bind(search)
    .bind((page - 1).saturating_mul(page_size.unwrap_or_default()))
    .bind(page_size)
    .fetch_all(&mut **db)
    .await?;
    if agents.is_empty() {
        return Ok(RecipientCatalog { agents, total });
    }
    let connection_ids: Vec<_> = agents.iter().map(|agent| agent.connection_id).collect();
    let known_labels: Vec<(i32, String)> = sqlx::query_as(
        "SELECT r.connection_id, coalesce(m.custom_label, r.label)
         FROM public.messenger_rooms r
         JOIN public.connections c ON c.id = r.connection_id
         JOIN public.messenger_room_users m ON m.room_id = r.id AND m.role = 'owner'
         JOIN public.messenger_users i ON i.id = m.user_id AND i.service_id = c.service_id
         WHERE r.connection_id = ANY($1) AND r.kind = 'direct' AND r.conversation_type = 'text'
           AND r.deleted_at IS NULL AND i.deleted_at IS NULL AND NOT i.is_ai
           AND i.external_id = 'user:' || $2::integer::text
           AND (i.galaris_user_id = $2 OR i.galaris_user_id IS NULL)",
    )
    .bind(&connection_ids)
    .bind(requester)
    .fetch_all(&mut **db)
    .await?;
    let mut labels: HashMap<i32, HashSet<String>> = HashMap::new();
    for (connection, label) in known_labels {
        labels.entry(connection).or_default().insert(label);
    }
    for agent in &mut agents {
        agent.suggested_room_label = labels.get(&agent.connection_id).map_or_else(
            || agent.display_name.trim().chars().take(500).collect(),
            |known| next_label(&agent.display_name, known),
        );
    }
    Ok(RecipientCatalog { agents, total })
}
