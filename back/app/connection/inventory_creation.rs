//! Live account and policy for native private PLAN Data inventory creation.

use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};

use crate::function_policy::{self, Account, State};

/// Return the unique built-in FileShare account and whether it requires Ask.
/// The configuration is fenced for this transaction. Ask is not a permit.
pub async fn binding(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<Option<(i32, i32, bool)>, Error> {
    let Some(service) =
        query_scalar::<_, i32>("SELECT id FROM public.services WHERE code='file_sharing'")
            .fetch_optional(&mut **tx)
            .await?
    else {
        return Ok(None);
    };
    // The configuration writer takes the exclusive Service lock. Never
    // wait on it with the Task owner's rows already locked.
    if !query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock_shared(147,$1)")
        .bind(service)
        .fetch_one(&mut **tx)
        .await?
    {
        return Ok(None);
    }
    let rows = query(
        "SELECT c.id FROM public.connections c JOIN public.services s ON s.id=c.service_id
        WHERE c.agent_id=$1 AND c.service_id=$2 AND c.active AND s.code='file_sharing'
          AND nullif(s.mcp_config,'null'::jsonb) IS NULL AND nullif(s.rest_config,'null'::jsonb) IS NULL
          AND nullif(s.file_share_config,'null'::jsonb) IS NULL AND nullif(s.messenger_config,'null'::jsonb) IS NULL
          AND nullif(s.mail_config,'null'::jsonb) IS NULL AND nullif(s.calendar_config,'null'::jsonb) IS NULL
          AND nullif(s.listener_config,'null'::jsonb) IS NULL
        ORDER BY c.id LIMIT 2 FOR SHARE OF c,s",
    )
    .bind(agent)
    .bind(service)
    .fetch_all(&mut **tx)
    .await?;
    let [row] = rows.as_slice() else {
        return Ok(None);
    };
    let connection: i32 = row.try_get("id")?;
    let policy = function_policy::committed(
        tx,
        Account {
            agent,
            service,
            connection,
        },
        "file_create",
        "tool",
        State::Ask,
    )
    .await?;
    match policy.map(|policy| policy.state) {
        Some(State::Enabled) => Ok(Some((service, connection, false))),
        Some(State::Ask) => Ok(Some((service, connection, true))),
        _ => Ok(None),
    }
}
