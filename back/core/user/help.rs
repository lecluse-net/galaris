//! Account-scoped acknowledgements of contextual help.

use galaris_database::{Error, PgConnection, Postgres, Transaction, query, query_scalar};

pub struct HelpKey(String);

pub enum InvalidHelpKey {
    TooLong,
    Pattern,
}

impl HelpKey {
    pub fn parse(raw: &str) -> Result<Self, InvalidHelpKey> {
        if raw.chars().count() > 100 {
            return Err(InvalidHelpKey::TooLong);
        }
        fn alphanumeric(byte: u8) -> bool {
            byte.is_ascii_lowercase() || byte.is_ascii_digit()
        }
        let mut bytes = raw.bytes();
        if !bytes.next().is_some_and(alphanumeric)
            || !bytes.all(|byte| alphanumeric(byte) || matches!(byte, b'.' | b'_' | b'-'))
        {
            return Err(InvalidHelpKey::Pattern);
        }
        Ok(Self(raw.to_owned()))
    }
}

pub async fn list_dismissed(
    connection: &mut PgConnection,
    user_id: i32,
) -> Result<Vec<String>, Error> {
    query_scalar(
        "SELECT help_key FROM public.user_help_dismissals WHERE user_id = $1 ORDER BY help_key",
    )
    .bind(user_id)
    .fetch_all(connection)
    .await
}

/// Allow concurrent acknowledgements while serializing with account and
/// refresh-session writers. Recheck browser authority after obtaining this lock.
pub async fn lock_owner(tx: &mut Transaction<'_, Postgres>, user_id: i32) -> Result<bool, Error> {
    let owner = query_scalar::<_, i32>("SELECT id FROM public.users WHERE id = $1 FOR SHARE")
        .bind(user_id)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(owner.is_some())
}

pub async fn dismiss(
    tx: &mut Transaction<'_, Postgres>,
    user_id: i32,
    key: HelpKey,
) -> Result<(), Error> {
    query("INSERT INTO public.user_help_dismissals (user_id, help_key) VALUES ($1, $2) ON CONFLICT (user_id, help_key) DO NOTHING")
        .bind(user_id)
        .bind(key.0)
        .execute(&mut **tx)
        .await?;
    Ok(())
}
