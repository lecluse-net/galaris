//! Find an unambiguous agent for an exact effective account parameter.

use galaris_database::{Error, PgConnection, Postgres, Row, Transaction, query, query_scalar};
use galaris_services::effective_parameters::GlobalMatch;

/// One configured, active account. The selected credential stays in server
/// memory and is never part of a resource descriptor.
#[derive(PartialEq, Eq)]
pub struct ActiveFileAccount {
    id: i32,
    pub provider: String,
    pub base_url: String,
    pub stored_token: String,
}

pub async fn active_http_file_account(
    connection: &mut PgConnection,
    agent: i32,
    code: &str,
) -> Result<Option<ActiveFileAccount>, Error> {
    let rows = query(
        "SELECT c.id, s.file_share_config->>'service' AS provider,
                s.file_share_config->>'base_url' AS base_url,
                CASE WHEN inherited.value IS NOT NULL AND inherited.forced
                     THEN inherited.value ELSE coalesce(nullif(p.param_value, ''), inherited.value) END AS token
         FROM public.connections c
         JOIN public.services s ON s.id = c.service_id
         CROSS JOIN LATERAL (SELECT s.file_share_config->'param_map'->>'token' AS name) binding
         LEFT JOIN public.connection_params p ON p.connection_id = c.id AND p.param_name = binding.name
         CROSS JOIN LATERAL (SELECT
             CASE WHEN jsonb_typeof(s.global_params->binding.name->'value') = 'string'
                       THEN nullif(s.global_params->binding.name->>'value', '') END AS value,
             s.global_params->binding.name->'forced' = 'true'::jsonb AS forced
         ) inherited
         WHERE c.agent_id = $1 AND c.active AND s.code = $2 AND s.file_share_config IS NOT NULL
           AND NULLIF(s.mail_config, 'null'::jsonb) IS NULL
           AND NULLIF(s.messenger_config, 'null'::jsonb) IS NULL
           AND binding.name <> 'services.management_scope'
           AND s.connection_schema->'params'->binding.name->>'type' = 'password'
         ORDER BY c.id LIMIT 2",
    )
    .bind(agent)
    .bind(code)
    .fetch_all(connection)
    .await?;
    let [row] = rows.as_slice() else {
        // A URI has no account selector for this provider. Never choose between
        // two active accounts, even if only one has a usable credential.
        return Ok(None);
    };
    let provider: Option<String> = row.try_get("provider")?;
    let base_url: Option<String> = row.try_get("base_url")?;
    let token: Option<String> = row.try_get("token")?;
    match (provider, base_url, token) {
        (Some(provider), Some(base_url), Some(stored_token)) => Ok(Some(ActiveFileAccount {
            id: row.try_get("id")?,
            provider,
            base_url,
            stored_token,
        })),
        _ => Ok(None),
    }
}

pub async fn unique_agent(
    tx: &mut Transaction<'_, Postgres>,
    service: i32,
    name: &str,
    external: &str,
    inherited: GlobalMatch,
) -> Result<Option<i32>, Error> {
    // Include inactive accounts. The dialogue guard must still reject such a
    // peer instead of misclassifying the canonical identity as a human.
    query_scalar(
        "SELECT min(c.agent_id) FROM public.connections c
         LEFT JOIN public.connection_params p ON p.connection_id = c.id AND p.param_name = $2
         WHERE c.service_id = $1 AND (
           CASE WHEN $4 THEN $5
                ELSE p.param_value = $3 OR ($5 AND coalesce(p.param_value, '') = '') END
         )
         HAVING count(DISTINCT c.agent_id) = 1",
    )
    .bind(service)
    .bind(name)
    .bind(external)
    .bind(inherited.forced)
    .bind(inherited.matches)
    .fetch_optional(&mut **tx)
    .await
}
