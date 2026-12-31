use sqlx::{PgPool, postgres::{PgConnectOptions, PgPoolOptions}};

use dbadmin::driver::postgresql::session_is_idle;
use galaris_core_settings::{self as settings, DatabaseSettings};

pub mod notice;
pub mod preflight;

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

#[cfg(test)]
#[path = "tests/connection.rs"]
mod connection_tests;
