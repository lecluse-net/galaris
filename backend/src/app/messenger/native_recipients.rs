//! Available native Chat connections for a caller's dialogue scope.

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use sqlx::{FromRow, Postgres, Transaction};

use super::native_room::next_label;
use crate::core::editorial::fragment::{self, parse_fragment};

pub(super) const AVAILABLE: &str = "FROM public.connections c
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
    job_title: Option<String>,
    #[serde(rename = "personality_preview", serialize_with = "serialize_preview")]
    personality: Option<String>,
    active: bool,
    #[sqlx(default)]
    suggested_room_label: String,
}

// Never fall back to exposing the stored HTML when a legacy fragment is invalid.
fn serialize_preview<S: serde::Serializer>(
    personality: &Option<String>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let Some(html) = personality.as_deref().filter(|html| !html.is_empty()) else {
        return serializer.serialize_str("");
    };
    let visible = parse_fragment(html, fragment::Profile::Document, false)
        .and_then(|fragment| fragment.visible_text())
        .unwrap_or_default();
    let text = visible.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() > 240 {
        let prefix: String = text.chars().take(239).collect();
        return serializer.serialize_str(&format!("{}…", prefix.trim_end()));
    }
    serializer.serialize_str(&text)
}

#[derive(Serialize)]
pub(crate) struct RecipientCatalog {
    agents: Vec<Agent>,
    total: i64,
}

pub(crate) async fn chat_driver(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<String, sqlx::Error> {
    sqlx::query_scalar("SELECT agent_driver FROM public.agents WHERE id=$1 AND deleted_at IS NULL")
        .bind(agent)
        .fetch_one(&mut **db)
        .await
}

#[derive(FromRow, Serialize)]
pub(crate) struct ViewerAgent {
    agent_id: i32,
    code: String,
    display_name: String,
}

pub(crate) async fn viewer_agents(
    db: &mut Transaction<'_, Postgres>,
    manager: i32,
    global: bool,
) -> Result<Vec<ViewerAgent>, sqlx::Error> {
    sqlx::query_as(
        "SELECT a.id AS agent_id,a.code,
            coalesce(nullif(trim(concat_ws(' ',a.first_name,a.last_name)),''),a.code) AS display_name
         FROM public.agents a
         WHERE a.deleted_at IS NULL AND (a.user_id=$1 OR $2)
           AND EXISTS (SELECT FROM public.messenger_users u JOIN public.messenger_room_users m ON m.user_id=u.id
                       WHERE u.agent_id=a.id AND u.deleted_at IS NULL)
         ORDER BY a.first_name,a.last_name,a.id",
    )
    .bind(manager)
    .bind(global)
    .fetch_all(&mut **db)
    .await
}

#[derive(FromRow, Serialize)]
pub(crate) struct Profile {
    job_title: Option<String>,
    job_description: Option<String>,
    personality: Option<String>,
}

pub(crate) async fn profile(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<Option<Profile>, sqlx::Error> {
    sqlx::query_as(&format!(
        "SELECT a.job_title,a.job_description,a.personality {AVAILABLE} LIMIT 1"
    ))
    .bind(&[agent][..])
    .bind("")
    .fetch_optional(&mut **db)
    .await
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
        "SELECT a.id AS agent_id, c.id AS connection_id, a.code, a.job_title, a.personality,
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

#[derive(FromRow, Serialize)]
pub(crate) struct IdentityMapping {
    service_id: i32,
    service_code: String,
    service_label: String,
    source: String,
    external_id: Option<String>,
    display_name: Option<String>,
}

/// A profile lists external messaging services even before the user links a
/// human account. Service credentials and other users' identifiers stay private.
pub(crate) async fn identities(
    db: &mut Transaction<'_, Postgres>,
    user: i32,
) -> Result<Vec<IdentityMapping>, sqlx::Error> {
    sqlx::query_as(
        "SELECT s.id AS service_id, s.code AS service_code, s.label AS service_label,
            lower(trim(coalesce(nullif(s.messenger_config->>'service',''), s.code))) AS source,
            linked.external_id, linked.display_name
         FROM public.services s
         LEFT JOIN public.messenger_users linked ON linked.service_id=s.id AND linked.galaris_user_id=$1
           AND linked.deleted_at IS NULL
         WHERE s.messenger_config IS NOT NULL AND s.code <> 'chat'
         ORDER BY s.label, s.id",
    )
    .bind(user)
    .fetch_all(&mut **db)
    .await
}

/// Remove only the viewer's external link, preserving any agent association
/// discovered since linking. Native Chat memberships stay untouched.
pub(crate) async fn unlink_identity(
    db: &mut Transaction<'_, Postgres>,
    user: i32,
    service: i32,
) -> Result<(), sqlx::Error> {
    let changed = sqlx::query(
        "UPDATE public.messenger_users linked SET galaris_user_id=NULL, updated_at=now(), updated_by=$1
         FROM public.services s
         WHERE linked.galaris_user_id=$1 AND linked.service_id=$2 AND linked.deleted_at IS NULL
           AND s.id=linked.service_id AND s.code <> 'chat' AND s.messenger_config IS NOT NULL",
    )
    .bind(user)
    .bind(service)
    .execute(&mut **db)
    .await?;
    if changed.rows_affected() != 0 {
        crate::core::websocket::notify(
            db,
            "chat.scope_changed",
            None,
            serde_json::json!({"user_id":user}),
        )
        .await?;
    }
    Ok(())
}
