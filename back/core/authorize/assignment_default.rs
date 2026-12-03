//! Write a preference for a role already assigned to the account.

use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use serde::Serialize;

use crate::assignment_storage::lock_assignment_accounts;

pub struct Target {
    id: i32,
    owner: i32,
}

impl Target {
    pub fn owner(&self) -> i32 {
        self.owner
    }
}

#[derive(Serialize)]
pub struct DefaultAssignment {
    id: i32,
    user_id: i32,
    role_id: i32,
    is_default: bool,
}

pub async fn find_target(
    tx: &mut Transaction<'_, Postgres>,
    id: i32,
) -> Result<Option<Target>, Error> {
    let owner = query_scalar::<_, i32>(
        "SELECT user_id FROM public.assignments WHERE id=$1 AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(owner.map(|owner| Target { id, owner }))
}

/// Begin in READ COMMITTED. Lock accounts before a writer holds its credential
/// or assignment rows. An own-account change must not upgrade a shared user
/// lock after another callback has taken the same shared lock.
pub async fn lock_accounts(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    target: &Target,
) -> Result<bool, Error> {
    lock_assignment_accounts(tx, actor, target.owner).await
}

/// Lock the live assignments in stable order. A removal already committed
/// when the account became available leaves no writable target.
pub async fn lock_assignments(
    tx: &mut Transaction<'_, Postgres>,
    target: &Target,
) -> Result<bool, Error> {
    let assignments = query_scalar::<_, i32>(
        "SELECT id FROM public.assignments WHERE user_id=$1 AND deleted_at IS NULL ORDER BY id FOR UPDATE",
    )
    .bind(target.owner)
    .fetch_all(&mut **tx)
    .await?;
    Ok(assignments.contains(&target.id))
}

/// Called only after locking the account, its assignments and the actor's
/// current authority. No role, credential or refresh family is changed.
pub async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    target: &Target,
    actor: i32,
) -> Result<DefaultAssignment, Error> {
    query(
        "UPDATE public.assignments SET is_default=(id=$2), updated_at=now(), updated_by=$3
         WHERE user_id=$1 AND deleted_at IS NULL
           AND (is_default IS DISTINCT FROM (id=$2) OR updated_by IS DISTINCT FROM $3)",
    )
    .bind(target.owner)
    .bind(target.id)
    .bind(actor)
    .execute(&mut **tx)
    .await?;
    let row = query(
        "SELECT id, user_id, role_id, is_default FROM public.assignments
         WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL",
    )
    .bind(target.id)
    .bind(target.owner)
    .fetch_one(&mut **tx)
    .await?;
    Ok(DefaultAssignment {
        id: row.try_get("id")?,
        user_id: row.try_get("user_id")?,
        role_id: row.try_get("role_id")?,
        is_default: row.try_get("is_default")?,
    })
}
