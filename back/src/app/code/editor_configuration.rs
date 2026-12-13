//! Coordinate Console runtime changes with Code browser leases.
//! The lock namespace is shared with the Python Code runtime during cutover.

use sqlx::{Postgres, Transaction};

pub(crate) async fn lock_editor_runtime(
    tx: &mut Transaction<'_, Postgres>,
    connection: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(8_100_000_000_i64 + i64::from(connection))
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub(crate) async fn invalidate_editor_sessions(
    tx: &mut Transaction<'_, Postgres>,
    connection: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE public.code_sessions AS s SET state='closed', cookie_digest=NULL, ticket_digest=NULL
                 FROM public.code_workspaces AS w WHERE s.workspace_id=w.id AND w.connection_id=$1
                 AND s.state IN ('opening', 'ready', 'closing', 'failed')")
        .bind(connection).execute(&mut **tx).await?;
    Ok(())
}
