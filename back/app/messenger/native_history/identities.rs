//! Resolve remote identities for read projections and initial Talk imports.
use super::{Member, Tx};
use crate::app::{
    connection::{messenger_account::matches_protocol, parameters},
    services::management_read::is_sealed_connection_value,
};
use std::collections::HashMap;
use uuid::Uuid;

/// Members referenced by non-deleted messages, after the caller has verified
/// room access. Keep unresolved authors for historical account matching.
pub(crate) async fn authors(
    db: &mut sqlx::PgConnection,
    room: Uuid,
) -> Result<Vec<(i32, String, Option<i32>)>, sqlx::Error> {
    sqlx::query_as(
        "WITH authors AS (
             SELECT DISTINCT CASE WHEN direction='inbound' THEN user_id
                                  ELSE metadata->>'sender_id' END AS external_id
             FROM public.messenger_messages WHERE messenger_room_id=$1 AND deleted_at IS NULL
         )
         SELECT u.service_id,u.external_id,u.agent_id FROM authors
         JOIN public.messenger_room_users m ON m.room_id=$1
         JOIN public.messenger_users u ON u.id=m.user_id AND u.external_id=authors.external_id
         WHERE u.deleted_at IS NULL AND (u.agent_id IS NULL OR u.is_ai)",
    )
    .bind(room)
    .fetch_all(db)
    .await
}

pub(super) async fn enrich(
    db: &mut Tx<'_>,
    people: Vec<(&str, &mut Member)>,
) -> Result<(), sqlx::Error> {
    let mut requested = HashMap::new();
    for (source, person) in &people {
        if person.agent_id.is_some()
            || person.external_id.is_empty()
            || is_sealed_connection_value(&person.external_id)
        {
            continue;
        }
        let role = if matches_protocol(source, "nextcloud_talk") {
            "login"
        } else {
            "user_id"
        };
        requested.insert(person.id, role);
    }
    let matches = configured_agents(db, requested).await?;
    for (_, person) in people {
        if let Some(&agent) = matches.get(&person.id) {
            person.agent_id = Some(agent);
            person.is_ai = true;
        }
    }
    Ok(())
}

/// Only freshly inserted observations may acquire an initial agent binding.
/// Conflict losers never overwrite a local human link or a previous agent.
pub(super) async fn bind_new_talk_accounts(
    db: &mut Tx<'_>,
    inserted: &[(Uuid, String)],
) -> Result<(), sqlx::Error> {
    let requested = inserted
        .iter()
        .filter(|(_, external)| !is_sealed_connection_value(external))
        .map(|(id, _)| (*id, "login"))
        .collect();
    let matches = configured_agents(db, requested).await?;
    if matches.is_empty() {
        return Ok(());
    }
    let (ids, agents): (Vec<_>, Vec<_>) = matches.into_iter().unzip();
    sqlx::query(
        "UPDATE public.messenger_users u SET agent_id=matched.agent, is_ai=true
         FROM unnest($1::uuid[], $2::integer[]) AS matched(id,agent)
         WHERE u.id=matched.id AND u.agent_id IS NULL AND u.galaris_user_id IS NULL",
    )
    .bind(ids)
    .bind(agents)
    .execute(&mut **db)
    .await?;
    Ok(())
}

async fn configured_agents(
    db: &mut Tx<'_>,
    requested: HashMap<Uuid, &'static str>,
) -> Result<HashMap<Uuid, i32>, sqlx::Error> {
    if requested.is_empty() {
        return Ok(HashMap::new());
    }
    // Historical authors can still match inactive accounts. An alias belonging
    // to multiple distinct agents never establishes a link. Only return IDs.
    let (ids, roles): (Vec<_>, Vec<_>) = requested.into_iter().unzip();
    let matches: HashMap<_, _> = sqlx::query_as::<_, (Uuid, i32)>(
        "WITH targets AS (
            SELECT i.id, i.external_id, i.service_id,
                   coalesce(nullif(s.messenger_config->'param_map'->>r.role,''), r.role) AS name,
                   s.connection_schema->'params' AS definitions, s.global_params
            FROM unnest($1::uuid[], $2::text[]) AS r(id,role)
            JOIN public.messenger_users i ON i.id=r.id AND i.agent_id IS NULL
              AND (r.role <> 'login' OR i.galaris_user_id IS NULL)
            JOIN public.services s ON s.id=i.service_id
         ), aliases AS (
            SELECT id, external_id, service_id, name,
                   CASE WHEN jsonb_typeof(definitions->name)='object'
                         AND jsonb_typeof(global_params->name->'value')='string'
                         AND (global_params->name->>'value') <> ''
                        THEN global_params->name END AS inherited
            FROM targets
            WHERE (definitions->name->>'type') IS DISTINCT FROM 'password'
              AND name NOT IN ($3,$4)
         )
         SELECT a.id, min(c.agent_id)
         FROM aliases a
         JOIN public.connections c ON c.service_id=a.service_id
         LEFT JOIN public.connection_params p ON p.connection_id=c.id AND p.param_name=a.name
         WHERE a.external_id=CASE WHEN a.inherited->'forced'='true'::jsonb
                 THEN a.inherited->>'value'
                 ELSE coalesce(nullif(p.param_value,''), a.inherited->>'value') END
         GROUP BY a.id HAVING count(DISTINCT c.agent_id)=1",
    )
    .bind(ids)
    .bind(roles)
    .bind(parameters::MANAGEMENT_SCOPE)
    .bind(parameters::WORK_DELEGATION_SCOPE)
    .fetch_all(&mut **db)
    .await?
    .into_iter()
    .collect();
    Ok(matches)
}
