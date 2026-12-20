//! Installation-assistant composition for DbAdmin and committed account changes.

use axum::Extension;
use sqlx::{PgConnection, PgPool};

use crate::{
    app::{agent::defaults, document, services, skill},
    core::{
        dbadmin::{self, DbAdminError, module_actions::ModuleReconciler},
        user::UserAccessObserver,
    },
};

const EFFECTS: defaults::Effects = defaults::Effects {
    administrative_services: |db, agent| {
        Box::pin(services::grant_installation_assistant_connections(
            db, agent,
        ))
    },
    initial_skills: |db, agent| Box::pin(skill::initialize_galaris_agent_skills(db, agent)),
    document: document::initialize_agent_document_access,
};

pub(crate) const RECONCILER: ModuleReconciler = ModuleReconciler {
    key: "app.agent.initial_galaris",
    depends_on: &["app.llm", "app.services", "app.skill", "core.authorize"],
    required: true,
    apply: |db| Box::pin(async move { propose(db).await.map(|_| ()) }),
};

pub(crate) const OBSERVER: Extension<UserAccessObserver> =
    Extension(UserAccessObserver(|pool, _| {
        Box::pin(async move { after_account_commit(&pool).await.map_err(Into::into) })
    }));

async fn propose(db: &mut PgConnection) -> Result<bool, DbAdminError> {
    if defaults::marker(db, false).await?.is_none()
        && services::installation_assistant_ready(db).await?
    {
        return Ok(matches!(defaults::reconcile_in_connection(db, EFFECTS).await?, defaults::Outcome::Proposed(_)));
    }
    Ok(false)
}

async fn after_account_commit(pool: &PgPool) -> Result<(), DbAdminError> {
    if defaults::already_proposed(pool).await? {
        return Ok(());
    }
    // Acquire the catalogue fence first. DbAdmin itself already holds it,
    // so neither entry point can hold agent locks while waiting for the other.
    let mut tx = pool.begin().await?;
    dbadmin::lock_catalogue_for_account_observer(&mut tx).await?;
    if propose(&mut tx).await? {
        crate::core::store::commit(tx, pool, &["params", "agents", "connections", "connection_params", "skills"]).await?;
    } else {
        tx.commit().await?;
    }
    Ok(())
}
