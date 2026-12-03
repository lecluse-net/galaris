//! Committed administrative account changes and activation projections.

use std::{future::Future, pin::Pin};

use galaris_database::{Error, PgConnection, Postgres, Row, Transaction, query, query_scalar};
use serde_json::{Map, Value};

use crate::{
    profile::{PUBLIC_FIELDS, PreparedPassword, ProfilePatch, UserProfile},
    refresh_storage::revoke_all_locked,
    registration::TransactionFuture,
};

/// Compose the policy owner's projection in the account transaction.
pub type ActivationProjection =
    for<'a> fn(&'a mut PgConnection, i32, bool) -> TransactionFuture<'a, ()>;

/// A composed module validates and writes its section on our connection. It
/// cannot independently commit or expose its submitted values in a reply.
pub type SettingsWriteFuture<'a> =
    Pin<Box<dyn Future<Output = Result<(), SettingError>> + Send + 'a>>;
pub type SettingsWriter = for<'a> fn(
    &'a mut PgConnection,
    i32,
    &'a str,
    &'a Map<String, Value>,
) -> SettingsWriteFuture<'a>;

pub enum SettingError {
    UnknownSection,
    Invalid(&'static str),
    Localized(&'static str),
    Database(Error),
}

pub struct AccountPatch {
    pub email: Option<String>,
    pub active: Option<bool>,
    pub profile: ProfilePatch,
    pub settings: Vec<(String, Map<String, Value>)>,
}

impl AccountPatch {
    pub fn notify_access(&self) -> bool {
        self.active.is_some() || self.profile.language.is_some()
    }
}

pub enum Rejection {
    PendingInvitation,
    EmailInUse,
    Setting(SettingError),
    Database(Error),
}

impl From<Error> for Rejection {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

/// The administrator advisory lock, when needed, is already held. Sharing
/// writers always precede the account rows; account locks use ID order for
/// two overlapping updates and precede refresh-session or role-grant locks.
pub async fn lock_accounts(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    target: i32,
    activation: bool,
) -> Result<bool, Error> {
    if activation {
        query("SELECT pg_catalog.pg_advisory_xact_lock(1195656264, 0)")
            .execute(&mut **tx)
            .await?;
    }
    let rows = query_scalar::<_, i32>(
        "SELECT id FROM public.users WHERE id=$1 OR id=$2 ORDER BY id FOR NO KEY UPDATE",
    )
    .bind(actor)
    .bind(target)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows.contains(&target))
}

/// The caller has locked the accounts and actor's live authority and checked
/// that any requested removal keeps an active administrator.
pub async fn update_locked(
    tx: &mut Transaction<'_, Postgres>,
    user: i32,
    changes: &AccountPatch,
    password: Option<&PreparedPassword>,
    project: ActivationProjection,
    write_settings: SettingsWriter,
) -> Result<UserProfile, Rejection> {
    let old = query("SELECT is_active, invitation_pending FROM public.users WHERE id=$1")
        .bind(user)
        .fetch_one(&mut **tx)
        .await?;
    let previous: bool = old.try_get("is_active")?;
    let pending: bool = old.try_get("invitation_pending")?;
    if pending && (changes.active == Some(true) || password.is_some()) {
        return Err(Rejection::PendingInvitation);
    }
    let revoke = changes.active == Some(false) || password.is_some();
    let sql = format!(
        "UPDATE public.users SET
           invitation_digest=CASE WHEN $2 IS DISTINCT FROM email AND $2 IS NOT NULL
                                  THEN NULL ELSE invitation_digest END,
           invitation_expires_at=CASE WHEN $2 IS DISTINCT FROM email AND $2 IS NOT NULL
                                  THEN NULL ELSE invitation_expires_at END,
           email=coalesce($2,email), display_name=coalesce($3,display_name),
           is_active=coalesce($4,is_active), language=coalesce($5,language),
           document_open_mode=coalesce($6,document_open_mode),
           document_library_mode=coalesce($7,document_library_mode),
           hashed_password=coalesce($8,hashed_password),
           auth_version=auth_version+CASE WHEN $9 THEN 1 ELSE 0 END
         WHERE id=$1 RETURNING {PUBLIC_FIELDS}"
    );
    let row = query(&sql)
        .bind(user)
        .bind(changes.email.as_deref())
        .bind(changes.profile.display_name.as_deref())
        .bind(changes.active)
        .bind(changes.profile.language.as_deref())
        .bind(changes.profile.document_open_mode.as_deref())
        .bind(changes.profile.document_library_mode.as_deref())
        .bind(password.map(PreparedPassword::as_str))
        .bind(revoke)
        .fetch_one(&mut **tx)
        .await
        .map_err(|error| {
            if error.as_database_error().is_some_and(|db| {
                db.code().as_deref() == Some("23505") && db.constraint() == Some("ix_users_email")
            }) {
                Rejection::EmailInUse
            } else {
                Rejection::Database(error)
            }
        })?;
    let account = UserProfile::from_row(row)?;
    if account.is_active != previous {
        project(tx, user, account.is_active).await?;
    }
    for (name, values) in &changes.settings {
        write_settings(tx, user, name, values)
            .await
            .map_err(Rejection::Setting)?;
    }
    if revoke {
        revoke_all_locked(tx, user).await?;
    }
    Ok(account)
}
