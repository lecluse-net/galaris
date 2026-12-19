//! Native HTTP composition for scoped account management.

use std::collections::BTreeMap;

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
    capabilities::lock_service,
    management_read as read,
    parameters::{self, GlobalParams, LocalParams, MANAGEMENT_SCOPE, WORK_DELEGATION_SCOPE},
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

const READ: &[&str] = &["CONNECTION_ACCESS", "CONNECTION_EDIT"];
const EDIT: &[&str] = &["CONNECTION_EDIT"];
const PERMISSION: &[&str] = &[
    "PERMISSION_ACCESS",
    "PERMISSION_DECIDE",
    "PERMISSION_REVOKE",
];
const GLOBAL: &[&str] = &["AGENT_MANAGE_ALL"];
const CHAT_CHANNEL: &str = "chat.channel_enabled";
const VOICE_AUTO_ANSWER: &str = "voice.auto_answer";

mod personal;
#[cfg(test)]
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
fn denied(headers: &HeaderMap) -> ApiError {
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
fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}
fn conflict(message: impl Into<String>) -> ApiError {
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
        if self.skip < 0 || !(1..=read::MAX_LIMIT).contains(&self.limit) {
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

#[derive(Serialize)]
struct Identity {
    id: i32,
    service_id: i32,
    agent_id: i32,
    active: bool,
}
impl From<read::Metadata> for Identity {
    fn from(row: read::Metadata) -> Self {
        Self {
            id: row.id,
            service_id: row.service_id,
            agent_id: row.agent_id,
            active: row.active,
        }
    }
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    page: Result<Query<Page>, QueryRejection>,
) -> Result<Json<Vec<Identity>>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, READ).await?;
    let Query(page) = page.map_err(|_| invalid("Invalid connection page"))?;
    let mut tx = state.pool.begin().await?;
    let global = authorize::check_any_in(&mut *tx, &actor, GLOBAL).await?;
    let result = read::page(&mut tx, actor.user.id, global, &[], page.checked()?)
        .await?
        .into_iter()
        .map(Identity::from)
        .collect();
    tx.commit().await?;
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
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    if !authorize::check_any_in(&mut *tx, &actor, READ).await? {
        return Err(denied(&headers));
    }
    let Query(input) = input.map_err(|_| invalid("Invalid connection parameter lookup"))?;
    let global = authorize::check_any_in(&mut *tx, &actor, GLOBAL).await?;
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
    authorize::require_any(&state.pool, &actor, &headers, READ).await?;
    let Query(page) = page.map_err(|_| invalid("Invalid connection page"))?;
    let mut tx = state.pool.begin().await?;
    // Keep ownership, parameter declarations and values in one snapshot.
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    let global = authorize::check_any_in(&mut *tx, &actor, GLOBAL).await?;
    let dialogue = if global {
        Vec::new()
    } else {
        dialogue::human_dialogue_scope(&mut tx, actor.user.id, actor.role_id).await?
    };
    let accounts = read::page(&mut tx, actor.user.id, global, &dialogue, page.checked()?).await?;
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
) -> Result<Json<Vec<Value>>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, READ).await?;
    let mut tx = state.pool.begin().await?;
    let globals = authorize::check_any_in(&mut *tx, &actor, services::READ_PRIVILEGES).await?;
    let result = services::connection_options(&mut tx, globals).await?;
    tx.commit().await?;
    Ok(Json(result))
}

async fn permission_options(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    page: Result<Query<Page>, QueryRejection>,
) -> Result<Json<Vec<Value>>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, PERMISSION).await?;
    let Query(page) = page.map_err(|_| invalid("Invalid connection page"))?;
    let mut tx = state.pool.begin().await?;
    let global = authorize::check_any_in(&mut *tx, &actor, GLOBAL).await?;
    let page = page.checked()?;
    let rows=sqlx::query_as::<_,(i32,i32,i32,bool,String,String,bool,Option<Value>)>(
        "SELECT c.id,c.service_id,c.agent_id,c.active,s.code,s.label,s.can_disable,s.icon FROM public.connections c
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL JOIN public.services s ON s.id=c.service_id
         WHERE c.active AND ($1 OR a.user_id=$2) ORDER BY c.id OFFSET $3 LIMIT $4")
        .bind(global).bind(actor.user.id).bind(page.skip).bind(page.limit).fetch_all(&mut *tx).await?;
    let result=rows.into_iter().map(|(id,service_id,agent_id,active,code,label,can_disable,icon)| json!({
       "id":id,"service_id":service_id,"agent_id":agent_id,"active":active,"service_code":code,
       "service_label":label,"service_can_edit":services::can_edit_service(&code,can_disable),"service_can_disable":can_disable,"service_icon":icon,
    })).collect();
    tx.commit().await?;
    Ok(Json(result))
}

async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<read::Metadata>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, READ).await?;
    let mut tx = state.pool.begin().await?;
    let global = authorize::check_any_in(&mut *tx, &actor, GLOBAL).await?;
    let account = if let Some(account) =
        read::managed_account(&mut tx, i64::from(id), actor.user.id, global).await?
    {
        account
    } else {
        let row = sqlx::query_as::<_, (i32, i32, bool)>(
            "SELECT service_id,agent_id,active FROM public.connections WHERE id=$1 AND agent_id IS NOT NULL",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| missing(&headers))?;
        if !dialogue::lock_human_dialogue_for_role(&mut tx, row.1, actor.user.id, actor.role_id)
            .await?
        {
            return Err(missing(&headers));
        }
        read::Metadata {
            id,
            service_id: row.0,
            agent_id: row.1,
            active: row.2,
            managed: false,
        }
    };
    tx.commit().await?;
    Ok(Json(account))
}

pub(super) async fn read_managed<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
) -> Result<(Transaction<'a, Postgres>, read::Metadata), ApiError> {
    authorize::require_any(&state.pool, actor, headers, READ).await?;
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    let global = authorize::check_any_in(&mut *tx, actor, GLOBAL).await?;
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
    let account = lock_account(&mut tx, id, None, actor, global, headers).await?;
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
    let account = lock_account(&mut tx, id, None, actor, global, headers).await?;
    let configuration = services::connection_configuration(&mut tx, account.service_id)
        .await?
        .ok_or_else(|| missing(headers))?;
    if configuration.code != "console" {
        return Err(invalid("Connection is not an SSH console"));
    }
    if !parameters::definition(&configuration.schema, "private_key").is_some_and(parameters::is_password) {
        return Err(invalid("Console private key is not configured as a secret"));
    }
    store_params(&mut tx, state, id, &configuration, LocalParams::from([("private_key".into(), Some(key))]), false).await?;
    tx.commit().await?;
    Ok(())
}

pub(crate) struct ConsoleProvision<'a> {
    tx: Transaction<'a, Postgres>,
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
        let current: Option<i32> = sqlx::query_scalar(
            "SELECT id FROM public.agents WHERE id=$1 AND code=$2 AND deleted_at IS NULL
             AND agent_driver IN ('internal','claude_embedded') FOR SHARE",
        ).bind(self.agent).bind(&self.code).fetch_optional(&mut *tx).await?;
        if current.is_none() {
            return Ok(None);
        }
        let pending = prepare_console(tx, self.agent, self.code).await?;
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
    lock_agent(&mut tx, agent, actor, global, headers).await?;
    let (agent_code, driver): (String, String) = sqlx::query_as(
        "SELECT code, agent_driver FROM public.agents WHERE id=$1",
    ).bind(agent).fetch_one(&mut *tx).await?;
    if !matches!(driver.as_str(), "internal" | "claude_embedded") {
        return Err(invalid("The selected harness does not support SSH console provisioning"));
    }
    prepare_console(tx, agent, agent_code).await
}

async fn prepare_console(
    mut tx: Transaction<'_, Postgres>,
    agent: i32,
    agent_code: String,
) -> Result<ConsoleProvision<'_>, ApiError> {
    use sqlx::Row as _;
    let service: i32 = sqlx::query_scalar("SELECT id FROM public.services WHERE code='console'")
        .fetch_optional(&mut *tx)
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
    Ok(ConsoleProvision { tx, configuration, connection, agent, agent_code, active_before, before })
}

impl ConsoleProvision<'_> {
    pub(crate) async fn stage(
        &mut self, state: &AppState, values: LocalParams,
    ) -> Result<super::runtime::ConnectionValues, ApiError> {
        store_params(&mut self.tx, state, self.connection, &self.configuration, values, false).await?;
        super::runtime::console_values(&mut self.tx, self.connection, self.agent, false)
            .await?.ok_or_else(ApiError::internal)
    }

    pub(crate) async fn activate(mut self) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE public.connections SET active=true WHERE id=$1")
            .bind(self.connection).execute(&mut *self.tx).await?;
        self.tx.commit().await
    }
}

async fn read_param(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, name)): Path<(i32, String)>,
) -> Result<Json<Value>, ApiError> {
    let (mut tx, account) = read_managed(&state, &actor, &headers, id).await?;
    let parameter: i32 = sqlx::query_scalar(
        "SELECT id FROM public.connection_params WHERE connection_id=$1 AND param_name=$2",
    )
    .bind(id)
    .bind(&name)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| missing(&headers))?;
    let values = read::local_parameters(&mut tx, &[account])
        .await?
        .remove(&id)
        .unwrap_or_default();
    tx.commit().await?;
    Ok(Json(
        json!({"id":parameter,"connection_id":id,"param_name":name,"param_value":values.values.get(&name)}),
    ))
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
    actor.lock_grant(&mut tx, headers, EDIT).await?;
    let global = authorize::lock_any(&mut tx, actor.user.id, actor.role_id, GLOBAL).await?;
    Ok((tx, global))
}

async fn lock_agent(
    tx: &mut Transaction<'_, Postgres>,
    id: i32,
    actor: &Actor,
    global: bool,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    if sqlx::query_scalar::<_,i32>("SELECT id FROM public.agents WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3) FOR SHARE")
        .bind(id).bind(actor.user.id).bind(global).fetch_optional(&mut **tx).await?.is_none() { return Err(missing(headers)); }
    Ok(())
}

pub(super) async fn lock_account(
    tx: &mut Transaction<'_, Postgres>,
    id: i32,
    target_service: Option<i32>,
    actor: &Actor,
    global: bool,
    headers: &HeaderMap,
) -> Result<read::Metadata, ApiError> {
    let initial = read::managed_account(tx, i64::from(id), actor.user.id, global)
        .await?
        .ok_or_else(|| missing(headers))?;
    let mut services = [
        initial.service_id,
        target_service.unwrap_or(initial.service_id),
    ];
    services.sort_unstable();
    for (n, service) in services.into_iter().enumerate() {
        if (n == 0 || services[0] != service) && !lock_service(tx, service).await? {
            return Err(missing(headers));
        }
    }
    let row = sqlx::query_as::<_, (i32, i32, bool)>(
        "SELECT service_id,agent_id,active FROM public.connections WHERE id=$1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| missing(headers))?;
    if row.0 != initial.service_id {
        return Err(conflict("Connection changed concurrently"));
    }
    lock_agent(tx, row.1, actor, global, headers).await?;
    Ok(read::Metadata {
        id,
        service_id: row.0,
        agent_id: row.1,
        active: row.2,
        managed: true,
    })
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

async fn no_duplicate(
    db: &mut PgConnection,
    configuration: &services::ConnectionConfiguration,
    service: i32,
    agent: i32,
    except: Option<i32>,
) -> Result<(), ApiError> {
    if configuration.mail.is_null() && sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM public.connections WHERE service_id=$1 AND agent_id=$2 AND ($3::integer IS NULL OR id<>$3))")
        .bind(service).bind(agent).bind(except).fetch_one(db).await? { return Err(conflict("A connection already exists for this agent and Service")); }
    Ok(())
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

#[derive(Default)]
pub(super) struct StoredParams {
    values: Vec<Value>,
    changed: bool,
    facts: Vec<Fact>,
}

fn scope_change(
    schema: &Value,
    name: &str,
    previous: Option<&str>,
    next: Option<&str>,
) -> Option<Fact> {
    let fact = match name {
        MANAGEMENT_SCOPE => Fact::ConnectionScopeChanged,
        WORK_DELEGATION_SCOPE => Fact::ConnectionDelegationChanged,
        _ => return None,
    };
    let default = schema["params"][name]["default"].as_str();
    (previous.or(default) != next.or(default)).then_some(fact)
}

async fn store_params(
    db: &mut PgConnection,
    state: &AppState,
    id: i32,
    configuration: &services::ConnectionConfiguration,
    params: LocalParams,
    delegated: bool,
) -> Result<StoredParams, ApiError> {
    store_params_in(db,state.encryption.as_deref(),id,configuration,params,delegated).await
}

pub(super) async fn store_params_in(
    db:&mut PgConnection,
    encryption:Option<&crate::core::params::crypto::Encryption>,
    id:i32,
    configuration:&services::ConnectionConfiguration,
    params:LocalParams,
    delegated:bool,
) -> Result<StoredParams, ApiError> {
    let globals: GlobalParams = if configuration.globals.is_null() {
        GlobalParams::new()
    } else {
        serde_json::from_value(configuration.globals.clone()).map_err(|_| ApiError::internal())?
    };
    let before = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT param_name,param_value FROM public.connection_params WHERE connection_id=$1",
    )
    .bind(id)
    .fetch_all(&mut *db)
    .await?
    .into_iter()
    .collect::<BTreeMap<_, _>>();
    let mut bounds = Vec::new();
    if let Some(name) = configuration.calendar["param_map"]["sync_interval_hours"].as_str() {
        bounds.push((name, 1, 8760));
    }
    if let Some(name) = configuration.mail["param_map"]["poll_interval_minutes"].as_str() {
        bounds.push((name, 1, 1440));
    }
    let next = parameters::prepare_local_changes(
        &configuration.schema,
        &globals,
        &before,
        params,
        delegated,
        &bounds,
        encryption,
    )
    .map_err(invalid)?;
    let (mut sanitized, _) = parameters::public_locals(
        &configuration.schema,
        next.clone(),
        encryption,
    );
    let mut saved = StoredParams::default();
    for (name, value) in next {
        let previous = before.get(&name);
        let old = previous.and_then(Option::as_deref);
        if previous.is_none()
            || !parameters::same_value(&configuration.schema, &name, old, value.as_deref(), encryption)
        {
            saved.changed = true;
            saved.facts.extend(scope_change(&configuration.schema, &name, old, value.as_deref()));
        }
        let parameter:i32=sqlx::query_scalar("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,$2,$3)
           ON CONFLICT(connection_id,param_name) DO UPDATE SET param_value=EXCLUDED.param_value RETURNING id")
          .bind(id).bind(&name).bind(value).fetch_one(&mut *db).await?;
        saved.values.push(json!({"id":parameter,"connection_id":id,"param_name":name,"param_value":sanitized.remove(&name).flatten()}));
    }
    Ok(saved)
}

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(body): Json<Create>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (mut tx, global) = begin_write(&state, &actor, &headers).await?;
    if !lock_service(&mut tx, body.service_id).await? {
        return Err(missing(&headers));
    }
    let agent_id = match (body.agent_id, body.user_id) {
        (Some(agent), None) => agent,
        (None, Some(user)) => {
            if !personal::lock_owner(&mut tx, &actor, user).await? {
                return Err(denied(&headers));
            }
            return personal::create(tx, &state, body, user, &headers).await;
        }
        _ => return Err(invalid("Exactly one connection owner is required")),
    };
    lock_agent(&mut tx, agent_id, &actor, global, &headers).await?;
    let cfg = services::connection_configuration(&mut tx, body.service_id)
        .await?
        .ok_or_else(|| missing(&headers))?;
    editable(&cfg, None, &headers)?;
    no_duplicate(&mut tx, &cfg, body.service_id, agent_id, None).await?;
    let id=sqlx::query_scalar("INSERT INTO public.connections(service_id,agent_id,active,singleton_key) VALUES($1,$2,$3,$4) RETURNING id")
        .bind(body.service_id).bind(agent_id).bind(body.active).bind(cfg.mail.is_null().then_some(0i32)).fetch_one(&mut *tx).await?;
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
    let existing = lock_account(&mut tx, id, body.service_id, &actor, global, &headers).await?;
    let old_cfg = services::connection_configuration(&mut tx, existing.service_id)
        .await?
        .ok_or_else(|| missing(&headers))?;
    let service_id = body.service_id.unwrap_or(existing.service_id);
    let agent_id = body.agent_id.unwrap_or(existing.agent_id);
    let active = body.active.unwrap_or(existing.active);
    let moved = service_id != existing.service_id || agent_id != existing.agent_id;
    editable(
        &old_cfg,
        if moved || active != existing.active {
            None
        } else {
            body.params.as_ref()
        },
        &headers,
    )?;
    lock_agent(&mut tx, agent_id, &actor, global, &headers).await?;
    let cfg = services::connection_configuration(&mut tx, service_id)
        .await?
        .ok_or_else(|| missing(&headers))?;
    if service_id != existing.service_id {
        editable(&cfg, None, &headers)?;
    }
    if moved {
        let scope:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.connection_params WHERE connection_id=$1 AND param_name=ANY($2))")
           .bind(id).bind([MANAGEMENT_SCOPE, WORK_DELEGATION_SCOPE].as_slice()).fetch_one(&mut *tx).await?;
        if scope {
            actor.require_web_session(&headers)?;
            if !global {
                return Err(denied(&headers));
            }
        }
        no_duplicate(&mut tx, &cfg, service_id, agent_id, Some(id)).await?;
    }
    sqlx::query("UPDATE public.connections SET service_id=$2,agent_id=$3,active=$4,singleton_key=$5 WHERE id=$1")
       .bind(id).bind(service_id).bind(agent_id).bind(active).bind(cfg.mail.is_null().then_some(0i32)).execute(&mut *tx).await?;
    let mut facts = Vec::new();
    if let Some(params) = body.params {
        let delegated = delegation_authorized(&params, &actor, global, &headers)?;
        let saved = store_params(&mut tx, &state, id, &cfg, params, delegated).await?;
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
    events::commit(tx, facts).await?;
    Box::pin(super::refresh::after_change(&state, &[existing.agent_id, agent_id])).await;
    Ok(Json(Identity {
        id,
        service_id,
        agent_id,
        active,
    }))
}

async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    let (mut tx, global) = begin_write(&state, &actor, &headers).await?;
    let existing = lock_account(&mut tx, id, None, &actor, global, &headers).await?;
    let cfg = services::connection_configuration(&mut tx, existing.service_id)
        .await?
        .ok_or_else(|| missing(&headers))?;
    editable(&cfg, None, &headers)?;
    sqlx::query("DELETE FROM public.connections WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|error| {
            if error
                .as_database_error()
                .is_some_and(|cause| cause.is_foreign_key_violation())
            {
                conflict("The connection is used by existing resources")
            } else {
                error.into()
            }
        })?;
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
    existing_name: Option<&str>,
    event: Fact,
) -> Result<Vec<Value>, ApiError> {
    let (mut tx, global) = begin_write(state, actor, headers).await?;
    let account = lock_account(&mut tx, id, None, actor, global, headers).await?;
    let cfg = services::connection_configuration(&mut tx, account.service_id)
        .await?
        .ok_or_else(|| missing(headers))?;
    let delegated = delegation_authorized(&params, actor, global, headers)?;
    editable(&cfg, Some(&params), headers)?;
    if let Some(name)=existing_name && !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM public.connection_params WHERE connection_id=$1 AND param_name=$2)")
        .bind(id).bind(name).fetch_one(&mut *tx).await? { return Err(missing(headers)); }
    let mut saved = store_params(&mut tx, state, id, &cfg, params, delegated).await?;
    if saved.changed {
        saved.facts.push(event);
    }
    events::commit(tx, saved.facts).await?;
    Box::pin(super::refresh::after_change(state, &[account.agent_id])).await;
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
        None,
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
        Json(set_params(&state, &actor, &headers, id, body.params, None, Fact::ConnectionParametersUpdated).await?),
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
        LocalParams::from([(name.clone(), body.param_value)]),
        Some(&name),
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
    let account = lock_account(&mut tx, id, None, &actor, global, &headers).await?;
    let cfg = services::connection_configuration(&mut tx, account.service_id)
        .await?
        .ok_or_else(|| missing(&headers))?;
    let params = LocalParams::from([(name.clone(), None)]);
    delegation_authorized(&params, &actor, global, &headers)?;
    editable(&cfg, Some(&params), &headers)?;
    let previous: Option<String> = sqlx::query_scalar(
        "DELETE FROM public.connection_params WHERE connection_id=$1 AND param_name=$2 RETURNING param_value",
    )
    .bind(id)
    .bind(&name)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| missing(&headers))?;
    let mut facts = vec![Fact::ConnectionParameterRemoved];
    facts.extend(scope_change(&cfg.schema, &name, previous.as_deref(), None));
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
    let account = lock_account(&mut tx, id, None, actor, global, headers).await?;
    if !account.active {
        return Err(invalid("An active connection is required"));
    }
    let cfg = services::connection_configuration(&mut tx, account.service_id)
        .await?
        .ok_or_else(|| missing(headers))?;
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
    events::commit(tx, saved.facts).await?;
    Box::pin(super::refresh::after_change(state, &[account.agent_id])).await;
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
    let account = lock_account(&mut tx, id, None, &actor, global, &headers).await?;
    let cfg = services::connection_configuration(&mut tx, account.service_id)
        .await?
        .ok_or_else(|| missing(&headers))?;
    if cfg.code != "chat" {
        return Err(invalid("Voice auto-answer requires a Chat connection"));
    }
    // The account lock serializes writers. The subquery reads the pre-write
    // snapshot, where a missing opt-in is equivalent to false.
    let previous: bool = sqlx::query_scalar(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,$2,$3)
         ON CONFLICT (connection_id,param_name) DO UPDATE SET param_value=EXCLUDED.param_value
         RETURNING EXISTS(SELECT FROM public.connection_params AS prior
                          WHERE prior.connection_id=$1 AND prior.param_name=$2 AND prior.param_value='true')",
    )
    .bind(id)
    .bind(VOICE_AUTO_ANSWER)
    .bind(body.enabled.to_string())
    .fetch_one(&mut *tx)
    .await?;
    Fact::ConnectionAutoAnswerChanged.commit_if(tx, previous != body.enabled).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Only called with the managed Console account already locked and after a
/// legacy editor's uninstaller confirms retirement.
pub(crate) async fn clear_legacy_console_editor(
    tx: &mut Transaction<'_, Postgres>,
    connection: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM public.connection_params
                 WHERE connection_id=$1 AND param_name IN ('code_runtime_port','code_runtime_token')")
        .bind(connection).execute(&mut **tx).await?;
    Ok(())
}
