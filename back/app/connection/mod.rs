use crate::{
    core::{dbadmin::schema_projection::SchemaProjection, store::Store},
    modules::Module,
};

mod account_params;
pub(crate) use account_params::{lock_management_account, lock_param};
mod administration;
mod authorization;
mod availability;
pub(crate) use availability::AVAILABILITY_CHANGED;
pub(crate) mod diagnostics;
mod refresh;
pub(crate) mod resources;
pub(crate) use refresh::CatalogueRefresh;
pub(crate) mod agent_change;
pub(crate) mod calendar_oauth;
pub(crate) mod capabilities;
mod initial_grants;
pub(crate) use initial_grants::grant_initial_connection;
pub(crate) mod delegated_catalogue;
pub(crate) mod management_read;
mod management_write;
pub(crate) use management_read::messenger_agent_senders;
mod metadata;
pub(crate) use metadata::metadata_routes;
pub(crate) mod mcp_oauth;
pub(crate) mod messenger_account;
mod models;
mod oauth;
pub(crate) mod parameters;
mod policy_router;
mod privileges;
pub(crate) mod runtime;
mod singleton_migration;

/// Bind a live agent operation, or retain an old journal entry's original
/// account. The caller has already locked the agent for historical reads.
pub(crate) async fn lock_agent_link(
    db: &mut sqlx::PgConnection,
    connection: i32,
    agent: i32,
    active: bool,
) -> Result<bool, sqlx::Error> {
    let statement = if active {
        "SELECT c.id FROM public.connections c JOIN public.agents a ON c.agent_id=a.id
         WHERE c.id=$1 AND c.agent_id=$2 AND a.deleted_at IS NULL AND c.active FOR SHARE OF c,a"
    } else {
        "SELECT id FROM public.connections WHERE id=$1 AND agent_id=$2 FOR SHARE"
    };
    Ok(sqlx::query(statement)
        .bind(connection)
        .bind(agent)
        .fetch_optional(db)
        .await?
        .is_some())
}

/// Called while the Service definition is locked, in the same transaction.
pub(crate) async fn retire_service_auth(
    db: &mut sqlx::PgConnection,
    service: i32,
    names: &[String],
    key: Option<&crate::core::crypto::Encryption>,
) -> Result<(), sqlx::Error> {
    authorization::revoke(db, authorization::Revocation::ServiceMcp(service), key).await?;
    if !names.is_empty() {
        sqlx::query(
            "DELETE FROM public.connection_params p USING public.connections c
             WHERE p.connection_id=c.id AND c.service_id=$1 AND p.param_name=ANY($2)",
        )
        .bind(service)
        .bind(names)
        .execute(db)
        .await?;
    }
    Ok(())
}

/// The built-in personal Calendar and Contact accounts are singletons.
/// Keep the row stable through the caller's transaction. Only a missing or
/// inactive account reaches the upsert, including a concurrent first open.
/// The flag tells the caller whether to publish a change on commit.
pub(crate) async fn ensure_personal(
    db: &mut sqlx::PgConnection,
    user: i32,
    service_code: &str,
) -> Result<(i32, bool), sqlx::Error> {
    if !matches!(service_code, "calendar" | "contact") {
        return Err(sqlx::Error::RowNotFound);
    }
    if let Some(id) = sqlx::query_scalar(
        "SELECT c.id FROM public.connections c JOIN public.services s ON s.id=c.service_id
         WHERE c.user_id=$1 AND c.singleton_key=0 AND c.active
           AND s.code=$2 AND NOT s.can_disable FOR UPDATE OF c",
    )
    .bind(user)
    .bind(service_code)
    .fetch_optional(&mut *db)
    .await?
    {
        return Ok((id, false));
    }
    let id = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,user_id,active,singleton_key)
         SELECT id,$1,true,0 FROM public.services WHERE code=$2 AND NOT can_disable
         ON CONFLICT(service_id,user_id,singleton_key) DO UPDATE SET active=
            CASE WHEN connections.active THEN true ELSE
              (SELECT true FROM pg_catalog.pg_notify($3, json_build_array(connections.id,true)::text))
            END RETURNING id",
    )
    .bind(user)
    .bind(service_code)
    .bind(AVAILABILITY_CHANGED)
    .fetch_one(db)
    .await?;
    Ok((id, true))
}

/// Only a configured Service's availability is shared. Keys are built-in
/// codes, not user input. Neither an identity nor an access decision is kept.
static AVAILABILITY: Store<&'static str, bool> = Store::new(
    &["services", "connections"],
    32,
    128,
    |key, value| {
        std::mem::size_of_val(key)
            .saturating_add(std::mem::size_of_val(value))
            .saturating_add(key.len())
    },
);

pub(crate) async fn has_any_active_tool_connection(
    pool: &sqlx::PgPool,
    code: &'static str,
) -> Result<bool, sqlx::Error> {
    let available = AVAILABILITY
        .get_optional(pool, code, || {
            sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM public.connections c WHERE c.service_id=s.id AND c.active)
                 FROM public.services s WHERE s.code=$1",
            )
            .bind(code)
            .fetch_optional(pool)
        })
        .await?;
    Ok(available.is_some_and(|active| *active))
}

#[cfg(test)]
pub(crate) fn test_routes(app_host: String) -> axum::Router<crate::core::http::AppState> {
    routes().merge(metadata_routes(app_host))
}

pub(crate) fn routes() -> axum::Router<crate::core::http::AppState> {
    #[cfg(test)]
    crate::bind_administration();
    administration::routes()
        .merge(resources::routes())
        .merge(diagnostics::routes())
        .merge(refresh::routes())
        .merge(oauth::routes())
        .merge(policy_router::routes())
}
pub(crate) use administration::{
    ConsoleProvision, InitialConsole, clear_legacy_console_editor, edit_console, managed_console,
    provision_console, reserve_initial_console, store_console_private_key,
};

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    actions: &[&singleton_migration::MIGRATE_SINGLETON_UNIQUENESS],
    schema_projections: &[(
        singleton_migration::MIGRATE_SINGLETON_UNIQUENESS.key,
        SchemaProjection::RetireUnique(singleton_migration::LEGACY_UNIQUE),
    )],
    ..Module::new("app.connection")
};

pub(crate) fn subscribe_to_accounts_and_agents() {
    use crate::app::agent::lifecycle::{INVALIDATING, INVALIDATIONS};
    use crate::core::user::lifecycle;
    use crate::core::store::Invalidation;
    static SUBSCRIBED: std::sync::Once = std::sync::Once::new();
    SUBSCRIBED.call_once(|| {
        let contribute = |changes: &std::cell::RefCell<Vec<Invalidation>>| {
            changes.borrow_mut().push(Invalidation::listeners(&["connections", "connection_params"]));
        };
        let _ = INVALIDATIONS.on(INVALIDATING, contribute);
        let _ = lifecycle::INVALIDATIONS.on(lifecycle::ACCOUNT_INVALIDATING, contribute);
    });
}

pub(crate) const TOOL_INVENTORY: &str = include_str!("tools.json");
