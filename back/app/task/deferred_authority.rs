//! Verify the exact Task scope of a delayed side effect.

use galaris_database::{Error, Postgres, Row, Transaction, query};
use serde_json::Value;

pub enum Authority {
    Current,
    Suspended,
    Changed,
}

pub async fn verify(
    tx: &mut Transaction<'_, Postgres>,
    id: &str,
    agent: i32,
    snapshot: &Value,
) -> Result<Authority, Error> {
    let task = query(
        "SELECT jsonb_build_object('task_id', id::text, 'objective', objective, 'effort', effort) AS scope,
                coalesce(data->'pause_reasons', '[]'::jsonb) AS pauses,
                (status::text <> 'ERROR' AND NOT cancel_requested) AS valid
         FROM public.tasks WHERE id = $1::text::uuid AND agent_id = $2 AND deleted_at IS NULL FOR SHARE",
    ).bind(id).bind(agent).fetch_optional(&mut **tx).await?;
    let Some(task) = task else {
        return Ok(Authority::Changed);
    };
    if !task.try_get::<bool, _>("valid")? || task.try_get::<Value, _>("scope")? != *snapshot {
        return Ok(Authority::Changed);
    }
    let pauses: Value = task.try_get("pauses")?;
    Ok(
        if pauses
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item.as_str() == Some("user")))
        {
            Authority::Suspended
        } else {
            Authority::Current
        },
    )
}
