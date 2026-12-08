//! Transactional port for domain-owned operations publishing through File Share.

use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

/// Hold only during lookup/publication, never across rendering or provider I/O.
/// One lock per agent also serializes insertion and retention of bounded receipts.
pub(crate) async fn lock_operation_memos(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("galaris.file-operation-memos:{agent}"))
        .execute(&mut **db)
        .await?;
    Ok(())
}

pub(crate) async fn read_operation_memo(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    key: &str,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT result FROM public.file_operation_memos
         WHERE agent_id=$1 AND key=$2 AND expires_at>CURRENT_TIMESTAMP",
    )
    .bind(agent)
    .bind(key)
    .fetch_optional(&mut **db)
    .await
}

/// Called under the agent memo lock, in the same transaction as the File Share
/// registry entry. The receipt contains metadata only, never provider/file bytes.
pub(crate) async fn store_conversion_memo(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    key: &str,
    result: Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.file_operation_memos (id,agent_id,key,result,expires_at)
         VALUES($1,$2,$3,$4,CURRENT_TIMESTAMP+interval '30 days')
         ON CONFLICT (agent_id,key) DO UPDATE
         SET result=EXCLUDED.result, expires_at=EXCLUDED.expires_at",
    )
    .bind(Uuid::new_v4())
    .bind(agent)
    .bind(key)
    .bind(result)
    .execute(&mut **db)
    .await?;
    sqlx::query(
        "DELETE FROM public.file_operation_memos WHERE agent_id=$1 AND
         (expires_at<=CURRENT_TIMESTAMP OR id IN (
            SELECT id FROM public.file_operation_memos WHERE agent_id=$1
            ORDER BY expires_at DESC,id OFFSET 200
         ))",
    )
    .bind(agent)
    .execute(&mut **db)
    .await?;
    Ok(())
}
