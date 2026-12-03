//! Browser configuration of the committed Connection/Service function cascade.

use galaris_database::{Error, PgConnection, Postgres, Row, Transaction, query, query_scalar};

use crate::function_policy::{Source, State};

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Account {
    pub id: i32,
    pub service: i32,
    pub agent: i32,
    pub active: bool,
    /// Only the integrated FileShare catalogue is compiled for this surface.
    pub integrated_file_share: bool,
}

const ACCOUNT: &str = "
    SELECT c.id, c.service_id, c.agent_id, c.active,
        s.code='file_sharing' AND nullif(s.mcp_config,'null'::jsonb) IS NULL
          AND nullif(s.rest_config,'null'::jsonb) IS NULL
          AND nullif(s.file_share_config,'null'::jsonb) IS NULL
          AND nullif(s.messenger_config,'null'::jsonb) IS NULL
          AND nullif(s.mail_config,'null'::jsonb) IS NULL
          AND nullif(s.calendar_config,'null'::jsonb) IS NULL
          AND nullif(s.listener_config,'null'::jsonb) IS NULL AS integrated_file_share
    FROM public.connections c JOIN public.services s ON s.id=c.service_id
    WHERE c.id=$1::bigint";

async fn load(db: &mut PgConnection, id: i64, suffix: &str) -> Result<Option<Account>, Error> {
    let sql = format!("{ACCOUNT}{suffix}");
    let row = query(&sql).bind(id).fetch_optional(db).await?;
    row.map(|row| Ok(Account {
        id: row.try_get("id")?, service: row.try_get("service_id")?,
        agent: row.try_get("agent_id")?, active: row.try_get("active")?,
        integrated_file_share: row.try_get("integrated_file_share")?,
    })).transpose()
}

pub async fn account(db: &mut PgConnection, id: i64) -> Result<Option<Account>, Error> {
    load(db, id, "").await
}

pub async fn read(db: &mut PgConnection, id: i64) -> Result<Option<Account>, Error> {
    load(db, id, "").await
}

/// Match the Service administration fence used by legacy policy writers and
/// by the native PLAN admission path. A Service definition is locked before
/// either policy table can be changed.
pub async fn lock_service(tx: &mut Tx<'_>, service: i32) -> Result<bool, Error> {
    query("SELECT pg_advisory_xact_lock(147,$1)").bind(service).execute(&mut **tx).await?;
    Ok(query_scalar::<_, i32>("SELECT id FROM public.services WHERE id=$1 FOR UPDATE")
        .bind(service).fetch_optional(&mut **tx).await?.is_some())
}

pub async fn lock_account(tx: &mut Tx<'_>, initial: Account) -> Result<Option<Account>, Error> {
    let current = load(&mut *tx, i64::from(initial.id), " FOR NO KEY UPDATE OF c").await?;
    Ok(current.filter(|account| account.service == initial.service && account.agent == initial.agent))
}

#[derive(Clone, Copy)]
pub struct Policy {
    pub local: Option<State>,
    pub global: Option<State>,
    pub software: Option<State>,
}

impl Policy {
    pub fn effective(self) -> State {
        self.local.or(self.global).or(self.software).unwrap_or(State::Enabled)
    }

    pub fn source(self) -> Source {
        if self.local.is_some() { Source::Connection }
        else if self.global.is_some() { Source::Service }
        else { Source::Software }
    }
}

fn stored(value: Option<&str>) -> Result<Option<State>, Error> {
    match value {
        None => Ok(None),
        Some("ask") => Ok(Some(State::Ask)),
        Some("enabled") => Ok(Some(State::Enabled)),
        Some("disabled") => Ok(Some(State::Disabled)),
        Some(_) => Err(Error::Protocol("invalid committed function state".into())),
    }
}

/// Project the stored cascade for the exact names supplied by discovery,
/// without using discovery as a source of policy or reading any credentials.
pub async fn read_policies(
    db: &mut PgConnection, account: Account, names: &[String], kind: &str,
) -> Result<Vec<Policy>, Error> {
    let rows = query(
        "SELECT coalesce(l.state, CASE WHEN l.enabled THEN 'enabled' WHEN NOT l.enabled THEN 'disabled' END) AS local,
                coalesce(g.state, CASE WHEN g.enabled THEN 'enabled' WHEN NOT g.enabled THEN 'disabled' END) AS global
         FROM unnest($3::text[]) WITH ORDINALITY AS item(name, position)
         LEFT JOIN public.connection_function_state l ON l.connection_id=$1
           AND l.function_name=item.name AND l.capability_kind=$4
         LEFT JOIN public.service_function_state g ON g.service_id=$2
           AND g.function_name=item.name AND g.capability_kind=$4
         ORDER BY item.position",
    ).bind(account.id).bind(account.service).bind(names).bind(kind).fetch_all(db).await?;
    rows.into_iter().map(|row| Ok(Policy {
        local: stored(row.try_get("local")?)?,
        global: stored(row.try_get("global")?)?,
        software: None,
    })).collect()
}

pub struct Update<'a> {
    pub name: &'a str,
    pub kind: &'a str,
    /// No state means inherit by removing a stored override.
    pub state: Option<State>,
    pub global: bool,
    pub inherit_connection: bool,
    pub software: Option<State>,
}

async fn clear_local(tx: &mut Tx<'_>, account: Account, update: &Update<'_>) -> Result<(), Error> {
    query("DELETE FROM public.connection_function_state
           WHERE connection_id=$1 AND function_name=$2 AND capability_kind=$3")
        .bind(account.id).bind(update.name).bind(update.kind).execute(&mut **tx).await?;
    Ok(())
}

/// Save and read the complete policy inside the same transaction. The caller
/// holds the Service fence, confirmed manager, and connection row.
pub async fn save(
    tx: &mut Tx<'_>, account: Account, update: Update<'_>,
) -> Result<(Policy, i64), Error> {
    let mut count = 0;
    if update.global {
        if let Some(state) = update.state {
            query(
                "INSERT INTO public.service_function_state(service_id,function_name,capability_kind,state,enabled)
                 VALUES($1,$2,$3,$4,$5)
                 ON CONFLICT(service_id,capability_kind,function_name) DO UPDATE
                   SET state=excluded.state, enabled=excluded.enabled
                 WHERE (service_function_state.state,service_function_state.enabled)
                     IS DISTINCT FROM (excluded.state,excluded.enabled)",
            ).bind(account.service).bind(update.name).bind(update.kind).bind(state.label())
                .bind(state == State::Enabled).execute(&mut **tx).await?;
        } else {
            query("DELETE FROM public.service_function_state
                   WHERE service_id=$1 AND function_name=$2 AND capability_kind=$3")
                .bind(account.service).bind(update.name).bind(update.kind).execute(&mut **tx).await?;
        }
        if update.inherit_connection {
            clear_local(tx, account, &update).await?;
        }
        count = query_scalar(
            "SELECT count(*) FROM public.connection_function_state policy
             JOIN public.connections c ON c.id=policy.connection_id
             WHERE c.service_id=$1 AND function_name=$2 AND capability_kind=$3",
        ).bind(account.service).bind(update.name).bind(update.kind).fetch_one(&mut **tx).await?;
    } else if let Some(state) = update.state {
        query(
            "INSERT INTO public.connection_function_state(connection_id,function_name,capability_kind,state,enabled)
             VALUES($1,$2,$3,$4,$5)
             ON CONFLICT(connection_id,capability_kind,function_name) DO UPDATE
               SET state=excluded.state, enabled=excluded.enabled
             WHERE (connection_function_state.state,connection_function_state.enabled)
                 IS DISTINCT FROM (excluded.state,excluded.enabled)",
        ).bind(account.id).bind(update.name).bind(update.kind).bind(state.label())
            .bind(state == State::Enabled).execute(&mut **tx).await?;
    } else {
        clear_local(tx, account, &update).await?;
    }
    let [mut policy]: [Policy; 1] = read_policies(&mut *tx, account, &[update.name.to_owned()], update.kind)
        .await?.try_into().map_err(|_| Error::Protocol("missing saved policy projection".into()))?;
    policy.software = update.software;
    Ok((policy, count))
}
