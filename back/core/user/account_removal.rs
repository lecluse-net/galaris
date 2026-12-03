//! Delete a User without taking ownership of any other domain's resources.

use galaris_database::{Error, Postgres, Transaction, query};

pub enum Outcome {
    Deleted,
    Missing,
    AccountInUse,
}

/// Reuse the account writer's sharing advisory lock and stable account order.
/// The caller has already taken Authorize's administrator-change lock.
pub async fn lock_accounts(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    target: i32,
) -> Result<bool, Error> {
    crate::admin_account::lock_accounts(tx, actor, target, true).await
}

/// The caller holds the account and policy locks and has checked live
/// authority and administrator preservation. PostgreSQL owns all cascade,
/// SET NULL and RESTRICT effects, including archived resource references.
pub async fn delete_locked(mut tx: Transaction<'_, Postgres>, user: i32) -> Result<Outcome, Error> {
    let result = query("DELETE FROM public.users WHERE id=$1")
        .bind(user)
        .execute(&mut *tx)
        .await;
    match result {
        // A failed statement leaves nothing committable. SQLx rolls the
        // transaction back on drop, including any attempted FK cascades.
        Err(error) => classify(error),
        Ok(deleted) if deleted.rows_affected() == 0 => Ok(Outcome::Missing),
        Ok(_) => match tx.commit().await {
            Ok(()) => Ok(Outcome::Deleted),
            Err(error) => classify(error),
        },
    }
}

fn classify(error: Error) -> Result<Outcome, Error> {
    if error
        .as_database_error()
        .is_some_and(|db| db.code().as_deref() == Some("23503"))
    {
        return Ok(Outcome::AccountInUse);
    }
    Err(error)
}
