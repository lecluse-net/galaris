use sqlx::{
    Connection, PgConnection, PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};

use crate::core::settings::DatabaseSettings;

pub fn pool(settings: &DatabaseSettings) -> PgPool {
    let options = PgConnectOptions::new_without_pgpass()
        .host(&settings.host)
        .port(settings.port)
        .database(&settings.name)
        .username(&settings.user)
        .password(&settings.password)
        .application_name("galaris-backend-rust")
        .options([
            (
                "statement_timeout",
                settings.statement_timeout_ms.to_string(),
            ),
            ("lock_timeout", settings.lock_timeout_ms.to_string()),
        ]);

    PgPoolOptions::new()
        .max_connections(settings.max_connections)
        .acquire_timeout(settings.acquire_timeout)
        .max_lifetime(settings.recycle)
        .test_before_acquire(settings.pre_ping)
        .after_release(|connection, _| Box::pin(session_is_idle(connection)))
        .connect_lazy_with(options)
}

// A cancelled BEGIN can reach PostgreSQL before SQLx records the transaction
// depth. Its normal ping also accepts ReadyForQuery in a failed transaction.
// Use a query that never starts an explicit transaction and let begin_with
// check the server's final status. Only a successful query ending outside a
// transaction produces BeginFailed. Never commit or reuse an ambiguous session.
async fn session_is_idle(connection: &mut PgConnection) -> Result<bool, sqlx::Error> {
    match connection.begin_with("SELECT 1").await {
        Err(sqlx::Error::BeginFailed) => Ok(true),
        Ok(_) | Err(sqlx::Error::InvalidSavePointStatement) => {
            tracing::warn!("Discarding a database session with an unfinished transaction");
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

pub(in crate::core::dbadmin) async fn with_local_role<T>(
    connection: &mut PgConnection,
    role: Option<&str>,
    operation: impl AsyncFnOnce(&mut PgConnection) -> Result<T, sqlx::Error>,
) -> Result<T, sqlx::Error> {
    let Some(role) = role else {
        return operation(connection).await;
    };
    let original: String = sqlx::query_scalar("SELECT current_setting('role')")
        .fetch_one(&mut *connection)
        .await?;
    let set_role = "SELECT pg_catalog.set_config('role', $1, true)";
    sqlx::query(set_role).bind(role).execute(&mut *connection).await?;
    // On error the caller rolls back the transaction or savepoint, which also
    // restores its role even when the failed statement aborted the transaction.
    let value = operation(connection).await?;
    sqlx::query(set_role).bind(original).execute(connection).await?;
    Ok(value)
}

#[cfg(test)]
#[path = "../../tests/driver/postgresql/connection/mod.rs"]
mod tests;
