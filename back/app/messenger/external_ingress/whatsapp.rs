//! Route a signed WhatsApp batch by effective phone number. Duplicate
//! mappings are ambiguous even if one of the proposed agents was retired.
use super::{IngressError, Scope, Tx, matches_protocol};
use crate::app::connection::parameters;
use std::collections::BTreeSet;

pub(crate) struct Route {
    pub scope: Scope,
    pub number: String,
    pub allowed: String,
}

#[derive(sqlx::FromRow)]
struct Candidate {
    connection_id: i32,
    service_id: i32,
    agent_id: i32,
    kind: String,
    number: Option<String>,
    global_number: Option<sqlx::types::Json<parameters::GlobalParam>>,
    allowed: Option<String>,
    global_allowed: Option<sqlx::types::Json<parameters::GlobalParam>>,
}

pub(crate) async fn lock_routes(
    db: &mut Tx<'_>,
    service: Option<i64>,
    numbers: &BTreeSet<&str>,
) -> Result<Vec<Route>, IngressError> {
    let rows: Vec<Candidate> = sqlx::query_as(
        "SELECT c.id AS connection_id,c.service_id,c.agent_id,s.messenger_config->>'service' AS kind,
                phone.param_value AS number,
                NULLIF(s.global_params->(s.messenger_config #>> '{param_map,phone_number_id}'),'null') AS global_number,
                allowed.param_value AS allowed,
                NULLIF(s.global_params->'allowed_phone_numbers','null') AS global_allowed
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         LEFT JOIN public.connection_params phone ON phone.connection_id=c.id
           AND phone.param_name=s.messenger_config #>> '{param_map,phone_number_id}'
         LEFT JOIN public.connection_params allowed ON allowed.connection_id=c.id
           AND allowed.param_name='allowed_phone_numbers'
         WHERE c.active AND ($1::bigint IS NULL OR c.service_id=$1)
           AND coalesce(s.messenger_config #>> '{param_map,phone_number_id}', '') <> ''
           AND s.messenger_config->>'service' IS NOT NULL ORDER BY c.id",
    )
    .bind(service)
    .fetch_all(&mut **db)
    .await?;
    let mut matched = std::collections::BTreeMap::new();
    for candidate in rows {
        if !matches_protocol(&candidate.kind, "whatsapp") {
            continue;
        }
        let Some(number) = parameters::effective(
            candidate.number.as_deref(),
            candidate.global_number.as_deref(),
        )
        .filter(|number| numbers.contains(*number)) else {
            continue;
        };
        let allowed = parameters::effective(
            candidate.allowed.as_deref(),
            candidate.global_allowed.as_deref(),
        )
        .unwrap_or_default()
        .to_owned();
        let Candidate {
            connection_id,
            service_id,
            agent_id,
            ..
        } = candidate;
        let scope = Scope {
            connection_id,
            service_id,
            agent_id,
            protocol: "whatsapp",
        };
        matched
            .entry(number.to_owned())
            .and_modify(|account| *account = None)
            .or_insert(Some(Route {
                scope,
                number: number.to_owned(),
                allowed,
            }));
    }
    let mut unique: Vec<_> = matched.into_values().flatten().collect();
    unique.sort_by_key(|account| account.scope.connection_id);
    if unique.is_empty() {
        return Ok(unique);
    }
    let channels = super::super::catalogue::lock_channels(db).await?;
    if !super::super::catalogue::enabled(channels.as_deref()).contains(&"whatsapp") {
        return Err(IngressError::Revoked);
    }
    let ids = unique
        .iter()
        .map(|route| route.scope.connection_id)
        .collect::<Vec<_>>();
    let locked = sqlx::query_as::<_, (i32, i32, i32, Option<String>)>(
        "SELECT c.id,c.service_id,c.agent_id,s.messenger_config->>'service'
         FROM public.connections c
         JOIN public.services s ON s.id=c.service_id
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE c.active AND c.id=ANY($1)
         ORDER BY c.id FOR NO KEY UPDATE OF c FOR SHARE OF s,a",
    )
    .bind(ids)
    .fetch_all(&mut **db)
    .await?;
    if locked.len() != unique.len()
        || locked
            .into_iter()
            .zip(&unique)
            .any(|((id, service, agent, kind), route)| {
                let scope = route.scope;
                (id, service, agent) != (scope.connection_id, scope.service_id, scope.agent_id)
                    || kind.is_none_or(|value| !matches_protocol(&value, scope.protocol))
            })
    {
        return Err(IngressError::Revoked);
    }
    Ok(unique)
}

pub(crate) async fn recent_sender(
    db: &mut Tx<'_>,
    scope: Scope,
    peer: &str,
    bot: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.messenger_messages WHERE connection_id=$1
           AND service_id=$2 AND platform='whatsapp' AND direction='inbound' AND user_id=$3 AND room_id=$3
           AND metadata->>'recipient_id'=$4 AND deleted_at IS NULL
           AND created_at BETWEEN clock_timestamp()-interval '24 hours' AND clock_timestamp())",
    )
    .bind(scope.connection_id)
    .bind(scope.service_id)
    .bind(peer)
    .bind(bot)
    .fetch_one(&mut **db)
    .await
}
