//! Physical call accounting exposed to the Task admission transaction.

use galaris_database::{Error, Postgres, Row, Transaction, query};

pub async fn task_lineage_usage(
    tx: &mut Transaction<'_, Postgres>,
    task_ids: &[String],
) -> Result<(i64, f64), Error> {
    let row = query(
        "SELECT coalesce(sum(total_tokens), 0) AS tokens, coalesce(sum(cost), 0.0) AS cost
         FROM public.llm_calls WHERE task_id = ANY($1::text[]::uuid[])",
    )
    .bind(task_ids)
    .fetch_one(&mut **tx)
    .await?;
    Ok((
        row.try_get::<i64, _>("tokens")?.max(0),
        row.try_get::<f64, _>("cost")?.max(0.0),
    ))
}
