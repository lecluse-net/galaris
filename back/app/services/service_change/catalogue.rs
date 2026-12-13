//! Freeze the effective target set for the single-use approval. Selecting a
//! service includes inactive accounts, since removing a tool affects discovery.
use super::*;

pub(super) async fn targets(
    tx: &mut Tx<'_>,
    caller: i32,
    level: &str,
    args: &Value,
) -> Result<Value, InferenceError> {
    let code = args["service_code"].as_str();
    let mut ids = args["agent_ids"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|value| {
            value
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .filter(|n| *n > 0)
                .ok_or(INVALID)
        })
        .collect::<Result<Vec<_>, _>>()?;
    ids.sort_unstable();
    ids.dedup();
    if code.is_some() != ids.is_empty()
        || code.is_some_and(|s| s.trim().is_empty() || s.chars().any(char::is_control))
    {
        return Err(INVALID);
    }
    let allowed = match level {
        "personal" => Some(vec![caller]),
        "team" => Some(active_team_agent_ids(tx, caller).await.map_err(storage)?),
        "all" => None,
        _ => return Err(DENIED),
    };
    let service = if let Some(code) = code {
        Some(
            sqlx::query_scalar::<_, i32>("SELECT id FROM public.services WHERE code=$1 FOR SHARE")
                .bind(code)
                .fetch_optional(&mut **tx)
                .await
                .map_err(storage)?
                .ok_or(DENIED)?,
        )
    } else {
        None
    };
    let selected = sqlx::query_scalar::<_, i32>(
        "SELECT a.id FROM public.agents a
         WHERE a.deleted_at IS NULL AND ($1::integer[] IS NULL OR a.id=ANY($1))
           AND (($2::integer IS NULL AND a.id=ANY($3)) OR EXISTS (
             SELECT FROM public.connections c WHERE c.agent_id=a.id AND c.service_id=$2))
         ORDER BY a.id FOR SHARE OF a",
    )
    .bind(&allowed)
    .bind(service)
    .bind(&ids)
    .fetch_all(&mut **tx)
    .await
    .map_err(storage)?;
    if service.is_none() && selected != ids {
        return Err(DENIED);
    }
    Ok(json!({"eligible":true,"service":service,"agents":selected}))
}
