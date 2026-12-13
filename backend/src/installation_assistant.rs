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
    apply: |db| Box::pin(propose(db)),
};

pub(crate) const OBSERVER: Extension<UserAccessObserver> =
    Extension(UserAccessObserver(|pool, _| {
        Box::pin(async move { after_account_commit(&pool).await.map_err(Into::into) })
    }));

async fn propose(db: &mut PgConnection) -> Result<(), DbAdminError> {
    if defaults::marker(db, false).await?.is_none()
        && services::installation_assistant_ready(db).await?
    {
        defaults::reconcile_in_connection(db, EFFECTS).await?;
    }
    Ok(())
}

async fn after_account_commit(pool: &PgPool) -> Result<(), DbAdminError> {
    let mut tx = pool.begin().await?;
    if defaults::marker(&mut tx, false).await?.is_none() {
        // Acquire the catalogue fence first. DbAdmin itself already holds it,
        // so neither entry point can hold agent locks while waiting for the other.
        dbadmin::lock_catalogue_for_account_observer(&mut tx).await?;
        propose(&mut tx).await?;
    }
    tx.commit().await?;
    Ok(())
}
