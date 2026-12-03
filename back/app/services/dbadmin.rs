//! Preserve still-open service authorizations across the historic deadline cutover.

use galaris_database::{Connection, Settings, query};
use galaris_dbadmin::native_action::Catalogue;

pub use crate::builtin_dbadmin::{register_builtin_datasets, seed_new_agent_connections};
pub fn register_actions(catalogue: &mut Catalogue) -> Result<(), String> {
    crate::naming_migration::register(catalogue)?;
    crate::capability_dbadmin::register(catalogue)?;
    crate::protocol_dbadmin::register(catalogue)
}

pub fn register_reconcilers(catalogue: &mut galaris_dbadmin::native_data::Catalogue) -> Result<(), String> {
    catalogue.register_reconciler(
        "app.services", OPEN_AUTHORIZATIONS, &[], true,
        async |ctx| retain_open_authorizations(ctx.database).await,
    )?;
    crate::standard_dbadmin::register(catalogue)?;
    crate::policy_transfer_dbadmin::register(catalogue)?;
    crate::media_retirement_dbadmin::register(catalogue)?;
    crate::builtin_retirement_dbadmin::register(catalogue)?;
    crate::conversation_merge_dbadmin::register(catalogue)?;
    crate::tool_rename_dbadmin::register(catalogue)
}

pub const OPEN_AUTHORIZATIONS: &str = "app.services.keep_open_action_authorizations";

pub async fn retain_open_authorizations(database: &Settings) -> Result<(), String> {
    let diagnostic = |stage, error| format!("{stage}: {}", database.diagnostic(&error));
    let mut connection = database.connect_for_write("galaris-dbadmin").await?;
    let mut tx = connection.begin().await.map_err(|error| diagnostic("begin authorization reconciliation", error))?;
    // Keep the request, its open Chat choice and its still-active task authority
    // in the same transaction. An expired or terminal request is never reopened.
    let result = query(
        "WITH eligible AS MATERIALIZED (
            SELECT id, interaction_id, runtime_grant_id
            FROM public.service_action_authorizations
            WHERE status IN ('pending', 'approved') AND expires_at > now()
            ORDER BY id FOR UPDATE
         ), choices AS (
            UPDATE public.messenger_interactions AS choice SET expires_at = NULL
            FROM eligible
            WHERE choice.id = eligible.interaction_id
              AND choice.kind = 'tool_action_authorization'
              AND choice.status IN ('PENDING', 'PROCESSING')
              AND choice.expires_at > now()
         ), grants AS (
            UPDATE public.runtime_run_grants AS run_grant SET expires_at = NULL
            FROM eligible
            WHERE run_grant.id = eligible.runtime_grant_id
              AND run_grant.active
              AND run_grant.context_key LIKE 'task:%'
              AND run_grant.expires_at > now()
         )
         UPDATE public.service_action_authorizations AS approval SET expires_at = NULL
         FROM eligible WHERE approval.id = eligible.id",
    ).execute(&mut *tx).await;
    match result {
        Ok(_) => tx.commit().await.map_err(|error| diagnostic("commit authorization reconciliation", error)),
        Err(error) => {
            let primary = diagnostic("retain open service authorizations", error);
            match tx.rollback().await {
                Ok(()) => Err(primary),
                Err(error) => Err(format!("{primary}\n{}", diagnostic("rollback authorization reconciliation", error))),
            }
        }
    }
}
