//! Coordinate Console runtime changes with Code browser leases.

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

pub(crate) struct EditorSessions;

#[async_trait::async_trait]
impl crate::app::console::ReleaseSessions for EditorSessions {
    async fn lock(&self, tx: &mut Transaction<'_, Postgres>, connection: i32) -> Result<(), sqlx::Error> {
        lock_editor_runtime(tx, connection).await
    }

    async fn invalidate(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        connection: i32,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE public.code_sessions AS s SET state='closed', cookie_digest=NULL, ticket_digest=NULL
                     FROM public.code_workspaces AS w WHERE s.workspace_id=w.id AND w.connection_id=$1
                     AND s.state IN ('opening', 'ready', 'closing', 'failed')")
            .bind(connection).execute(&mut **tx).await?;
        Ok(())
    }
}
