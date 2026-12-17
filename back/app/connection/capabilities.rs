//! Durable capability policy shared by administration and runtime admission.

use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, Postgres, Transaction};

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

#[derive(Serialize)]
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

/// Same lock ordering and advisory namespace as the Python configuration writer.
pub(crate) async fn lock_service(
    db: &mut Transaction<'_, Postgres>,
    service_id: i32,
) -> Result<bool, sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(147, $1)")
        .bind(service_id)
        .execute(&mut **db)
        .await?;
    Ok(
        sqlx::query_scalar::<_, i32>("SELECT id FROM public.services WHERE id=$1 FOR UPDATE")
            .bind(service_id)
            .fetch_optional(&mut **db)
            .await?
            .is_some(),
    )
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

pub(crate) async fn service_policy<'a>(
    db: &mut PgConnection,
    service: i32,
    capability: Capability<'a>,
) -> Result<Resolution<'a>, Error> {
    validate(capability)?;
    let state:Option<State>=sqlx::query_scalar("SELECT coalesce(state,case enabled when true then 'enabled' when false then 'disabled' end)::text FROM public.service_function_state WHERE service_id=$1 AND capability_kind=$2 AND function_name=$3 FOR SHARE")
 .bind(service).bind(capability.kind.as_str()).bind(capability.name).fetch_optional(db).await?.flatten();
    Ok(project(capability, None, state, 0))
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

/// Include denials as well as grants. The caller rejects an oversized policy set
/// rather than treating truncated entries as unconfigured.
pub(crate) async fn external_policies(
    db: &mut PgConnection,
    connection: i32,
    service: i32,
    kind: Kind,
) -> Result<Vec<(String, String, State)>, sqlx::Error> {
    sqlx::query_as(
        "WITH candidates(name) AS (
           SELECT function_name FROM public.service_function_state WHERE service_id=$1 AND capability_kind=$3
           UNION SELECT function_name FROM public.connection_function_state WHERE connection_id=$2 AND capability_kind=$3
         )
         SELECT candidates.name,
                CASE WHEN local.state IS NOT NULL OR local.enabled IS NOT NULL THEN 'connection' ELSE 'tool' END,
                COALESCE(local.state,CASE local.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END,
                        global.state,CASE global.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END,'disabled')::text
         FROM candidates
         JOIN public.connections c ON c.service_id=$1 AND c.id=$2 AND c.active
         LEFT JOIN public.connection_function_state local ON local.connection_id=c.id AND local.capability_kind=$3
                 AND local.function_name=candidates.name
         LEFT JOIN public.service_function_state global ON global.service_id=c.service_id AND global.capability_kind=$3
                 AND global.function_name=candidates.name
         ORDER BY candidates.name LIMIT 1025"
    ).bind(service).bind(connection).bind(kind.as_str()).fetch_all(db).await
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
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (
           SELECT FROM public.services s
           JOIN public.connections c ON c.service_id=s.id AND c.active
           LEFT JOIN public.connection_function_state local
             ON local.connection_id=c.id AND local.capability_kind=$2 AND local.function_name=$3
           LEFT JOIN public.service_function_state global
             ON global.service_id=s.id AND global.capability_kind=$2 AND global.function_name=$3
           WHERE s.code=$1 AND COALESCE(
             local.state, CASE local.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END,
             global.state, CASE global.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END,
             $4)='enabled'
         )",
    )
    .bind(service_code)
    .bind(capability.kind.as_str())
    .bind(capability.name)
    .bind(capability.default.as_str())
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
    let (policy, _) = write_with_local_change(db, connection, service, capability, level, state).await?;
    Ok(policy)
}

/// Return the previous and current local states only when the override
/// changed. Service-wide writes can leave the selected override untouched.
pub(super) async fn write_with_local_change<'a>(
    db: &mut Transaction<'_, Postgres>,
    connection: i32,
    service: i32,
    capability: Capability<'a>,
    level: Level,
    state: State,
) -> Result<(Resolution<'a>, Option<(State, State)>), Error> {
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
                 RETURNING (SELECT COALESCE(p.state, CASE p.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END)::text
                            FROM public.connection_function_state p WHERE p.connection_id=$1
                            AND p.capability_kind=$2 AND p.function_name=$3)")
                .bind(connection).bind(kind).bind(capability.name).bind(state.as_str()).bind(state == State::Enabled)
                .fetch_one(&mut **db).await?
        }
        Level::Service { inherit_connection } => {
            write_global(db, service, capability, state).await?;
            if !inherit_connection {
                return Ok((resolve(db, connection, service, capability).await?, None));
            }
            clear_local(db, connection, kind, capability.name).await?
        }
    }.unwrap_or(State::Default);
    let policy = resolve(db, connection, service, capability).await?;
    let current = policy.connection_state;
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
    let kind = capability.kind.as_str();
    if state == State::Default {
        sqlx::query("DELETE FROM public.service_function_state WHERE service_id=$1 AND capability_kind=$2 AND function_name=$3")
                    .bind(service).bind(kind).bind(capability.name).execute(&mut **db).await?;
    } else {
        sqlx::query("INSERT INTO public.service_function_state(service_id,capability_kind,function_name,state,enabled)
                     VALUES ($1,$2,$3,$4,$5) ON CONFLICT (service_id,capability_kind,function_name) DO UPDATE
                     SET state=EXCLUDED.state, enabled=EXCLUDED.enabled")
                    .bind(service).bind(kind).bind(capability.name).bind(state.as_str()).bind(state == State::Enabled)
                    .execute(&mut **db).await?;
    }

    Ok(())
}
