//! Discovery locks the allowed accounts. Never resolve a denied account by
//! falling back to the built-in Calendar or to an account at another Service.
use super::*;
use crate::app::connection::delegated_catalogue::mail_addresses;
use serde::Serialize;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Operation {
    List,
    Events,
    Availability,
    Slots,
    Detail,
    Actions,
    Create,
    Update,
    Delete,
    Action,
}

impl Operation {
    pub(crate) const ALL: [Self; 10] = [
        Self::List,
        Self::Events,
        Self::Availability,
        Self::Slots,
        Self::Detail,
        Self::Actions,
        Self::Create,
        Self::Update,
        Self::Delete,
        Self::Action,
    ];
    pub(crate) fn change(self) -> Option<Change> {
        match self {
            Self::Update => Some(Change::Update),
            Self::Delete => Some(Change::Delete),
            Self::Action => Some(Change::Action),
            _ => None,
        }
    }
    pub(crate) fn tool(self) -> &'static Tool {
        &CALENDAR[match self {
            Self::List => 0,
            Self::Events => 1,
            Self::Availability => 2,
            Self::Slots => 3,
            Self::Detail => 7,
            Self::Actions => 8,
            Self::Create => 4,
            Self::Update => 5,
            Self::Delete => 6,
            Self::Action => 9,
        }]
    }
}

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
    lock_active_manager(tx, agent).await?;
    lock_internal_execute(tx).await?;
    let candidates = catalogue::Candidates::Calendar;
    if candidates.empty(tx, agent) {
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
        candidates.remember_empty(tx, agent);
        return Err(InferenceError::Forbidden);
    }
    let single = rows.len() == 1;
    let native_count = rows.iter().filter(|row| row.3).count();
    let pairs = rows.iter().map(|r| (r.1, r.0)).collect::<Vec<_>>();
    let states = account_states(tx, &pairs, op.tool()).await?;
    let mut allowed = vec![];
    for (service, connection, code, native, conversation) in rows {
        if chat
            && (!matches!(op, Operation::List | Operation::Events)
                || !conversation && super::super::management_read::can_edit_service(&code, true))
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Change {
    Create,
    Action,
    Update,
    Delete,
}
impl Change {
    pub(crate) fn tool(self) -> &'static Tool {
        match self {
            Self::Create => Operation::Create.tool(),
            Self::Action => &CALENDAR[9],
            Self::Update => &CALENDAR[5],
            Self::Delete => &CALENDAR[6],
        }
    }
}
