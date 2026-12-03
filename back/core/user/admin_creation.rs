//! Administrative account creation within an authorized write transaction.

use std::{future::Future, pin::Pin};

use galaris_database::{Error, Postgres, Settings, Transaction, query};
use serde_json::{Map, Value};

use crate::{
    admin_account::{SettingError, SettingsWriter},
    profile::{PUBLIC_FIELDS, PreparedPassword, UserProfile},
    registration::RegistrationProjection,
};

type AuthorizationFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Authorize owns the initial role planner and assignment rows.
pub type InitialRoles = for<'a, 'db> fn(
    &'a mut Transaction<'db, Postgres>,
    i32,
    i32,
    &'a [i64],
    Option<i64>,
) -> AuthorizationFuture<'a, Result<bool, Error>>;

/// Team owns membership, manager selection, and the permission projections.
pub type InitialTeams = for<'a, 'db> fn(
    &'a mut Transaction<'db, Postgres>,
    &'a Settings,
    i32,
    i32,
    &'a [i64],
    &'a [i64],
) -> AuthorizationFuture<'a, Result<(), TeamError>>;

pub enum TeamError {
    Missing,
    InvalidManager,
    Database(Error),
}

pub struct Create {
    pub email: String,
    pub display_name: Option<String>,
    pub language: Option<String>,
    pub active: bool,
    pub roles: Vec<i64>,
    pub default_role: Option<i64>,
    pub teams: Vec<i64>,
    pub managed_teams: Vec<i64>,
    pub settings: Vec<(String, Map<String, Value>)>,
}

pub struct Operations {
    pub roles: InitialRoles,
    pub teams: InitialTeams,
    pub project_activation: RegistrationProjection,
    pub write_settings: SettingsWriter,
}

pub enum Rejection {
    EmailRegistered,
    MissingRole,
    Team(TeamError),
    Setting(SettingError),
    Database(Error),
}

impl From<Error> for Rejection {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

/// Follow the same resource-sharing lock order as account activation and Team:
/// administrator-change advisory lock, resource-sharing lock, account rows,
/// bound credential, effective grants, and only then new resources.
pub async fn lock_sharing(tx: &mut Transaction<'_, Postgres>, draft: &Create) -> Result<(), Error> {
    if draft.active || !draft.teams.is_empty() {
        query("SELECT pg_catalog.pg_advisory_xact_lock(1195656264, 0)")
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

/// The caller holds all required authority through commit. Any rejection
/// must roll back the entire account, projections, and assignments.
pub async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    actor: i32,
    draft: &Create,
    password: &PreparedPassword,
    operations: &Operations,
) -> Result<UserProfile, Rejection> {
    let sql = format!(
        "INSERT INTO public.users (email, display_name, language, hashed_password, is_active)
         VALUES ($1, $2, $3, $4, $5) ON CONFLICT (email) DO NOTHING RETURNING {PUBLIC_FIELDS}"
    );
    let user = query(&sql)
        .bind(&draft.email)
        .bind(&draft.display_name)
        .bind(&draft.language)
        .bind(password.as_str())
        .bind(draft.active)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Rejection::EmailRegistered)
        .and_then(|row| UserProfile::from_row(row).map_err(Rejection::Database))?;
    if draft.active {
        (operations.project_activation)(tx, user.id).await?;
    }
    if !draft.roles.is_empty()
        && !(operations.roles)(tx, actor, user.id, &draft.roles, draft.default_role).await?
    {
        return Err(Rejection::MissingRole);
    }
    if !draft.teams.is_empty() {
        (operations.teams)(
            tx,
            database,
            actor,
            user.id,
            &draft.teams,
            &draft.managed_teams,
        )
        .await
        .map_err(Rejection::Team)?;
    }
    for (name, value) in &draft.settings {
        (operations.write_settings)(tx, user.id, name, value)
            .await
            .map_err(Rejection::Setting)?;
    }
    Ok(user)
}
