//! Live permissions supplied by server composition on the caller's transaction.
use crate::{app::inference::contracts::InferenceError, core::events::Reply};
use sqlx::{Postgres, Transaction};
use std::sync::OnceLock;
use crate::app::{connection::delegated_catalogue::mail_addresses, tools::{State, Tool}};
use serde::Serialize;
pub(super) use super::tools::{Change, Operation};

type Tx<'a> = Transaction<'a, Postgres>;
type Grant<'a, T> = Reply<'a, Result<T, InferenceError>>;

pub(crate) struct Access {
    pub owners: for<'a> fn(&'a mut Tx<'_>, i32, &'a str) -> Grant<'a, Option<Vec<i32>>>,
    pub memory: for<'a> fn(&'a mut Tx<'_>, i32) -> Grant<'a, Option<(i32, i32)>>,
    pub sealed: fn(&str) -> bool,
    pub editable: fn(&str, bool) -> bool,
    pub authorize: for<'a> fn(&'a mut Tx<'_>, i32) -> Grant<'a, ()>,
    pub empty: fn(&Tx<'_>, i32) -> bool,
    pub remember_empty: fn(&Tx<'_>, i32),
    pub states: for<'a> fn(&'a mut Tx<'_>, &'a [(i32, i32)], &'static Tool)
        -> Grant<'a, std::collections::BTreeMap<i32, State>>,
}

pub(crate) static ACCESS: OnceLock<Access> = OnceLock::new();

pub(super) fn access() -> &'static Access {
    #[cfg(test)]
    crate::modules::bind_tool_access();
    ACCESS.get().expect("calendar access bound at startup")
}

pub(super) fn is_sealed_connection_value(value: &str) -> bool {
    (access().sealed)(value)
}

// Discovery locks the allowed accounts. Never fall back to another account.
#[derive(Serialize)]
pub(crate) struct Account {
    pub service: i32,
    pub connection: i32,
    pub code: String,
    pub email: Option<String>,
    pub native: bool,
    pub default_account: bool,
}

pub(crate) async fn accounts(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    op: Operation,
    chat: bool,
) -> Result<Vec<Account>, InferenceError> {
    let policy = access();
    (policy.authorize)(tx, agent).await?;
    if (policy.empty)(tx, agent) {
        return Err(InferenceError::Forbidden);
    }
    let rows: Vec<(i32, i32, String, bool, bool)> = sqlx::query_as(
        "SELECT s.id,c.id,s.code,s.code='calendar' AND NOT s.can_disable,
          NOT s.can_disable OR coalesce((s.conversation_tools->'native') ? $2,false)
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         WHERE c.agent_id=$1 AND c.active AND
           ((s.code='calendar' AND NOT s.can_disable) OR jsonb_typeof(s.calendar_config)='object')
         ORDER BY 4 DESC,c.id FOR SHARE OF c,s",
    )
    .bind(agent)
    .bind(op.tool().name)
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if rows.is_empty() {
        (policy.remember_empty)(tx, agent);
        return Err(InferenceError::Forbidden);
    }
    let single = rows.len() == 1;
    let native_count = rows.iter().filter(|row| row.3).count();
    let pairs = rows.iter().map(|r| (r.1, r.0)).collect::<Vec<_>>();
    let states = (policy.states)(tx, &pairs, op.tool()).await?;
    let mut allowed = vec![];
    for (service, connection, code, native, conversation) in rows {
        if chat
            && (!matches!(op, Operation::List | Operation::Events)
                || !conversation && (policy.editable)(&code, true))
        {
            continue;
        }
        if states.get(&connection) == Some(&State::Enabled) {
            allowed.push(Account {
                service,
                connection,
                code,
                email: None,
                native,
                default_account: single || native && native_count == 1,
            });
        }
    }
    if allowed.is_empty() {
        return Err(InferenceError::Forbidden);
    }
    let ids: Vec<_> = allowed.iter().map(|a| a.connection).collect();
    let mut aliases = mail_addresses(tx, &ids)
        .await
        .map_err(|_| InferenceError::Storage)?;
    for item in &mut allowed {
        item.email = aliases.remove(&item.connection);
    }
    Ok(allowed)
}
