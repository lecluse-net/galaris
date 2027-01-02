//! Live permissions supplied by server composition on the caller's transaction.
use crate::{app::inference::contracts::InferenceError, core::events::Reply};
use sqlx::{Postgres, Transaction};
use std::sync::OnceLock;
use crate::app::tools::Tool;

type Tx<'a> = Transaction<'a, Postgres>;
type Grant<'a, T> = Reply<'a, Result<T, InferenceError>>;

pub(crate) struct Access {
    pub owners: for<'a> fn(&'a mut Tx<'_>, i32) -> Grant<'a, Option<Vec<i32>>>,
    pub scope: for<'a> fn(&'a mut Tx<'_>, i32) -> Grant<'a, Option<String>>,
    pub read: for<'a> fn(&'a mut Tx<'_>, i32, &'static Tool) -> Grant<'a, (i32, (i32, i32))>,
    pub documentation: for<'a> fn(&'a mut Tx<'_>, i32) -> Grant<'a, ()>,
    pub source: for<'a> fn(&'a mut Tx<'_>, i32) -> Grant<'a, ()>,
}

pub(crate) static ACCESS: OnceLock<Access> = OnceLock::new();

pub(super) fn access() -> &'static Access {
    #[cfg(test)]
    crate::modules::bind_tool_access();
    ACCESS.get().expect("skill access bound at startup")
}

/// Skills delegates management through a single active account. Keep the
/// live agent, Service and matching accounts locked for the whole operation.
pub(crate) async fn lock_skill_account(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<Option<i32>, sqlx::Error> {
    let accounts: Vec<i32> = sqlx::query_scalar(
        "SELECT c.id FROM public.agents a
         JOIN public.connections c ON c.agent_id=a.id AND c.active
         JOIN public.services s ON s.id=c.service_id AND s.code='skills'
         WHERE a.id=$1 AND a.deleted_at IS NULL
         ORDER BY c.id LIMIT 2 FOR SHARE OF a,c,s",
    )
    .bind(agent)
    .fetch_all(&mut **db)
    .await?;
    Ok(match accounts.as_slice() {
        [id] => Some(*id),
        _ => None,
    })
}
