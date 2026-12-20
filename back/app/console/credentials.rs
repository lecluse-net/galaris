//! Console helper authorizations. Only an operation holding the account and
//! editor runtime locks may stage, promote or remove a release.
use sqlx::{FromRow, PgConnection, Postgres, Row, Transaction};
use uuid::Uuid;

use super::native::StoredKey;

impl StoredKey {
    /// Fetch by account, including an obsolete scope. Command admission must
    /// distinguish a moved installation from an account without a helper.
    pub(super) async fn active(
        db: &mut PgConnection,
        account: i32,
    ) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as(
            "SELECT id,connection_scope,encrypted_signing_key FROM public.console_exec_credentials
             WHERE connection_id=$1 AND phase='active'",
        )
        .bind(account)
        .fetch_optional(db)
        .await
    }

    pub(super) async fn stage(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        account: i32,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO public.console_exec_credentials
                 (id,connection_id,connection_scope,phase,encrypted_signing_key)
             VALUES ($1,$2,$3,'staged',$4)",
        )
        .bind(self.id)
        .bind(account)
        .bind(&self.connection_scope)
        .bind(&self.encrypted_signing_key)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Releases {
    pub active: Option<StoredKey>,
    pub staged: Option<StoredKey>,
}

impl Releases {
    /// At most one key per phase. Never share keys across transaction phases.
    pub(super) async fn lock(
        tx: &mut Transaction<'_, Postgres>,
        account: i32,
    ) -> Result<Self, sqlx::Error> {
        let rows = sqlx::query(
            "SELECT phase,id,connection_scope,encrypted_signing_key
             FROM public.console_exec_credentials
             WHERE connection_id=$1 ORDER BY phase FOR UPDATE",
        )
        .bind(account)
        .fetch_all(&mut **tx)
        .await?;
        let mut releases = Self::default();
        for row in rows {
            let key = StoredKey::from_row(&row)?;
            match row.try_get::<&str, _>("phase")? {
                "active" => releases.active = Some(key),
                "staged" => releases.staged = Some(key),
                _ => {
                    return Err(sqlx::Error::Protocol(
                        "Invalid Console release phase".into(),
                    ));
                }
            }
        }
        Ok(releases)
    }

    pub(super) async fn activate(
        tx: &mut Transaction<'_, Postgres>,
        account: i32,
        pending: Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "DELETE FROM public.console_exec_credentials WHERE connection_id=$1 AND phase='active'",
        )
        .bind(account)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "UPDATE public.console_exec_credentials SET phase='active'
             WHERE connection_id=$1 AND id=$2 AND phase='staged' RETURNING id",
        )
        .bind(account)
        .bind(pending)
        .fetch_one(&mut **tx)
        .await?;
        Ok(())
    }

    pub(super) async fn remove(
        tx: &mut Transaction<'_, Postgres>,
        account: i32,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM public.console_exec_credentials WHERE connection_id=$1")
            .bind(account)
            .execute(&mut **tx)
            .await?;
        Ok(())
    }
}
