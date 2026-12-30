//! One immutable installation pointer, even if the assistant is later archived.

use sqlx::{PgConnection, PgPool};
#[cfg(test)]
use sqlx::{Postgres, Transaction};
use std::collections::BTreeSet;

use super::creation::{DocumentAccess, Initializer};
use crate::core::{authorize, dbadmin::DbAdminError, store, user::lock_account_sharing};

pub(super) const PARAMETER: &str = "galaris.agent_id";
const INSTALLATION_LOCK: i64 = 719_362_840_125;
const DESCRIPTION: &str = "<p>Help the user understand, configure and administer Galaris. Consult the Galaris documentation for product behavior and configuration, and use the available administration tools to carry out their requests.</p>";

/// Administrative provisioning is mandatory and is deliberately not substituted
/// with the ordinary Agent's mandatory connections. Composition must supply its
/// real owner, within this transaction, before enabling the reconciler.
#[derive(Clone, Copy)]
pub(crate) struct Effects {
    pub(crate) administrative_services: Initializer,
    pub(crate) initial_skills: DocumentAccess,
    pub(crate) document: DocumentAccess,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Outcome {
    AlreadyProposed,
    NoEligibleManager,
    NoTitle,
    Proposed(i32),
}

/// Only a positive installation marker suppresses a lifecycle reconciliation.
/// It does not identify an active agent or authorize any request.
pub(crate) async fn already_proposed(pool: &PgPool) -> Result<bool, sqlx::Error> {
    static PROPOSED: store::Store<(), ()> = store::Store::new(&["params"], 1, 1, |_, _| 1);
    let known = PROPOSED.get_optional(pool, (), || async {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.params WHERE name=$1 AND NULLIF(value,'') IS NOT NULL)",
        )
        .bind(PARAMETER)
        .fetch_one(pool)
        .await
        .map(|present| present.then_some(()))
    }).await?;
    Ok(known.is_some())
}

/// User lifecycle and DbAdmin should use this same transition. The event that
/// prompted a reconciliation is not authority to select a different manager.
#[cfg(test)]
pub(crate) async fn reconcile(pool: &PgPool, effects: Effects) -> Result<Outcome, DbAdminError> {
    let mut tx = pool.begin().await?;
    let result = reconcile_in(&mut tx, effects).await?;
    if matches!(result, Outcome::Proposed(_)) {
        store::commit(tx, pool, &["agents", "connections", "params"]).await?;
    } else {
        tx.commit().await?;
    }
    Ok(result)
}

#[cfg(test)]
pub(crate) async fn reconcile_in(
    db: &mut Transaction<'_, Postgres>,
    effects: Effects,
) -> Result<Outcome, DbAdminError> {
    reconcile_in_connection(db, effects).await
}

/// Run inside the DbAdmin or account observer transaction.
pub(crate) async fn reconcile_in_connection(
    db: &mut PgConnection,
    effects: Effects,
) -> Result<Outcome, DbAdminError> {
    if marker(&mut *db, false).await?.is_some() {
        return Ok(Outcome::AlreadyProposed);
    }

    // Keep the core administration ordering and share the installation lock
    // with the reflected backend. The precheck is only a read optimization.
    authorize::lock_administration(&mut *db).await?;
    lock_installation(&mut *db).await?;
    lock_account_sharing(&mut *db).await?;
    if marker(&mut *db, true).await?.is_some() {
        return Ok(Outcome::AlreadyProposed);
    }

    let manager: Option<i32> = sqlx::query_scalar(
        "SELECT u.id FROM public.users u
         JOIN public.assignments a ON a.user_id=u.id AND a.deleted_at IS NULL
         JOIN public.roles r ON r.id=a.role_id AND r.code='admin'
         WHERE u.is_active AND NOT u.invitation_pending
         ORDER BY u.id,a.id LIMIT 1 FOR SHARE OF u,a,r",
    )
    .fetch_optional(&mut *db)
    .await?;
    let Some(manager) = manager else {
        return Ok(Outcome::NoEligibleManager);
    };
    let title: Option<i32> =
        sqlx::query_scalar("SELECT id FROM public.titles ORDER BY id LIMIT 1 FOR SHARE")
            .fetch_optional(&mut *db)
            .await?;
    let Some(title) = title else {
        return Ok(Outcome::NoTitle);
    };

    // The automatic proposal cannot displace a human's code, including an
    // older archived agent that still occupies it. Regular edits are not seed updates.
    let used: BTreeSet<String> = sqlx::query_scalar::<_, String>(
        "SELECT code FROM public.agents WHERE code='galaris' OR code LIKE 'galaris-%'",
    )
    .fetch_all(&mut *db)
    .await?
    .into_iter()
    .collect();
    let code = free_code(&used);
    let portrait = bundled_avatar()?;
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents(user_id,title_id,code,first_name,last_name,avatar,
                                   agent_driver,job_title,job_description)
         VALUES($1,$2,$3,'Galaris','',$4,'internal','Galaris assistant',$5) RETURNING id",
    )
    .bind(manager)
    .bind(title)
    .bind(code)
    .bind(portrait)
    .bind(DESCRIPTION)
    .fetch_one(&mut *db)
    .await?;
    if !write_marker(&mut *db, agent).await? {
        return Err(DbAdminError::Message(
            "The Galaris assistant pointer changed during initialization",
        ));
    }
    (effects.administrative_services)(&mut *db, agent).await?;
    (effects.initial_skills)(&mut *db, agent).await?;
    (effects.document)(&mut *db, agent).await?;
    Ok(Outcome::Proposed(agent))
}

pub(crate) async fn marker(
    db: &mut PgConnection,
    lock: bool,
) -> Result<Option<String>, sqlx::Error> {
    let value = if lock {
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT value FROM public.params WHERE name=$1 FOR NO KEY UPDATE",
        )
        .bind(PARAMETER)
        .fetch_optional(db)
        .await?
        .flatten()
    } else {
        crate::core::params::stored_value_in(db, PARAMETER).await?
    };
    Ok(value.filter(|value| !value.is_empty()))
}

/// The immutable installation pointer may refer to an archived assistant.
/// Only the exact, still-active identity can receive new work.
pub(crate) async fn lock_assistant(db: &mut PgConnection) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT a.id FROM public.params p JOIN public.agents a ON p.value=a.id::text
         WHERE p.name=$1 AND a.deleted_at IS NULL FOR SHARE OF p,a",
    )
    .bind(PARAMETER)
    .fetch_optional(db)
    .await
}

pub(super) async fn write_marker(db: &mut PgConnection, agent: i32) -> Result<bool, sqlx::Error> {
    let changed = sqlx::query(
        "INSERT INTO public.params(name,value) VALUES($1,$2)
         ON CONFLICT(name) DO UPDATE SET value=excluded.value
         WHERE params.value IS NULL OR params.value=''",
    )
    .bind(PARAMETER)
    .bind(agent.to_string())
    .execute(db)
    .await?;
    Ok(changed.rows_affected() == 1)
}

pub(super) async fn lock_installation(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(INSTALLATION_LOCK)
        .execute(db)
        .await?;
    Ok(())
}

fn free_code(used: &BTreeSet<String>) -> String {
    if !used.contains("galaris") {
        return "galaris".into();
    }
    // At most `used.len()` of these distinct codes can already be occupied.
    (2..=used.len() + 2)
        .map(|suffix| format!("galaris-{suffix}"))
        .find(|candidate| !used.contains(candidate))
        .expect("one reserved code is free")
}

fn bundled_avatar() -> Result<Vec<u8>, DbAdminError> {
    super::avatar::normalize(include_bytes!("../../assets/agent/galaris.jpg")).ok_or(
        DbAdminError::Message("The bundled Galaris assistant portrait is invalid"),
    )
}

#[cfg(test)]
#[path = "tests/defaults/mod.rs"]
mod tests;
