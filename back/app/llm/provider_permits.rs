//! Maintenance of committed provider permits, not authorization of physical calls.

use galaris_database::{Error, Postgres, Transaction, query};
use serde_json::json;

pub(crate) async fn release(
    tx: &mut Transaction<'_, Postgres>,
    call_id: &str,
) -> Result<(), Error> {
    query(
        "WITH released AS (
           DELETE FROM public.llm_provider_permits WHERE call_id = $1::text::uuid RETURNING provider_id
         )
         SELECT pg_notify('llm_provider_capacity', provider_id::text) FROM released",
    )
    .bind(call_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(crate) async fn renew(
    tx: &mut Transaction<'_, Postgres>,
    ids: Vec<String>,
) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    query(
        "WITH tick AS MATERIALIZED (SELECT clock_timestamp() AS ts)
         UPDATE public.llm_provider_permits permit SET expires_at = tick.ts + interval '3 minutes'
          FROM tick, public.llm_calls call
         WHERE call.id = permit.call_id AND call.status = 'running'
           AND permit.call_id IN (SELECT value::uuid FROM jsonb_array_elements_text($1::text::jsonb))",
    )
    .bind(json!(ids).to_string())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(crate) async fn reap(tx: &mut Transaction<'_, Postgres>) -> Result<(), Error> {
    // An expired lease alone is not evidence that the upstream request has stopped.
    // Do not wait on reservations locked by a live finalizer or renewer.
    query(
        "WITH candidates AS (
           SELECT permit.call_id FROM public.llm_provider_permits permit
            JOIN public.llm_calls call ON call.id = permit.call_id
           WHERE permit.expires_at <= clock_timestamp() AND call.status <> 'running'
           ORDER BY permit.expires_at, permit.call_id LIMIT 100
           FOR UPDATE OF permit SKIP LOCKED
         ), released AS (
           DELETE FROM public.llm_provider_permits permit USING candidates
            WHERE permit.call_id = candidates.call_id RETURNING permit.provider_id
         )
         SELECT pg_notify('llm_provider_capacity', providers.provider_id::text)
           FROM (SELECT DISTINCT provider_id FROM released) providers",
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}
