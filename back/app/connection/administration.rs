//! Native HTTP composition for scoped account management.

use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::{get, patch, post, put},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};

use super::{
    account_params::{self, StoredParams},
    management_read as read,
    management_write::{self, Identity, Owner, lock_account, lock_configuration, lock_settings},
    parameters::{self, LocalParams, MANAGEMENT_SCOPE, WORK_DELEGATION_SCOPE},
};
use crate::{
    app::{agent::dialogue, services::management_read as services},
    core::{
        authorize,
        events::{self, Fact},
        http::{ApiError, AppState, localized, query_flag},
        user::Actor,
    },
};

const READ: &[&str] = read::READ_PRIVILEGES;
const EDIT: &[&str] = &["CONNECTION_EDIT"];
const PERMISSION: &[&str] = &[
    "PERMISSION_ACCESS",
    "PERMISSION_DECIDE",
    "PERMISSION_REVOKE",
];
const GLOBAL: &[&str] = &["AGENT_MANAGE_ALL"];
const CHAT_CHANNEL: &str = "chat.channel_enabled";

mod personal;
#[cfg(test)]
#[path = "tests/administration/mod.rs"]
mod tests;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/connections/personal", get(personal::list))
        .route("/api/connections/user-options", get(personal::users))
        .route(
            "/api/connections/personal/{id}",
            patch(personal::update).delete(personal::remove),
        )
        .route("/api/connections", get(list))
        .route("/api/connections/overview", get(overview))
        .route("/api/connections/find-by-param", get(find_by_parameter))
        .route("/api/connections/service-options", get(service_options))
        .route(
            "/api/connections/permission-options",
            get(permission_options),
        )
        .route("/api/connections/{id}", get(detail))
        .route("/api/connections/{id}/params", get(read_params))
        .route("/api/connections/{id}/params/{name}", get(read_param))
        .route("/api/connections", post(create))
        .route("/api/connections/{id}", patch(update).delete(remove))
        .route("/api/connections/{id}/params", post(add_param))
        .route("/api/connections/{id}/params/bulk", post(add_params))
        .route(
            "/api/connections/{id}/params/{name}",
            patch(patch_param).delete(remove_param),
        )
        .route("/api/connections/{id}/management-scope", put(delegation))
        .route(
            "/api/connections/{id}/work-delegation-scope",
            put(work_delegation),
        )
        .route(
            "/api/connections/{id}/voice-auto-answer",
            put(voice_auto_answer),
        )
}

pub(super) fn missing(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            [
                "Connection not found",
                "Connexion introuvable",
                "连接不存在",
            ],
        ),
    )
}
pub(super) fn denied(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        localized(
            headers,
            [
                "Connection change not permitted",
                "Modification de connexion non autorisée",
                "不允许修改连接",
            ],
        ),
    )
}
pub(super) fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}
pub(super) fn conflict(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, message)
}

#[derive(Deserialize)]
struct Page {
    service_id: Option<i64>,
    agent_id: Option<i64>,
    managed: Option<String>,
    active_only: Option<String>,
    #[serde(default)]
    skip: i64,
    #[serde(default = "default_limit")]
    limit: i64,
}
fn default_limit() -> i64 {
    read::DEFAULT_LIMIT
}
impl Page {
    fn checked(self) -> Result<read::Page, ApiError> {
        if self.skip < 0 || self.limit < 1 {
            return Err(invalid("Invalid connection page"));
        }
        Ok(read::Page {
            service_id: self.service_id,
            agent_id: self.agent_id,
            active_only: query_flag(self.active_only.as_deref())?.unwrap_or(false),
            skip: self.skip,
            limit: self.limit,
        })
    }
}

/// Resolve the management extension in the same authority snapshot as the
/// requested scope. The extension cannot independently grant read access.
pub(super) async fn account_scope(
    db: impl sqlx::PgExecutor<'_>,
    actor: &Actor,
    headers: &HeaderMap,
    required: &[&str],
) -> Result<bool, ApiError> {
    let grants = authorize::granted_codes_in(db, actor, &[required, GLOBAL].concat()).await?;
    if !required.iter().any(|code| grants.contains(*code)) {
        return Err(authorize::missing_privileges(headers, required));
    }
    Ok(grants.contains("AGENT_MANAGE_ALL"))
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    page: Result<Query<Page>, QueryRejection>,
) -> Result<Json<Vec<Identity>>, ApiError> {
    let global = account_scope(&state.pool, &actor, &headers, READ).await?;
    let Query(page) = page.map_err(|_| invalid("Invalid connection page"))?;
    let result = read::page(&state.pool, actor.user.id, global, &[], page.checked()?)
        .await?
        .into_iter()
        .map(Identity::from)
        .collect();
    Ok(Json(result))
}

#[derive(Deserialize)]
struct ParameterMatch {
    service_id: i32,
    param_name: String,
    param_value: String,
}

#[derive(Serialize)]
struct MatchingAgents {
    agent_ids: Vec<i32>,
    count: usize,
}

async fn find_by_parameter(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    input: Result<Query<ParameterMatch>, QueryRejection>,
) -> Result<Json<MatchingAgents>, ApiError> {
    let mut tx = state.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY").await?;
    let grants = authorize::granted_codes_in(&mut *tx, &actor, &[READ, GLOBAL].concat()).await?;
    if !READ.iter().any(|code| grants.contains(*code)) {
        return Err(denied(&headers));
    }
    let Query(input) = input.map_err(|_| invalid("Invalid connection parameter lookup"))?;
    let global = grants.contains("AGENT_MANAGE_ALL");
    let agent_ids = read::matching_agent_ids(
        &mut tx,
        actor.user.id,
        global,
        input.service_id,
        &input.param_name,
        &input.param_value,
    )
    .await?;
    tx.commit().await?;
    Ok(Json(MatchingAgents {
        count: agent_ids.len(),
        agent_ids,
    }))
}

async fn overview(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    page: Result<Query<Page>, QueryRejection>,
) -> Result<Json<Vec<Value>>, ApiError> {
    // Keep ownership, parameter declarations and values in one snapshot.
    let mut tx = state.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ").await?;
    let global = account_scope(&mut *tx, &actor, &headers, READ).await?;
    let Query(page) = page.map_err(|_| invalid("Invalid connection page"))?;
    let dialogue = if global {
        Vec::new()
    } else {
        dialogue::human_dialogue_scope(&mut tx, actor.user.id, actor.role_id).await?
    };
    let accounts = read::page(&mut *tx, actor.user.id, global, &dialogue, page.checked()?).await?;
    let mut params = read::local_parameters(&mut tx, &accounts).await?;
    let result=accounts.into_iter().map(|account| {
        let params=params.remove(&account.id).unwrap_or_default();
        json!({"id":account.id,"agent_id":account.agent_id,"service_id":account.service_id,"active":account.active,
             "managed":account.managed,"params":params.values,"configured_params":params.configured})
    }).collect();
    tx.commit().await?;
    Ok(Json(result))
}

async fn service_options(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<services::ConnectionOptions>, ApiError> {
    let grants = authorize::granted_codes_in(
        &state.pool, &actor, &[READ, services::READ_PRIVILEGES].concat(),
    )
    .await?;
    if !READ.iter().any(|code| grants.contains(*code)) {
        return Err(authorize::missing_privileges(&headers, READ));
    }
    let globals = services::READ_PRIVILEGES.iter().any(|code| grants.contains(*code));
    Ok(Json(services::connection_options(&state.pool, globals).await?))
}

async fn permission_options(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    page: Result<Query<Page>, QueryRejection>,
) -> Result<Json<Vec<read::PermissionOption>>, ApiError> {
    let global = account_scope(&state.pool, &actor, &headers, PERMISSION).await?;
    let Query(page) = page.map_err(|_| invalid("Invalid connection page"))?;
    Ok(Json(read::permission_options(&state.pool, actor.user.id, global, page.checked()?).await?))
}

async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<read::Metadata>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let global = account_scope(&mut *tx, &actor, &headers, READ).await?;
    let account = read::observed_account(&mut tx, i64::from(id), actor.user.id, global)
        .await?
        .ok_or_else(|| missing(&headers))?;
    if !account.managed
        && !dialogue::lock_human_dialogue_for_role(
            &mut tx, account.agent_id, actor.user.id, actor.role_id,
        )
        .await?
    {
        return Err(missing(&headers));
    }
    tx.commit().await?;
    Ok(Json(account))
}

pub(super) async fn read_managed<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
) -> Result<(Transaction<'a, Postgres>, read::Metadata), ApiError> {
    let mut tx = state.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ").await?;
    let global = account_scope(&mut *tx, actor, headers, READ).await?;
    let account = read::managed_account(&mut tx, i64::from(id), actor.user.id, global)
        .await?
        .ok_or_else(|| missing(headers))?;
    Ok((tx, account))
}

#[derive(Deserialize)]
struct ParameterOptions {
    decrypt: Option<String>,
}

async fn read_params(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(options): Query<ParameterOptions>,
) -> Result<Json<Value>, ApiError> {
    // Accept the deprecated flag without ever decrypting account secrets.
    query_flag(options.decrypt.as_deref())?;
    let (mut tx, account) = read_managed(&state, &actor, &headers, id).await?;
    let (service, agent) = (account.service_id, account.agent_id);
    let params = read::local_parameters(&mut tx, &[account])
        .await?
        .remove(&id)
        .unwrap_or_default();
    tx.commit().await?;
    Ok(Json(
        json!({"connection_id":id,"service_id":service,"agent_id":agent,"params":params.values,"configured_params":params.configured}),
    ))
}

/// Console setup may diagnose inactive connections, but never a connection
/// outside the same human management scope as the ordinary account editor.
pub(crate) async fn managed_console(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
) -> Result<super::runtime::ConnectionValues, ApiError> {
    let (mut tx, account) = read_managed(state, actor, headers, id).await?;
    let values = super::runtime::console_values(&mut tx, id, account.agent_id, false)
        .await?
        .ok_or_else(|| invalid("Connection is not an SSH console"))?;
    tx.commit().await?;
    Ok(values)
}

pub(crate) async fn edit_console<'a>(
    state: &'a AppState, actor: &Actor, headers: &HeaderMap, id: i32,
) -> Result<(Transaction<'a, Postgres>, super::runtime::ConnectionValues), ApiError> {
    let (mut tx, global) = begin_write(state, actor, headers).await?;
    let (account, _) = lock_account(&mut tx, id, actor, global, headers).await?;
    let values = super::runtime::console_values(&mut tx, id, account.agent_id, false)
        .await?.ok_or_else(|| invalid("Connection is not an SSH console"))?;
    Ok((tx, values))
}

/// Persist a generated credential using the account editor's encryption,
/// schema and privilege checks instead of treating it as an arbitrary EAV row.
pub(crate) async fn store_console_private_key(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
    key: String,
) -> Result<(), ApiError> {
    let (mut tx, global) = begin_write(state, actor, headers).await?;
    let (_, configuration, _) = lock_settings(&mut tx, id, None, actor, global, headers).await?;
    if configuration.code != "console" {
        return Err(invalid("Connection is not an SSH console"));
    }
    if !parameters::definition(&configuration.schema, "private_key").is_some_and(parameters::is_password) {
        return Err(invalid("Console private key is not configured as a secret"));
    }
    let saved = store_params(&mut tx, state, id, &configuration, LocalParams::from([("private_key".into(), Some(key))]), false).await?;
    commit_parameters(tx, state, Vec::new(), saved.written).await?;
    Ok(())
}

pub(crate) struct ConsoleProvision<'a> {
    tx: Transaction<'a, Postgres>,
    pool: &'a sqlx::PgPool,
    params_written: bool,
    configuration: services::ConnectionConfiguration,
    pub(crate) connection: i32,
    pub(crate) agent: i32,
    pub(crate) agent_code: String,
    pub(crate) active_before: bool,
    pub(crate) before: super::runtime::ConnectionValues,
}

/// One-shot handoff from the agent creation transaction. A later manual
/// configuration always wins, even if it is still inactive.
pub(crate) struct InitialConsole {
    connection: i32,
    agent: i32,
    code: String,
}

pub(crate) async fn reserve_initial_console(
    db: &mut PgConnection,
    agent: i32,
) -> Result<Option<InitialConsole>, sqlx::Error> {
    let row: Option<(i32, String)> = sqlx::query_as(
        "WITH inserted AS (
            INSERT INTO public.connections(service_id,agent_id,singleton_key,active)
            SELECT s.id,a.id,0,false FROM public.services s CROSS JOIN public.agents a
            WHERE s.code='console' AND a.id=$1 AND a.deleted_at IS NULL
              AND a.agent_driver IN ('internal','claude_embedded')
              AND NOT EXISTS (SELECT FROM public.connections c
                              WHERE c.service_id=s.id AND c.agent_id=a.id)
            ON CONFLICT (service_id,agent_id,singleton_key) DO NOTHING
            RETURNING id,agent_id
         ) SELECT i.id,a.code FROM inserted i JOIN public.agents a ON a.id=i.agent_id",
    )
    .bind(agent)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(connection, code)| InitialConsole { connection, agent, code }))
}

impl InitialConsole {
    pub(crate) async fn claim(self, state: &AppState) -> Result<Option<ConsoleProvision<'_>>, ApiError> {
        let mut tx = state.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(711962,$1)")
            .bind(self.agent).execute(&mut *tx).await?;
        if !crate::app::agent::lock_initial_console_agent(&mut tx, self.agent, &self.code).await? {
            return Ok(None);
        }
        let pending = prepare_console(tx, &state.pool, self.agent, self.code).await?;
        if pending.connection != self.connection || pending.active_before {
            return Ok(None);
        }
        let mut pending = pending;
        if sqlx::query_scalar::<_,bool>(
            "SELECT EXISTS(SELECT FROM public.connection_params WHERE connection_id=$1)",
        ).bind(self.connection).fetch_one(&mut *pending.tx).await? {
            return Ok(None);
        }
        Ok(Some(pending))
    }
}

pub(crate) async fn provision_console<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
) -> Result<ConsoleProvision<'a>, ApiError> {
    let (mut tx, global) = begin_write(state, actor, headers).await?;
    // All provisioning attempts for this agent share the same transaction lock.
    sqlx::query("SELECT pg_advisory_xact_lock(711962,$1)")
        .bind(agent).execute(&mut *tx).await?;
    let identity = crate::app::agent::lock_managed_identity(&mut tx, agent, actor.user.id, global)
        .await?
        .ok_or_else(|| missing(headers))?;
    if !matches!(identity.agent_driver.as_str(), "internal" | "claude_embedded") {
        return Err(invalid("The selected harness does not support SSH console provisioning"));
    }
    prepare_console(tx, &state.pool, agent, identity.code).await
}

async fn prepare_console<'a>(
    mut tx: Transaction<'a, Postgres>,
    pool: &'a sqlx::PgPool,
    agent: i32,
    agent_code: String,
) -> Result<ConsoleProvision<'a>, ApiError> {
    use sqlx::Row as _;
    let service = services::lock_by_code(&mut tx, "console")
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "The built-in Console is not synchronized",
            )
        })?;
    let configuration = services::connection_configuration(&mut tx, service)
        .await?.ok_or_else(ApiError::internal)?;
    if !parameters::definition(&configuration.schema, "private_key").is_some_and(parameters::is_password) {
        return Err(invalid("Console private key is not configured as a secret"));
    }
    let rows = sqlx::query(
        "SELECT id, active FROM public.connections
         WHERE service_id=$1 AND agent_id=$2 ORDER BY id FOR UPDATE",
    ).bind(service).bind(agent).fetch_all(&mut *tx).await?;
    let (connection, active_before) = match rows.as_slice() {
        [] => {
            let connection = sqlx::query_scalar(
                "INSERT INTO public.connections(service_id,agent_id,singleton_key,active)
                 VALUES($1,$2,0,false) RETURNING id",
            ).bind(service).bind(agent).fetch_one(&mut *tx).await?;
            (connection, false)
        }
        [row] => (row.try_get("id")?, row.try_get("active")?),
        _ => {
            return Err(conflict(
                "Multiple Console accounts are configured for this agent",
            ));
        }
    };
    let before = super::runtime::console_values(&mut tx, connection, agent, false)
        .await?.ok_or_else(ApiError::internal)?;
    Ok(ConsoleProvision { tx, pool, params_written: false, configuration, connection, agent, agent_code, active_before, before })
}

impl ConsoleProvision<'_> {
    pub(crate) async fn stage(
        &mut self, state: &AppState, values: LocalParams,
    ) -> Result<super::runtime::ConnectionValues, ApiError> {
        let saved = store_params(&mut self.tx, state, self.connection, &self.configuration, values, false).await?;
        self.params_written |= saved.written;
        super::runtime::console_values(&mut self.tx, self.connection, self.agent, false)
            .await?.ok_or_else(ApiError::internal)
    }

    pub(crate) async fn activate(mut self) -> Result<(), sqlx::Error> {
        let mut tables = Vec::new();
        if !self.active_before {
            sqlx::query("UPDATE public.connections SET active=true WHERE id=$1")
                .bind(self.connection).execute(&mut *self.tx).await?;
            tables.push("connections");
        }
        if self.params_written {
            tables.push("connection_params");
        }
        if tables.is_empty() {
            self.tx.commit().await
        } else {
            crate::core::store::commit(self.tx, self.pool, &tables).await
        }
    }
}

async fn read_param(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, name)): Path<(i32, String)>,
) -> Result<Json<read::PublicParameter>, ApiError> {
    let (mut tx, account) = read_managed(&state, &actor, &headers, id).await?;
    let parameter = read::parameter(&mut tx, account, &name)
        .await?
        .ok_or_else(|| missing(&headers))?;
    tx.commit().await?;
    Ok(Json(parameter))
}

#[derive(Deserialize)]
struct Create {
    service_id: i32,
    agent_id: Option<i32>,
    user_id: Option<i32>,
    #[serde(default = "active_default")]
    active: bool,
    params: Option<LocalParams>,
}
fn active_default() -> bool {
    true
}
#[derive(Deserialize)]
struct Update {
    user_id: Option<i32>,
    service_id: Option<i32>,
    agent_id: Option<i32>,
    active: Option<bool>,
    params: Option<LocalParams>,
}

async fn begin_write<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<(Transaction<'a, Postgres>, bool), ApiError> {
    authorize::require_any(&state.pool, actor, headers, EDIT).await?;
    let mut tx = state.pool.begin().await?;
    let grants = actor.lock_grants(&mut tx, headers, EDIT, GLOBAL).await?;
    Ok((tx, grants.contains("AGENT_MANAGE_ALL")))
}

async fn lock_agent(
    tx: &mut Transaction<'_, Postgres>,
    id: i32,
    actor: &Actor,
    global: bool,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    if !crate::app::agent::lock_managed(tx, id, actor.user.id, global).await? {
        return Err(missing(headers));
    }
    Ok(())
}

pub(super) fn editable(
    configuration: &services::ConnectionConfiguration,
    names: Option<&LocalParams>,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    if configuration.can_disable
        || (configuration.code == "chat"
            && names.is_some_and(|values| {
                values
                    .keys()
                    .all(|name| matches!(name.as_str(), CHAT_CHANNEL | MANAGEMENT_SCOPE))
            }))
    {
        Ok(())
    } else {
        Err(denied(headers))
    }
}

fn delegation_authorized(
    names: &LocalParams,
    actor: &Actor,
    global: bool,
    headers: &HeaderMap,
) -> Result<bool, ApiError> {
    if !names.keys().any(|name| parameters::is_local_scope(name)) {
        return Ok(false);
    }
    actor.require_web_session(headers)?;
    if !global {
        return Err(denied(headers));
    }
    Ok(true)
}

async fn store_params(
    db: &mut PgConnection,
    state: &AppState,
    id: i32,
    configuration: &services::ConnectionConfiguration,
    params: LocalParams,
    delegated: bool,
) -> Result<StoredParams, ApiError> {
    account_params::save(db, state.encryption.as_deref(), id, configuration, params, delegated, None)
        .await
}

/// Sealing legacy values can change storage without changing any effective
/// setting. Notify other servers without emitting a user-facing event.
async fn commit_parameters(
    tx: Transaction<'_, Postgres>,
    state: &AppState,
    facts: Vec<Fact>,
    written: bool,
) -> Result<(), sqlx::Error> {
    if facts.is_empty() && written {
        crate::core::store::commit(tx, &state.pool, &["connection_params"]).await
    } else {
        events::commit(tx, facts).await
    }
}

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(body): Json<Create>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (mut tx, global) = begin_write(&state, &actor, &headers).await?;
    let cfg = lock_configuration(&mut tx, body.service_id, &headers).await?;
    let agent_id = match (body.agent_id, body.user_id) {
        (Some(agent), None) => agent,
        (None, Some(user)) => {
            if !personal::lock_owner(&mut tx, &actor, user).await? {
                return Err(denied(&headers));
            }
            return personal::create(tx, &state, body, user, cfg, &headers).await;
        }
        _ => return Err(invalid("Exactly one connection owner is required")),
    };
    lock_agent(&mut tx, agent_id, &actor, global, &headers).await?;
    editable(&cfg, None, &headers)?;
    let id = Owner::Agent(agent_id)
        .create(&mut tx, body.service_id, body.active, &cfg)
        .await?;
    if let Some(params) = body.params {
        let delegated = delegation_authorized(&params, &actor, global, &headers)?;
        store_params(&mut tx, &state, id, &cfg, params, delegated).await?;
    }
    crate::core::events::Fact::ConnectionCreated
        .commit(tx)
        .await?;
    Box::pin(super::refresh::after_change(&state, &[agent_id])).await;
    Ok((
        StatusCode::CREATED,
        Json(
            json!({"id":id,"service_id":body.service_id,"agent_id":agent_id,"active":body.active}),
        ),
    ))
}

async fn update(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(body): Json<Update>,
) -> Result<Json<Identity>, ApiError> {
    let (mut tx, global) = begin_write(&state, &actor, &headers).await?;
    if body.user_id.is_some() {
        return Err(invalid("Cannot change connection owner type"));
    }
    let (existing, old_cfg, replacement) =
        lock_settings(&mut tx, id, body.service_id, &actor, global, &headers).await?;
    let service_id = body.service_id.unwrap_or(existing.service_id);
    let agent_id = body.agent_id.unwrap_or(existing.agent_id);
    let active = body.active.unwrap_or(existing.active);
    let identity = Identity { id, service_id, agent_id, active };
    let moved = identity.moved_from(&existing);
    editable(
        &old_cfg,
        if moved || active != existing.active {
            None
        } else {
            body.params.as_ref()
        },
        &headers,
    )?;
    if agent_id != existing.agent_id {
        lock_agent(&mut tx, agent_id, &actor, global, &headers).await?;
    }
    let cfg = if let Some(cfg) = replacement {
        editable(&cfg, None, &headers)?;
        cfg
    } else {
        old_cfg
    };
    identity.apply(&mut tx, &existing, &cfg, || {
        actor.require_web_session(&headers)?;
        if !global {
            return Err(denied(&headers));
        }
        Ok(())
    }).await?;
    let mut facts = Vec::new();
    let mut written = false;
    if let Some(params) = body.params {
        let delegated = delegation_authorized(&params, &actor, global, &headers)?;
        let saved = store_params(&mut tx, &state, id, &cfg, params, delegated).await?;
        written = saved.written;
        if saved.changed {
            facts.push(Fact::ConnectionParametersUpdated);
            facts.extend(saved.facts);
        }
    }
    if moved || active != existing.active || !facts.is_empty() {
        facts.push(Fact::ConnectionUpdated);
    }
    if active != existing.active {
        facts.push(if active { Fact::ConnectionEnabled } else { Fact::ConnectionDisabled });
    }
    let changed = !facts.is_empty();
    commit_parameters(tx, &state, facts, written).await?;
    if changed {
        Box::pin(super::refresh::after_change(&state, &[existing.agent_id, agent_id])).await;
    }
    Ok(Json(identity))
}

async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    let (mut tx, global) = begin_write(&state, &actor, &headers).await?;
    let (existing, mutable) = lock_account(&mut tx, id, &actor, global, &headers).await?;
    if !mutable {
        return Err(denied(&headers));
    }
    Owner::Agent(existing.agent_id).remove(&mut tx, id).await?;
    crate::core::events::Fact::ConnectionDeleted.commit(tx).await?;
    Box::pin(super::refresh::after_change(&state, &[existing.agent_id])).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct ParamCreate {
    connection_id: i32,
    param_name: String,
    param_value: Option<String>,
}
#[derive(Deserialize)]
struct ParamsBulk {
    connection_id: i32,
    params: LocalParams,
}
#[derive(Deserialize)]
struct ParamPatch {
    param_value: Option<String>,
}

fn exact_body(id: i32, body: i32) -> Result<(), ApiError> {
    if id == body {
        Ok(())
    } else {
        Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Body connection does not match URL",
        ))
    }
}

async fn set_params(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
    params: LocalParams,
    patch: bool,
    event: Fact,
) -> Result<Vec<Value>, ApiError> {
    let (mut tx, global) = begin_write(state, actor, headers).await?;
    let (account, cfg, _) = lock_settings(&mut tx, id, None, actor, global, headers).await?;
    let delegated = delegation_authorized(&params, actor, global, headers)?;
    editable(&cfg, Some(&params), headers)?;
    let mut saved = account_params::save(
        &mut tx, state.encryption.as_deref(), id, &cfg, params, delegated, patch.then_some(headers),
    )
    .await?;
    if saved.changed {
        saved.facts.push(event);
    }
    commit_parameters(tx, state, saved.facts, saved.written).await?;
    if saved.changed {
        Box::pin(super::refresh::after_change(state, &[account.agent_id])).await;
    }
    Ok(saved.values)
}

async fn add_param(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(body): Json<ParamCreate>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    exact_body(id, body.connection_id)?;
    let mut values = set_params(
        &state,
        &actor,
        &headers,
        id,
        LocalParams::from([(body.param_name, body.param_value)]),
        false,
        Fact::ConnectionParameterSet,
    )
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(values.pop().ok_or_else(ApiError::internal)?),
    ))
}

async fn add_params(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(body): Json<ParamsBulk>,
) -> Result<(StatusCode, Json<Vec<Value>>), ApiError> {
    exact_body(id, body.connection_id)?;
    Ok((
        StatusCode::CREATED,
        Json(set_params(&state, &actor, &headers, id, body.params, false, Fact::ConnectionParametersUpdated).await?),
    ))
}

async fn patch_param(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, name)): Path<(i32, String)>,
    Json(body): Json<ParamPatch>,
) -> Result<Json<Value>, ApiError> {
    let mut values = set_params(
        &state,
        &actor,
        &headers,
        id,
        LocalParams::from([(name, body.param_value)]),
        true,
        Fact::ConnectionParameterSet,
    )
    .await?;
    Ok(Json(values.pop().ok_or_else(ApiError::internal)?))
}

async fn remove_param(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, name)): Path<(i32, String)>,
) -> Result<StatusCode, ApiError> {
    let (mut tx, global) = begin_write(&state, &actor, &headers).await?;
    let (account, cfg, _) = lock_settings(&mut tx, id, None, &actor, global, &headers).await?;
    let params = LocalParams::from([(name.clone(), None)]);
    delegation_authorized(&params, &actor, global, &headers)?;
    editable(&cfg, Some(&params), &headers)?;
    let facts = account_params::remove(&mut tx, id, &name, &cfg.schema, &headers).await?;
    events::commit(tx, facts).await?;
    Box::pin(super::refresh::after_change(&state, &[account.agent_id])).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Delegation {
    // Resetting a delegation requires an explicit null, not an omitted field.
    #[serde(deserialize_with = "Option::deserialize")]
    value: Option<String>,
}

async fn delegation(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(body): Json<Delegation>,
) -> Result<StatusCode, ApiError> {
    set_delegation_scope(&state, &actor, &headers, id, MANAGEMENT_SCOPE, body.value).await
}

async fn work_delegation(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(body): Json<Delegation>,
) -> Result<StatusCode, ApiError> {
    set_delegation_scope(
        &state,
        &actor,
        &headers,
        id,
        WORK_DELEGATION_SCOPE,
        body.value,
    )
    .await
}

async fn set_delegation_scope(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
    parameter: &str,
    value: Option<String>,
) -> Result<StatusCode, ApiError> {
    actor.require_web_session(headers)?;
    let (mut tx, global) = begin_write(state, actor, headers).await?;
    if !global {
        return Err(denied(headers));
    }
    let (account, cfg, _) = lock_settings(&mut tx, id, None, actor, global, headers).await?;
    if !account.active {
        return Err(invalid("An active connection is required"));
    }
    if parameter == WORK_DELEGATION_SCOPE && cfg.code != "work" {
        return Err(invalid(
            "Work delegation scope is only available on the Work Service",
        ));
    }
    if value.as_deref() == Some("")
        || cfg.schema["params"][parameter]["options"]
            .as_array()
            .is_none_or(Vec::is_empty)
    {
        return Err(invalid(
            "Choose a declared management scope or reset to its default",
        ));
    }
    let saved = store_params(
        &mut tx,
        state,
        id,
        &cfg,
        LocalParams::from([(parameter.into(), value)]),
        true,
    )
    .await?;
    commit_parameters(tx, state, saved.facts, saved.written).await?;
    if saved.changed {
        Box::pin(super::refresh::after_change(state, &[account.agent_id])).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct VoiceAutoAnswer {
    enabled: bool,
}

async fn voice_auto_answer(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(body): Json<VoiceAutoAnswer>,
) -> Result<StatusCode, ApiError> {
    actor.require_web_session(&headers)?;
    let (mut tx, global) = begin_write(&state, &actor, &headers).await?;
    let (_, cfg, _) = lock_settings(&mut tx, id, None, &actor, global, &headers).await?;
    if cfg.code != "chat" {
        return Err(invalid("Voice auto-answer requires a Chat connection"));
    }
    let saved = account_params::set_auto_answer(&mut tx, id, body.enabled).await?;
    commit_parameters(tx, &state, saved.facts, saved.written).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Only called with the managed Console account already locked and after a
/// legacy editor's uninstaller confirms retirement.
pub(crate) async fn clear_legacy_console_editor(
    tx: &mut Transaction<'_, Postgres>,
    connection: i32,
) -> Result<(), sqlx::Error> {
    let result = sqlx::query("DELETE FROM public.connection_params
                 WHERE connection_id=$1 AND param_name IN ('code_runtime_port','code_runtime_token')")
        .bind(connection).execute(&mut **tx).await?;
    if result.rows_affected() != 0 {
        crate::core::store::stage(tx, &["connection_params"]).await?;
    }
    Ok(())
}
