//! Durable capability policy shared by administration and runtime admission.

use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, Postgres, Transaction};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    Tool,
    Resource,
    Prompt,
}

impl Kind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Tool => "tool",
            Self::Resource => "resource",
            Self::Prompt => "prompt",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub(crate) enum State {
    Default,
    Enabled,
    Disabled,
    Ask,
}

impl State {
    fn ordinary(self) -> bool {
        self != Self::Default
    }
    fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
            Self::Ask => "ask",
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Level {
    Connection,
    Service { inherit_connection: bool },
}

#[derive(Clone, Copy)]
pub(crate) struct Capability<'a> {
    pub(crate) name: &'a str,
    pub(crate) kind: Kind,
    pub(crate) default: State,
    pub(crate) native: bool,
}

#[derive(Clone, Copy, Serialize)]
pub(crate) struct Resolution<'a> {
    name: &'a str,
    capability_kind: Kind,
    connection_state: State,
    global_state: State,
    effective: bool,
    pub(crate) effective_state: State,
    default_state: State,
    policy_source: &'static str,
    state_source: &'static str,
    local_override_count: i64,
}

impl Resolution<'_> {
    /// Origin of the effective policy, shared with the durable admission journal.
    pub(crate) fn policy_source(&self) -> &'static str {
        self.policy_source
    }
}

#[derive(Debug)]
pub(crate) enum Error {
    Invalid,
    Missing,
    Storage(sqlx::Error),
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        Self::Storage(error)
    }
}

fn validate(capability: Capability<'_>) -> Result<(), Error> {
    if capability.name.trim().is_empty()
        || capability.name.chars().count() > 2000
        || capability.name.contains('\0')
        || !capability.default.ordinary()
    {
        return Err(Error::Invalid);
    }
    Ok(())
}

/// Take this before fetching the current Service definition FOR UPDATE.
pub(crate) async fn lock_service_policy_write(
    db: &mut PgConnection,
    service_id: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(147, $1)")
        .bind(service_id)
        .execute(db)
        .await?;
    Ok(())
}

/// Same lock ordering and advisory namespace as the configuration writer.
pub(crate) async fn lock_service(
    db: &mut Transaction<'_, Postgres>,
    service_id: i32,
) -> Result<bool, sqlx::Error> {
    lock_service_policy_write(db, service_id).await?;
    Ok(crate::app::services::management_read::lock_mutability(db, service_id)
        .await?
        .is_some())
}

/// Keep the permanent Service policy stable while scheduling an admitted
/// action. Take this before locking the selected account.
pub(crate) async fn lock_service_policy_read(
    db: &mut PgConnection,
    service_id: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock_shared(147, $1)")
        .bind(service_id)
        .execute(db)
        .await?;
    Ok(())
}

/// Resolve the advisory key for a known Service. The subsequent account
/// lock must check both its code and ID in a fresh statement after any wait.
pub(crate) async fn lock_service_policy_by_code(
    db: &mut PgConnection,
    code: &str,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT id, pg_advisory_xact_lock_shared(147,id) FROM public.services WHERE code=$1",
    )
    .bind(code)
    .fetch_optional(db)
    .await
}

pub(crate) async fn resolve<'a>(
    db: &mut PgConnection,
    connection: i32,
    service: i32,
    capability: Capability<'a>,
) -> Result<Resolution<'a>, Error> {
    validate(capability)?;
    let (own, global, count) = sqlx::query_as::<_, (Option<State>, Option<State>, i64)>(
        "SELECT COALESCE(local.state, CASE local.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END)::text,
                COALESCE(global.state, CASE global.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END)::text,
                (SELECT count(*) FROM public.connection_function_state p
                 JOIN public.connections c ON c.id=p.connection_id AND c.service_id=$2
                 WHERE p.capability_kind=$3 AND p.function_name=$4)
         FROM public.connections conn
         LEFT JOIN public.connection_function_state local ON local.connection_id=conn.id AND local.capability_kind=$3 AND local.function_name=$4
         LEFT JOIN public.service_function_state global ON global.service_id=conn.service_id AND global.capability_kind=$3 AND global.function_name=$4
         WHERE conn.id=$1 AND conn.service_id=$2",
    ).bind(connection).bind(service).bind(capability.kind.as_str()).bind(capability.name)
        .fetch_optional(db).await?.ok_or(Error::Missing)?;
    Ok(project(capability, own, global, count))
}

/// Resolve a page of declarations in input order. Service-only reads keep
/// the same shared locks as a single capability inspection. Counts for an
/// exact account include all local overrides on the corresponding Service.
pub(crate) async fn tool_policies<'a>(
    db: &mut PgConnection,
    service: i32,
    connection: Option<i32>,
    capabilities: &[Capability<'a>],
) -> Result<Vec<Resolution<'a>>, Error> {
    if capabilities.is_empty() {
        return Ok(Vec::new());
    }
    let mut kinds = Vec::with_capacity(capabilities.len());
    let mut names = Vec::with_capacity(capabilities.len());
    for &capability in capabilities {
        validate(capability)?;
        kinds.push(capability.kind.as_str());
        names.push(capability.name);
    }
    let rows: Vec<(Option<State>, Option<State>, i64)> = if let Some(connection) = connection {
        sqlx::query_as(
            "WITH requested AS (
                SELECT * FROM unnest($2::text[],$3::text[]) WITH ORDINALITY AS r(kind,name,position)
             ), counts AS (
                SELECT p.capability_kind AS kind,p.function_name AS name,count(*) AS total
                FROM public.connection_function_state p
                JOIN public.connections c ON c.id=p.connection_id AND c.service_id=$1
                JOIN (SELECT DISTINCT kind,name FROM requested) r
                  ON p.capability_kind=r.kind AND p.function_name=r.name
                GROUP BY p.capability_kind,p.function_name
             )
             SELECT coalesce(l.state,case l.enabled when true then 'enabled' when false then 'disabled' end)::text,
                    coalesce(g.state,case g.enabled when true then 'enabled' when false then 'disabled' end)::text,
                    coalesce(counts.total,0)
             FROM requested r
             JOIN public.connections c ON c.id=$4 AND c.service_id=$1
             LEFT JOIN public.connection_function_state l ON l.connection_id=c.id
                AND l.capability_kind=r.kind AND l.function_name=r.name
             LEFT JOIN public.service_function_state g ON g.service_id=c.service_id
                AND g.capability_kind=r.kind AND g.function_name=r.name
             LEFT JOIN counts ON counts.kind=r.kind AND counts.name=r.name
             ORDER BY r.position",
        )
        .bind(service)
        .bind(kinds)
        .bind(names)
        .bind(connection)
        .fetch_all(db)
        .await?
    } else {
        sqlx::query_as(
            "SELECT NULL::text, policy.state, 0::bigint
             FROM unnest($2::text[],$3::text[]) WITH ORDINALITY AS r(kind,name,position)
             LEFT JOIN LATERAL (
                SELECT coalesce(p.state,case p.enabled when true then 'enabled' else 'disabled' end)::text AS state
                FROM public.service_function_state p
                WHERE p.service_id=$1 AND p.capability_kind=r.kind AND p.function_name=r.name
                FOR SHARE OF p
             ) policy ON true ORDER BY r.position",
        )
        .bind(service)
        .bind(kinds)
        .bind(names)
        .fetch_all(db)
        .await?
    };
    if rows.len() != capabilities.len() {
        return Err(Error::Missing);
    }
    Ok(capabilities
        .iter()
        .zip(rows)
        .map(|(&capability, (local, global, count))| project(capability, local, global, count))
        .collect())
}

pub(crate) fn project(
    capability: Capability<'_>,
    own: Option<State>,
    global: Option<State>,
    count: i64,
) -> Resolution<'_> {
    let (effective_state, policy_source, state_source) = if let Some(state) = own {
        (state, "connection", "connection")
    } else if let Some(state) = global {
        (state, "tool", "tool")
    } else {
        (
            capability.default,
            "software",
            if capability.native {
                "native_default"
            } else {
                "external_default"
            },
        )
    };
    Resolution {
        name: capability.name,
        capability_kind: capability.kind,
        connection_state: own.unwrap_or(State::Default),
        global_state: global.unwrap_or(State::Default),
        effective: effective_state != State::Disabled,
        effective_state,
        default_state: capability.default,
        policy_source,
        state_source,
        local_override_count: count,
    }
}

/// Recheck the sealed accounts in one read while a supervisor inspects a
/// completed turn. Only an execution lease can grant new operations.
pub(crate) async fn tool_account_policies(
    db: &mut PgConnection,
    agent: i32,
    tools: &[(i32, i32, &str)],
) -> Result<Vec<(Option<String>, Option<State>)>, sqlx::Error> {
    let accounts: Vec<_> = tools.iter().map(|t| t.0).collect();
    let services: Vec<_> = tools.iter().map(|t| t.1).collect();
    let names: Vec<_> = tools.iter().map(|t| t.2).collect();
    sqlx::query_as(
        "SELECT s.code, COALESCE(
            l.state, CASE l.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END,
            g.state, CASE g.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END)::text
         FROM unnest($2::int[], $3::int[], $4::text[]) WITH ORDINALITY AS r(account,service,name,pos)
         LEFT JOIN public.connections c ON c.id=r.account AND c.service_id=r.service
             AND c.agent_id=$1 AND c.active
         LEFT JOIN public.services s ON s.id=c.service_id
         LEFT JOIN public.connection_function_state l ON l.connection_id=c.id
             AND l.capability_kind='tool' AND l.function_name=r.name
         LEFT JOIN public.service_function_state g ON g.service_id=c.service_id
             AND g.capability_kind='tool' AND g.function_name=r.name
         ORDER BY r.pos",
    )
    .bind(agent)
    .bind(accounts)
    .bind(services)
    .bind(names)
    .fetch_all(db)
    .await
}

/// Read both levels for each exact (connection, Service) pair in the caller's
/// snapshot. Inactive accounts remain inspectable by authorized administrators.
pub(crate) async fn account_policies(
    db: &mut PgConnection,
    accounts: &[(i32, i32)],
    kind: Option<Kind>,
    name: Option<&str>,
) -> Result<Vec<(i32, bool, String, String, State)>, sqlx::Error> {
    if accounts.is_empty() {
        return Ok(Vec::new());
    }
    let (connections, services): (Vec<_>, Vec<_>) = accounts.iter().copied().unzip();
    sqlx::query_as(
        "WITH selected AS (
            SELECT c.id,c.service_id FROM unnest($1::int[],$2::int[]) r(account,service)
            JOIN public.connections c ON c.id=r.account AND c.service_id=r.service
         )
         SELECT c.id,true,p.capability_kind,p.function_name,
            coalesce(p.state,case p.enabled when true then 'enabled' else 'disabled' end)::text
         FROM selected c JOIN public.connection_function_state p ON p.connection_id=c.id
         WHERE ($3::text IS NULL OR p.capability_kind=$3) AND ($4::text IS NULL OR p.function_name=$4)
         UNION ALL
         SELECT c.id,false,p.capability_kind,p.function_name,
            coalesce(p.state,case p.enabled when true then 'enabled' else 'disabled' end)::text
         FROM selected c JOIN public.service_function_state p ON p.service_id=c.service_id
         WHERE ($3::text IS NULL OR p.capability_kind=$3) AND ($4::text IS NULL OR p.function_name=$4)",
    )
    .bind(connections)
    .bind(services)
    .bind(kind.map(Kind::as_str))
    .bind(name)
    .fetch_all(db)
    .await
}

/// Include denials as well as grants. Keep the overflow marker per account
/// so an oversized policy set cannot silently drop a denial or mask a peer.
pub(crate) async fn external_policies_many(
    db: &mut PgConnection,
    accounts: &[(i32, i32)],
    kind: Kind,
) -> Result<BTreeMap<i32, Vec<(String, String, State)>>, sqlx::Error> {
    let mut result = BTreeMap::<i32, Vec<_>>::new();
    if accounts.is_empty() {
        return Ok(result);
    }
    let (connections, services): (Vec<_>, Vec<_>) = accounts.iter().copied().unzip();
    let rows = sqlx::query_as::<_, (i32, String, String, State)>(
        "SELECT c.id, policy.name, policy.source, policy.state
         FROM unnest($1::int[],$2::int[]) r(account,service)
         JOIN public.connections c ON c.id=r.account AND c.service_id=r.service AND c.active
         CROSS JOIN LATERAL (
            WITH candidates(name) AS (
                SELECT function_name FROM public.service_function_state
                WHERE service_id=c.service_id AND capability_kind=$3
                UNION SELECT function_name FROM public.connection_function_state
                WHERE connection_id=c.id AND capability_kind=$3
            )
            SELECT candidates.name,
                   CASE WHEN l.connection_id IS NOT NULL THEN 'connection' ELSE 'tool' END AS source,
                   coalesce(l.state,case l.enabled when true then 'enabled' when false then 'disabled' end,
                            g.state,case g.enabled when true then 'enabled' when false then 'disabled' end,
                            'disabled')::text AS state
            FROM candidates
            LEFT JOIN public.connection_function_state l ON l.connection_id=c.id
              AND l.capability_kind=$3 AND l.function_name=candidates.name
            LEFT JOIN public.service_function_state g ON g.service_id=c.service_id
              AND g.capability_kind=$3 AND g.function_name=candidates.name
            ORDER BY candidates.name
         ) policy",
    )
    .bind(connections)
    .bind(services)
    .bind(kind.as_str())
    .fetch_all(db)
    .await?;
    for (id, name, source, state) in rows {
        result.entry(id).or_default().push((name, source, state));
    }
    Ok(result)
}

/// A claim must keep all eligible accounts and the Service policy stable
/// until it commits. Use a fresh policy snapshot after waiting for locks.
pub(crate) async fn lock_agent_enabled(
    db: &mut PgConnection,
    agent: i32,
    code: &str,
    capability: Capability<'_>,
) -> Result<bool, Error> {
    validate(capability)?;
    let Some(service) = lock_service_policy_by_code(db, code).await? else {
        return Ok(false);
    };
    let accounts = sqlx::query_scalar::<_, i32>(
        "SELECT c.id FROM public.connections c
         JOIN public.services s ON s.id=c.service_id AND s.code=$3
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE c.agent_id=$1 AND c.service_id=$2 AND c.active
         ORDER BY c.id FOR SHARE OF s,c,a",
    )
    .bind(agent)
    .bind(service)
    .bind(code)
    .fetch_all(&mut *db)
    .await?;
    if accounts.is_empty() {
        return Ok(false);
    }
    active_enabled(db, code, Some(&accounts), capability).await
}

/// A read-only scheduling hint, not an authorization receipt. An `ask` does
/// not start maintenance on an account's behalf. Preserve `resolve` precedence
/// and its interpretation of historical boolean-only rows in a single query.
pub(crate) async fn any_active_enabled(
    db: &mut PgConnection,
    service_code: &str,
    capability: Capability<'_>,
) -> Result<bool, Error> {
    validate(capability)?;
    active_enabled(db, service_code, None, capability).await
}

async fn active_enabled(
    db: &mut PgConnection,
    service_code: &str,
    accounts: Option<&[i32]>,
    capability: Capability<'_>,
) -> Result<bool, Error> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (
           SELECT FROM public.services s
           JOIN public.connections c ON c.service_id=s.id AND c.active
           LEFT JOIN public.connection_function_state local
             ON local.connection_id=c.id AND local.capability_kind=$2 AND local.function_name=$3
           LEFT JOIN public.service_function_state global
             ON global.service_id=s.id AND global.capability_kind=$2 AND global.function_name=$3
           WHERE s.code=$1 AND ($5::int[] IS NULL OR c.id=ANY($5)) AND COALESCE(
             local.state, CASE local.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END,
             global.state, CASE global.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END,
             $4)='enabled'
         )",
    )
    .bind(service_code)
    .bind(capability.kind.as_str())
    .bind(capability.name)
    .bind(capability.default.as_str())
    .bind(accounts)
    .fetch_one(db)
    .await?)
}

/// The caller checks the selected human/agent, action and target level in the
/// same transaction. A global update can clear only the selected account's row.
pub(crate) async fn write<'a>(
    db: &mut Transaction<'_, Postgres>,
    connection: i32,
    service: i32,
    capability: Capability<'a>,
    level: Level,
    state: State,
) -> Result<Resolution<'a>, Error> {
    validate(capability)?;
    if !lock_service(db, service).await? {
        return Err(Error::Missing);
    }
    if sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.connections WHERE id=$1 AND service_id=$2 FOR UPDATE",
    )
    .bind(connection)
    .bind(service)
    .fetch_optional(&mut **db)
    .await?
    .is_none()
    {
        return Err(Error::Missing);
    }
    let (policy, _) = write_locked(db, connection, service, capability, level, state).await?;
    Ok(policy)
}

/// Called only after locking the Service policy and the exact account.
/// Report a local change independently from a Service-wide policy update.
pub(super) async fn write_locked<'a>(
    db: &mut Transaction<'_, Postgres>,
    connection: i32,
    service: i32,
    capability: Capability<'a>,
    level: Level,
    state: State,
) -> Result<(Resolution<'a>, Option<(State, State)>), Error> {
    validate(capability)?;
    let kind = capability.kind.as_str();
    let previous = match level {
        Level::Connection if state == State::Default => {
            clear_local(db, connection, kind, capability.name).await?
        }
        Level::Connection => {
            // The account is locked. The subquery sees the version before
            // this statement, including legacy boolean-only assignments.
            sqlx::query_scalar::<_, Option<State>>(
                "INSERT INTO public.connection_function_state(connection_id,capability_kind,function_name,state,enabled)
                 VALUES ($1,$2,$3,$4,$5) ON CONFLICT (connection_id,capability_kind,function_name) DO UPDATE
                 SET state=EXCLUDED.state, enabled=EXCLUDED.enabled
                 WHERE (connection_function_state.state,connection_function_state.enabled)
                     IS DISTINCT FROM (EXCLUDED.state,EXCLUDED.enabled)
                 RETURNING (SELECT COALESCE(p.state, CASE p.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END)::text
                            FROM public.connection_function_state p WHERE p.connection_id=$1
                            AND p.capability_kind=$2 AND p.function_name=$3)")
                .bind(connection).bind(kind).bind(capability.name).bind(state.as_str()).bind(state == State::Enabled)
                .fetch_optional(&mut **db).await?
                // A skipped conflict already has the requested state. A
                // new insertion returns a row with no previous assignment.
                .unwrap_or(Some(state))
        }
        Level::Service { inherit_connection } => {
            store_global(db, service, capability, state).await?;
            if !inherit_connection {
                return Ok((resolve(db, connection, service, capability).await?, None));
            }
            clear_local(db, connection, kind, capability.name).await?
        }
    }.unwrap_or(State::Default);
    let policy = resolve(db, connection, service, capability).await?;
    let current = policy.connection_state;
    if previous != current && capability.kind == Kind::Tool {
        crate::core::store::stage(db, &["connection_function_state"]).await?;
    }
    Ok((policy, (previous != current).then_some((previous, current))))
}

async fn clear_local(
    db: &mut PgConnection,
    connection: i32,
    kind: &str,
    name: &str,
) -> Result<Option<State>, sqlx::Error> {
    Ok(sqlx::query_scalar(
        "DELETE FROM public.connection_function_state WHERE connection_id=$1 AND capability_kind=$2 AND function_name=$3
         RETURNING COALESCE(state, CASE enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END)::text",
    )
    .bind(connection).bind(kind).bind(name).fetch_optional(db).await?.flatten())
}

pub(crate) async fn write_global(
    db: &mut Transaction<'_, Postgres>,
    service: i32,
    capability: Capability<'_>,
    state: State,
) -> Result<(), Error> {
    validate(capability)?;
    if !lock_service(db, service).await? {
        return Err(Error::Missing);
    }
    store_global(db, service, capability, state).await
}

async fn store_global(
    db: &mut PgConnection,
    service: i32,
    capability: Capability<'_>,
    state: State,
) -> Result<(), Error> {
    let kind = capability.kind.as_str();
    let updated = if state == State::Default {
        sqlx::query("DELETE FROM public.service_function_state WHERE service_id=$1 AND capability_kind=$2 AND function_name=$3")
                    .bind(service).bind(kind).bind(capability.name).execute(&mut *db).await?
    } else {
        sqlx::query("INSERT INTO public.service_function_state(service_id,capability_kind,function_name,state,enabled)
                     VALUES ($1,$2,$3,$4,$5) ON CONFLICT (service_id,capability_kind,function_name) DO UPDATE
                     SET state=EXCLUDED.state, enabled=EXCLUDED.enabled
                     WHERE (service_function_state.state,service_function_state.enabled)
                       IS DISTINCT FROM (EXCLUDED.state,EXCLUDED.enabled)")
                    .bind(service).bind(kind).bind(capability.name).bind(state.as_str()).bind(state == State::Enabled)
                    .execute(&mut *db).await?
    };
    if updated.rows_affected() != 0 && capability.kind == Kind::Tool {
        crate::core::store::stage(db, &["service_function_state"]).await?;
    }

    Ok(())
}

type ToolSettings = BTreeMap<String, (Option<State>, Option<State>)>;

/// Read declaration metadata only. The caller still binds each account
/// under its own transaction before it can perform an action.
pub(crate) async fn agent_tool_settings(
    db: &mut PgConnection,
    agent: i32,
) -> Result<Vec<(i32, i32, String, ToolSettings)>, sqlx::Error> {
    let accounts: Vec<(i32, i32, String)> = sqlx::query_as(
        "SELECT s.id,c.id,s.code FROM public.connections c
         JOIN public.services s ON s.id=c.service_id
         WHERE c.agent_id=$1 AND c.active ORDER BY s.id,c.id",
    ).bind(agent).fetch_all(&mut *db).await?;
    let ids: Vec<_> = accounts.iter().map(|(_, c, _)| *c).collect();
    let rows: Vec<(i32, String, bool, Option<State>)> = sqlx::query_as(
        "SELECT p.connection_id,p.function_name,true,
            coalesce(p.state,case p.enabled when true then 'enabled' when false then 'disabled' end)::text
         FROM public.connection_function_state p
         WHERE p.connection_id=ANY($1) AND p.capability_kind='tool'
         UNION ALL
         SELECT c.id,p.function_name,false,
            coalesce(p.state,case p.enabled when true then 'enabled' when false then 'disabled' end)::text
         FROM public.service_function_state p JOIN public.connections c ON c.service_id=p.service_id
         WHERE c.id=ANY($1) AND p.capability_kind='tool'",
    ).bind(&ids).fetch_all(db).await?;
    let mut overrides = BTreeMap::<i32, ToolSettings>::new();
    for (connection, name, local, state) in rows {
        let pair = overrides.entry(connection).or_default().entry(name).or_default();
        if local { pair.0 = state; } else { pair.1 = state; }
    }
    Ok(accounts.into_iter().map(|(s, c, code)| {
        (s, c, code, overrides.remove(&c).unwrap_or_default())
    }).collect())
}
