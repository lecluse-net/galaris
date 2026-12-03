//! The current account's public profile and opaque avatar projection.

use galaris_database::{Error, PgConnection, PgRow, Postgres, Row, Transaction, query, query_scalar};
use serde::Serialize;

use crate::{
    refresh_storage::revoke_all_locked,
    registration::{PasswordProblem, hash_password, validate_password},
};

pub(crate) const PUBLIC_FIELDS: &str = "id, email, display_name, language, is_active, invitation_pending,
    document_open_mode, document_library_mode, avatar_key::text AS avatar_key, avatar_mime_type,
    to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS created_at";

#[derive(Serialize)]
pub struct UserProfile {
    pub id: i32,
    pub email: String,
    pub display_name: Option<String>,
    pub language: Option<String>,
    pub is_active: bool,
    pub invitation_pending: bool,
    pub avatar_url: Option<String>,
    pub document_open_mode: String,
    pub document_library_mode: String,
    pub created_at: String,
}

impl UserProfile {
    pub(crate) fn from_row(row: PgRow) -> Result<Self, Error> {
        let avatar_key: Option<&str> = row.try_get("avatar_key")?;
        let avatar_type: Option<&str> = row.try_get("avatar_mime_type")?;
        let created_at: String = row.try_get("created_at")?;
        let created_at = created_at.strip_suffix(".000000Z")
            .map(|seconds| format!("{seconds}Z"))
            .unwrap_or(created_at);
        Ok(Self {
            id: row.try_get("id")?,
            email: row.try_get("email")?,
            display_name: row.try_get("display_name")?,
            language: row.try_get("language")?,
            is_active: row.try_get("is_active")?,
            invitation_pending: row.try_get("invitation_pending")?,
            avatar_url: avatar_key.zip(avatar_type).map(|(key, _)| format!("/api/auth/avatars/{key}")),
            document_open_mode: row.try_get("document_open_mode")?,
            document_library_mode: row.try_get("document_library_mode")?,
            created_at,
        })
    }
}

/// Use the authenticated account ID on the same connection/snapshot as the
/// authorization decision. No credential, avatar bytes or role claims are selected.
pub async fn current(connection: &mut PgConnection, user_id: i32) -> Result<UserProfile, Error> {
    let statement = format!("SELECT {PUBLIC_FIELDS} FROM public.users WHERE id = $1 AND is_active");
    let row = query(&statement)
        .bind(user_id)
        .fetch_one(connection)
        .await?;
    UserProfile::from_row(row)
}

/// The legacy self-profile patch treats an omitted or null value as leave
/// unchanged. Empty display names are distinct from an absent change.
pub struct ProfilePatch {
    pub display_name: Option<String>,
    pub language: Option<String>,
    pub document_open_mode: Option<String>,
    pub document_library_mode: Option<String>,
}

/// Opaque password hash prepared outside the account lock.
pub struct PreparedPassword(String);

impl PreparedPassword {
    pub(super) fn as_str(&self) -> &str {
        &self.0
    }
}

pub enum PreparePasswordError {
    Invalid(PasswordProblem),
    Worker,
}

pub async fn prepare_password(password: String) -> Result<PreparedPassword, PreparePasswordError> {
    validate_password(&password).map_err(PreparePasswordError::Invalid)?;
    hash_password(password).await.map(PreparedPassword).map_err(|_| PreparePasswordError::Worker)
}

pub enum ProfileWriteError {
    PendingInvitation,
    Database(Error),
}

impl From<Error> for ProfileWriteError {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

/// Acquire the owner lock before checking the live bearer. This is the same
/// first lock taken by logout, changes to credentials and account activation.
pub async fn lock_current(
    tx: &mut Transaction<'_, Postgres>,
    user_id: i32,
) -> Result<bool, Error> {
    let active: Option<i32> = query_scalar(
        "SELECT id FROM public.users WHERE id=$1 AND is_active FOR UPDATE",
    )
    .bind(user_id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(active.is_some())
}

/// The caller holds the account lock and has revalidated the browser
/// credential. A password rotation and all browser revocations are in the
/// same commit as the public profile fields.
pub async fn update_locked(
    tx: &mut Transaction<'_, Postgres>,
    user_id: i32,
    changes: &ProfilePatch,
    password: Option<&PreparedPassword>,
) -> Result<UserProfile, ProfileWriteError> {
    if password.is_none()
        && changes.display_name.is_none()
        && changes.language.is_none()
        && changes.document_open_mode.is_none()
        && changes.document_library_mode.is_none()
    {
        return Ok(current(tx, user_id).await?);
    }
    let credential_change = if password.is_some() {
        let pending: bool = query_scalar(
            "SELECT invitation_pending FROM public.users WHERE id=$1 AND is_active",
        )
        .bind(user_id)
        .fetch_one(&mut **tx)
        .await?;
        if pending {
            return Err(ProfileWriteError::PendingInvitation);
        }
        ", hashed_password=$6, auth_version=auth_version+1"
    } else {
        ""
    };
    let statement = format!(
        "UPDATE public.users SET display_name=coalesce($2,display_name),
             language=coalesce($3,language), document_open_mode=coalesce($4,document_open_mode),
             document_library_mode=coalesce($5,document_library_mode){credential_change}
         WHERE id=$1 AND is_active RETURNING {PUBLIC_FIELDS}"
    );
    let mut write = query(&statement)
        .bind(user_id)
        .bind(changes.display_name.as_deref())
        .bind(changes.language.as_deref())
        .bind(changes.document_open_mode.as_deref())
        .bind(changes.document_library_mode.as_deref());
    if let Some(password) = password {
        write = write.bind(&password.0);
    }
    let row = write.fetch_one(&mut **tx).await?;
    if password.is_some() {
        revoke_all_locked(tx, user_id).await?;
    }
    Ok(UserProfile::from_row(row)?)
}

pub struct AvatarKey<'a>(&'a str);

impl<'a> AvatarKey<'a> {
    /// Validate the accepted UUID representations before passing the key to PostgreSQL.
    pub fn parse(raw: &'a str) -> Option<Self> {
        let value = raw.strip_prefix("urn:uuid:").or_else(|| raw.strip_prefix('{')?.strip_suffix('}')).unwrap_or(raw);
        match value.len() {
            32 if value.bytes().all(|byte| byte.is_ascii_hexdigit()) => Some(Self(value)),
            36 if value.bytes().enumerate().all(|(index, byte)| {
                if matches!(index, 8 | 13 | 18 | 23) { byte == b'-' } else { byte.is_ascii_hexdigit() }
            }) => Some(Self(value)),
            _ => None,
        }
    }
}

pub struct Avatar {
    pub content: Vec<u8>,
    pub media_type: String,
}

/// The immutable opaque key addresses only the current avatar, like the
/// public avatar URL used by image elements. It does not expose a user lookup.
pub async fn avatar(connection: &mut PgConnection, key: AvatarKey<'_>) -> Result<Option<Avatar>, Error> {
    let row = query(
        "SELECT avatar, avatar_mime_type FROM public.users
         WHERE avatar_key = $1::text::uuid AND avatar IS NOT NULL AND avatar_mime_type IS NOT NULL",
    )
    .bind(key.0)
    .fetch_optional(connection)
    .await?;
    row.map(|row| Ok(Avatar { content: row.try_get("avatar")?, media_type: row.try_get("avatar_mime_type")? })).transpose()
}
