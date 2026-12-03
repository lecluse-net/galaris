//! Committed function authority for a specific account and Service.

use std::collections::BTreeMap;

use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Enabled,
    Disabled,
    Ask,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
            Self::Ask => "ask",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Connection,
    #[serde(rename = "tool")]
    Service,
    Software,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Self::Connection => "connection",
            Self::Service => "tool",
            Self::Software => "software",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decision {
    pub state: State,
    pub source: Source,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Account {
    pub connection: i32,
    pub service: i32,
    pub agent: i32,
}

fn stored(state: Option<&str>, enabled: Option<bool>) -> Result<Option<State>, Error> {
    match (state, enabled) {
        (Some("ask"), _) => Ok(Some(State::Ask)),
        (Some("enabled"), _) | (None, Some(true)) => Ok(Some(State::Enabled)),
        (Some("disabled"), _) | (None, Some(false)) => Ok(Some(State::Disabled)),
        (None, None) => Ok(None),
        (Some(_), _) => Err(Error::Protocol("invalid committed function state".into())),
    }
}

fn resolve(local: Option<State>, global: Option<State>, software: State) -> Decision {
    if let Some(state) = local {
        Decision {
            state,
            source: Source::Connection,
        }
    } else if let Some(state) = global {
        Decision {
            state,
            source: Source::Service,
        }
    } else {
        Decision {
            state: software,
            source: Source::Software,
        }
    }
}

/// Read both override rows in one PostgreSQL snapshot. Missing, inactive,
/// repointed or reassigned accounts grant nothing. Temporary grants are not overrides.
pub async fn committed(
    tx: &mut Transaction<'_, Postgres>,
    account: Account,
    name: &str,
    kind: &str,
    software: State,
) -> Result<Option<Decision>, Error> {
    let row = query(
        "SELECT l.state AS local_state, l.enabled AS local_enabled,
                g.state AS global_state, g.enabled AS global_enabled
         FROM public.connections c
         LEFT JOIN public.connection_function_state l ON l.connection_id = c.id
           AND l.function_name = $4 AND l.capability_kind = $5
         LEFT JOIN public.service_function_state g ON g.service_id = c.service_id
           AND g.function_name = $4 AND g.capability_kind = $5
         WHERE c.id = $1 AND c.service_id = $2 AND c.agent_id = $3 AND c.active",
    )
    .bind(account.connection)
    .bind(account.service)
    .bind(account.agent)
    .bind(name)
    .bind(kind)
    .fetch_optional(&mut **tx)
    .await?;
    row.map(|row| {
        let local = stored(row.try_get("local_state")?, row.try_get("local_enabled")?)?;
        let global = stored(row.try_get("global_state")?, row.try_get("global_enabled")?)?;
        Ok(resolve(local, global, software))
    })
    .transpose()
}

/// Prove each name is disabled by the committed cascade. Unset software
/// defaults never prove absence, and Ask is an offer, not a denial.
pub async fn committed_tools_disabled(
    tx: &mut Transaction<'_, Postgres>, account: &Account, names: &[String],
) -> Result<bool, Error> {
    let defaults = names.iter().map(|name| (name.as_str(), State::Enabled)).collect();
    Ok(committed_tools(tx, account, &defaults).await?
        .is_some_and(|decisions| decisions.values().all(|decision| decision.state == State::Disabled)))
}

/// One policy snapshot for each owner-declared tool. Keep the source of each
/// decision so a read admitted in one round cannot switch authorizing account
/// or silently switch to a different layer of the cascade on replay.
pub(super) async fn committed_tools<'a>(
    tx: &mut Transaction<'_, Postgres>, account: &Account, defaults: &BTreeMap<&'a str, State>,
) -> Result<Option<BTreeMap<&'a str, Decision>>, Error> {
    let names = defaults.keys().copied().collect::<Vec<_>>();
    let rows = query(
        "SELECT requested.tool, l.state AS local_state, l.enabled AS local_enabled,
                g.state AS global_state, g.enabled AS global_enabled
         FROM public.connections c CROSS JOIN unnest($4::text[]) requested(tool)
         LEFT JOIN public.connection_function_state l ON l.connection_id=c.id
           AND l.function_name=requested.tool AND l.capability_kind='tool'
         LEFT JOIN public.service_function_state g ON g.service_id=c.service_id
           AND g.function_name=requested.tool AND g.capability_kind='tool'
         WHERE c.id=$1 AND c.service_id=$2 AND c.agent_id=$3 AND c.active",
    ).bind(account.connection).bind(account.service).bind(account.agent).bind(&names)
        .fetch_all(&mut **tx).await?;
    if rows.len() != defaults.len() { return Ok(None); }
    let mut decisions = BTreeMap::new();
    for row in rows {
        let name: &str = row.try_get("tool")?;
        let (name, software) = defaults.get_key_value(name)
            .ok_or_else(|| Error::Protocol("unrequested committed function state".into()))?;
        let local = stored(row.try_get("local_state")?, row.try_get("local_enabled")?)?;
        let global = stored(row.try_get("global_state")?, row.try_get("global_enabled")?)?;
        decisions.insert(*name, resolve(local, global, *software));
    }
    Ok(Some(decisions))
}

/// Lock the single current native Tasks account for a historical task_get
/// receipt. The legacy SDK did not persist a physical connection ID. Prove the
/// logical built-in account and its live policy without issuing an action.
pub async fn lock_native_task_get(
    tx: &mut Transaction<'_, Postgres>, agent: i32,
) -> Result<Option<Account>, Error> {
    lock_native_historical_read(tx, agent, "task", "task_get").await
}

/// Lock the live File Share function without opening a resource provider.
pub async fn lock_native_file_read(
    tx: &mut Transaction<'_, Postgres>, agent: i32,
) -> Result<Option<Account>, Error> {
    lock_native_historical_read(tx, agent, "file_sharing", "file_read").await
}

async fn lock_native_historical_read(
    tx: &mut Transaction<'_, Postgres>, agent: i32, service_code: &str, tool: &str,
) -> Result<Option<Account>, Error> {
    let Some(account) = lock_native_account(tx, agent, service_code).await? else { return Ok(None) };
    let enabled = committed(tx, account, tool, "tool", State::Enabled)
        .await?.is_some_and(|decision| decision.state == State::Enabled);
    Ok(enabled.then_some(account))
}

/// Prove a single integrated Service account of canonical shape. Never pick
/// one row just because another account's tool permission is disabled.
pub(super) async fn lock_native_account(
    tx: &mut Transaction<'_, Postgres>, agent: i32, service_code: &str,
) -> Result<Option<Account>, Error> {
    let service = query_scalar::<_, i32>("SELECT id FROM public.services WHERE code=$1")
        .bind(service_code)
        .fetch_optional(&mut **tx).await?;
    let Some(service) = service else { return Ok(None) };
    // Same lock as Service/connection policy writers. Do not wait on a
    // configuration writer while the caller owns the source Task fence.
    if !query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock_shared(147,$1)")
        .bind(service).fetch_one(&mut **tx).await?
    { return Ok(None) }
    let rows = query(
        "SELECT c.id, c.singleton_key FROM public.services s
         JOIN public.connections c ON c.service_id=s.id AND c.agent_id=$2 AND c.active
         WHERE s.id=$1 AND s.code=$3 AND NOT s.can_disable AND s.capabilities='[]'::jsonb
           AND coalesce(s.mcp_config,'null'::jsonb)='null'::jsonb
           AND coalesce(s.rest_config,'null'::jsonb)='null'::jsonb
           AND coalesce(s.file_share_config,'null'::jsonb)='null'::jsonb
           AND coalesce(s.messenger_config,'null'::jsonb)='null'::jsonb
           AND coalesce(s.listener_config,'null'::jsonb)='null'::jsonb
           AND coalesce(s.mail_config,'null'::jsonb)='null'::jsonb
           AND coalesce(s.calendar_config,'null'::jsonb)='null'::jsonb
           AND coalesce(s.task_config,'null'::jsonb)='null'::jsonb
         ORDER BY c.id LIMIT 2 FOR SHARE OF s,c",
    ).bind(service).bind(agent).bind(service_code).fetch_all(&mut **tx).await?;
    let [row] = rows.as_slice() else { return Ok(None) };
    if row.try_get::<Option<i32>, _>("singleton_key")? != Some(0) { return Ok(None); }
    Ok(Some(Account { connection: row.try_get("id")?, service, agent }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_overrides_preserve_explicit_ask_and_legacy_booleans() {
        let ask = stored(Some("ask"), Some(false)).unwrap();
        let blocked = stored(None, Some(false)).unwrap();
        assert_eq!(
            resolve(ask, blocked, State::Enabled),
            Decision {
                state: State::Ask,
                source: Source::Connection,
            }
        );
        assert_eq!(
            resolve(None, blocked, State::Enabled),
            Decision {
                state: State::Disabled,
                source: Source::Service,
            }
        );
        assert_eq!(
            resolve(None, None, State::Ask),
            Decision {
                state: State::Ask,
                source: Source::Software,
            }
        );
        assert!(stored(Some("unknown"), Some(true)).is_err());
    }
}
