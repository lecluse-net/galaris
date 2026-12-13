//! Order the historical Service transfers before provisioning the shared catalogue.

use sqlx::PgConnection;

use crate::core::dbadmin::DbAdminError;

use super::{
    assistant_installation, builtin_console, legacy_service_administration, legacy_service_families,
    legacy_service_names, legacy_work_policies, mandatory, service_catalogue,
};

const BEFORE_CHAT: &[&str] = &[
    "agent_admin", "galaris_admin", "goal_management", "platform_admin",
    "process_admin", "service_admin", "tool_admin",
];

pub(crate) async fn administration_transferred(db: &mut PgConnection) -> Result<bool, DbAdminError> {
    sqlx::query("SET LOCAL row_security=off").execute(&mut *db).await?;
    Ok(sqlx::query_scalar("SELECT NOT EXISTS(SELECT FROM public.services WHERE code=ANY($1))")
        .bind(BEFORE_CHAT)
        .fetch_one(db)
        .await?)
}

pub(crate) async fn prepare_administration(db: &mut PgConnection) -> Result<(), DbAdminError> {
    if administration_transferred(db).await? {
        return Ok(());
    }
    // Retain existing IDs before the canonical catalogue inserts destinations.
    sqlx::query("LOCK TABLE public.services IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *db)
        .await?;
    legacy_service_names::synchronize(db).await?;
    assistant_installation::seed_missing_optional_services(db, Some(&["service"])).await?;
    legacy_service_administration::synchronize(db).await
}

pub(super) async fn synchronize_catalogue(db: &mut PgConnection) -> Result<(), DbAdminError> {
    sqlx::query("SET LOCAL row_security=off").execute(&mut *db).await?;
    builtin_console::synchronize(db).await?;
    // Calendar, Conversation, Voice and Skills use their existing native
    // actions. Only seed destinations once in-place renames have run.
    mandatory::synchronize(db).await?;
    service_catalogue::synchronize_definition(db).await?;
    assistant_installation::seed_missing_optional_services(db, None).await?;
    legacy_service_names::move_galaris_policies(db).await?;
    legacy_service_names::synchronize(db).await?;
    legacy_work_policies::synchronize(db).await?;
    legacy_service_administration::synchronize(db).await?;
    legacy_service_families::synchronize(db).await?;
    assistant_installation::verify_legacy_services_retired(db).await
}
