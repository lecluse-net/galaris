//! Human administration diagnostics. Resolve credentials from a single snapshot,
//! then release the database connection before contacting the remote service.
use crate::core::authorize::ActorGrants as _;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::HeaderMap,
    routing::post,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, Row, postgres::PgRow, types::Json as SqlJson};
use std::collections::BTreeMap;

use super::{
    management_read::{Metadata, READ_PRIVILEGES},
    parameters::LocalParams,
    runtime::ConnectionValues,
};
use crate::{
    app::connection::{capabilities::Kind, catalogue::{CONNECTION_COLUMNS, catalogue}},
    core::{
        authorize,
        events::{Reply, Request},
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

/// Read-only administration probe. This type cannot authorize a tool call.
#[derive(PartialEq, Eq)]
pub struct Inventory {
    pub service: i32,
    pub protected: Vec<String>,
    pub legacy_sse: bool,
    pub grant: Option<crate::app::connection::mcp_oauth::Lease>,
    pub url: reqwest::Url,
    pub headers: HeaderMap,
}

impl Inventory {
    pub fn safe_metadata(&self, text: &str) -> bool {
        !self
            .protected
            .iter()
            .any(|secret| !secret.is_empty() && text.contains(secret))
    }
}

type Rows = Vec<(Kind, String, String)>;

pub enum Check {
    Reachable,
    PublicTools,
    PublicCapabilities,
}

pub static CONNECTION_TEST: Request<
    for<'a> fn((&'a sqlx::PgPool, &'a Inventory, Check)) -> Reply<'a, Option<Rows>>,
> = Request::new("connection.mcp_test_requested");

pub(super) async fn probe(
    pool: &sqlx::PgPool, target: &Inventory, check: Check,
) -> Result<Option<Rows>, ApiError> {
    CONNECTION_TEST.emit((pool, target, check)).await.map_err(|_| ApiError::internal())
}

// Request only the context required by each diagnostic. Never broadcast credentials.
type AccountTest = Request<for<'a> fn((&'a AppState, i32)) -> Reply<'a, Option<bool>>>;
pub static CALENDAR: AccountTest = Request::new("connection.calendar_test_requested");
pub static FILE_SHARE: AccountTest = Request::new("connection.file_share_test_requested");
pub static MESSENGER: AccountTest = Request::new("connection.messenger_test_requested");
pub static CARDDAV: Request<
    for<'a> fn((&'a AppState, &'a Actor, i32)) -> Reply<'a, Option<bool>>,
> = Request::new("connection.carddav_test_requested");
pub static MAIL: Request<
    for<'a> fn((&'a AppState, &'a Actor, &'a HeaderMap, i32, MailOwner)) -> Reply<'a, Option<bool>>,
> = Request::new("connection.mail_test_requested");
pub static CONSOLE: Request<
    for<'a> fn((&'a AppState, i32, &'a ConnectionValues)) -> Reply<'a, Option<bool>>,
> = Request::new("connection.console_test_requested");

#[derive(Clone, Copy)]
pub enum MailOwner {
    Personal,
    Agent,
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/connections/test-mcp-tools", post(preview))
        .route("/api/connections/{id}/test", post(test_saved))
}

fn check_failure(headers: &HeaderMap) -> &'static str {
    localized(
        headers,
        [
            "Connection failed. Check the settings, credentials and service availability.",
            "Échec de connexion. Vérifiez les paramètres, les identifiants et la disponibilité du service.",
            "连接失败。请检查设置、凭据和服务可用性。",
        ],
    )
}

#[derive(sqlx::FromRow)]
struct Probe {
    service_id: i32,
    agent_id: Option<i32>,
    active: bool,
    service_code: String,
    mcp: bool,
    protocols: Vec<String>,
}

impl Probe {
    /// Select credentials only for an authorized MCP probe. All other
    /// adapters receive a protocol name and perform their own live binding.
    async fn select(
        state: &AppState,
        actor: &Actor,
        headers: &HeaderMap,
        id: i32,
    ) -> Result<(Self, Option<Inventory>), ApiError> {
        let mut tx = state.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ").await?;
        let global = super::administration::account_scope(&mut *tx, actor, headers, READ_PRIVILEGES).await?;
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT c.service_id,c.agent_id,c.active,s.code AS service_code,
              target.code IS NOT NULL AS mcp,target.*,
              array_remove(CASE
                WHEN c.user_id IS NOT NULL THEN ARRAY[
                    CASE WHEN jsonb_typeof(s.mail_config)='object' THEN 'mail' END,
                    CASE WHEN jsonb_typeof(s.calendar_config)='object' THEN 'calendar' END,
                    CASE WHEN jsonb_typeof(s.file_share_config)='object' THEN 'file_share' END,
                    CASE WHEN jsonb_typeof(s.carddav_config)='object' THEN 'carddav' END]
                WHEN s.code='console' THEN ARRAY['console']
                ELSE ARRAY[
                    CASE WHEN s.mail_config <> 'null'::jsonb THEN 'mail' END,
                    CASE WHEN s.carddav_config <> 'null'::jsonb THEN 'carddav' END,
                    CASE WHEN s.calendar_config <> 'null'::jsonb THEN 'calendar' END,
                    CASE WHEN s.rest_config <> 'null'::jsonb THEN 'rest' END,
                    CASE WHEN s.file_share_config <> 'null'::jsonb AND NOT
                      (coalesce(s.mail_config <> 'null'::jsonb,false) AND coalesce(s.file_share_config->>'service','')='mail')
                      THEN 'file_share' END,
                    CASE WHEN s.messenger_config <> 'null'::jsonb AND NOT
                      (coalesce(s.mail_config <> 'null'::jsonb,false) AND coalesce(s.messenger_config->>'service','')='mail')
                      THEN 'messenger' END,
                    CASE WHEN s.listener_config <> 'null'::jsonb THEN 'listener' END]
              END,NULL) AS protocols
             FROM public.connections c JOIN public.services s ON s.id=c.service_id
             LEFT JOIN LATERAL (
                SELECT {CONNECTION_COLUMNS},can_disable,global_params,
                    coalesce((SELECT jsonb_object_agg(p.param_name,p.param_value)
                              FROM public.connection_params p WHERE p.connection_id=c.id),'{{}}') AS locals
                WHERE c.agent_id IS NOT NULL AND s.mcp_config <> 'null'::jsonb
             ) target ON true
             WHERE c.id=$1 AND (c.user_id=$2 OR EXISTS (
                SELECT FROM public.agents a WHERE a.id=c.agent_id
                  AND ($3 OR (a.user_id=$2 AND a.deleted_at IS NULL))))"
        )))
        .bind(id)
        .bind(actor.user.id)
        .bind(global)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| super::administration::missing(headers))?;
        let probe = Self::from_row(&row)?;
        let target = if let (true, Some(agent)) = (probe.mcp, probe.agent_id) {
            let SqlJson(locals) = row.try_get("locals")?;
            inventory(&mut tx, state, probe.service_id, Some((id, agent)), locals, &row).await?
        } else {
            None
        };
        tx.commit().await?;
        Ok((probe, target))
    }

    /// Check the exact original authorization again after provider I/O.
    /// Successful MCP requests additionally bind to the original credentials.
    async fn recheck(
        &self,
        state: &AppState,
        actor: &Actor,
        headers: &HeaderMap,
        id: i32,
        verified: Option<&Inventory>,
    ) -> Result<(), ApiError> {
        if let Some(agent) = self.agent_id {
            let (mut tx, current) = super::administration::read_managed(state, actor, headers, id).await?;
            if current.service_id != self.service_id
                || current.agent_id != agent
                || current.active != self.active
                || (verified.is_some() && saved(&mut tx, state, &current).await?.as_ref() != verified)
            {
                return Err(super::administration::missing(headers));
            }
            tx.commit().await?;
        } else {
            let mut tx = state.pool.begin().await?;
            actor.lock_grant(&mut tx, headers, READ_PRIVILEGES).await?;
            sqlx::query(
                "SELECT id FROM public.connections WHERE id=$1 AND user_id=$2 AND service_id=$3 FOR SHARE",
            )
            .bind(id)
            .bind(actor.user.id)
            .bind(self.service_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| super::administration::missing(headers))?;
            tx.commit().await?;
        }
        Ok(())
    }
}

async fn test_saved(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    actor.require_web_session(&headers)?;
    let (mut account, target) = Probe::select(&state, &actor, &headers, id).await?;
    let personal = account.agent_id.is_none();
    let mut checks = Vec::new();
    let mut status = if personal { "unsupported" } else { "success" };
    if !personal && account.mcp {
        let success = match &target {
            Some(target) => probe(&state.pool, target, Check::Reachable).await?.is_some(),
            None => false,
        };
        let verified = target.as_ref().filter(|_| success);
        account.recheck(&state, &actor, &headers, id, verified).await?;
        let message = if success {
            localized(
                &headers,
                [
                    "Connection verified with the saved credentials.",
                    "Connexion vérifiée avec les identifiants enregistrés.",
                    "已验证保存的连接凭证。",
                ],
            )
        } else {
            status = "error";
            check_failure(&headers)
        };
        checks.push(json!({"protocol":"mcp","status":status,"message":message}));
    }
    if !personal && !account.mcp && account.protocols.is_empty() {
        account.protocols.push("internal".into());
    }
    for protocol in &account.protocols {
        let probe = async {
            match protocol.as_str() {
                "console" if !personal => {
                    let Ok(values) = super::managed_console(&state, &actor, &headers, id).await else {
                        return Ok(None);
                    };
                    CONSOLE.emit((&state, id, &values)).await
                }
                "mail" => {
                    let owner = if personal { MailOwner::Personal } else { MailOwner::Agent };
                    MAIL.emit((&state, &actor, &headers, id, owner)).await
                }
                "messenger" if !personal && account.active => MESSENGER.emit((&state, id)).await,
                "carddav" => CARDDAV.emit((&state, &actor, id)).await,
                "calendar" => CALENDAR.emit((&state, id)).await,
                "file_share" => FILE_SHARE.emit((&state, id)).await,
                "internal" if !personal && (catalogue().internal)(&account.service_code) => Ok(Some(true)),
                _ => Ok(None),
            }
        };
        let outcome = crate::core::settings::remote_control(30, probe)
            .await
            .unwrap_or(Ok(Some(false)))
            .map_err(|_| ApiError::internal())?;
        if personal {
            let ok = outcome == Some(true);
            if !ok {
                status = "error";
            } else if status != "error" {
                status = "success";
            }
            checks.push(json!({
                "protocol":protocol, "status":if ok{"success"}else{"error"},
                "message":if ok{""}else{check_failure(&headers)}
            }));
            continue;
        }
        let (result, message) = match outcome {
            Some(true) if protocol == "internal" => (
                "success",
                localized(
                    &headers,
                    [
                        "The internal service functions are available. No external service was tested.",
                        "Les fonctions du service interne sont disponibles. Aucun service externe n’a été testé.",
                        "内部服务功能可用。",
                    ],
                ),
            ),
            Some(true) => (
                "success",
                localized(
                    &headers,
                    [
                        "Connection verified with the saved credentials.",
                        "Connexion vérifiée avec les identifiants enregistrés.",
                        "已验证保存的连接凭证。",
                    ],
                ),
            ),
            Some(false) => ("error", check_failure(&headers)),
            None if protocol == "messenger" && !account.active => (
                "unsupported",
                localized(
                    &headers,
                    [
                        "Activate the connection to test this messaging protocol.",
                        "Activez la connexion pour tester ce protocole de messagerie.",
                        "连接未启用。",
                    ],
                ),
            ),
            None => (
                "unsupported",
                localized(
                    &headers,
                    [
                        "This protocol has no automatic connection check. Its availability could not be verified.",
                        "Ce protocole ne possède pas de test automatique. Sa disponibilité n’a pas pu être vérifiée.",
                        "此协议无自动检查。",
                    ],
                ),
            ),
        };
        if result == "error" || status == "success" {
            status = result
        }
        checks.push(json!({"protocol":protocol,"status":result,"message":message}));
    }
    if personal || !account.protocols.is_empty() {
        account.recheck(&state, &actor, &headers, id, None).await?;
    }
    Ok(Json(json!({"status":status,"checks":checks})))
}

pub async fn saved(
    db: &mut PgConnection,
    state: &AppState,
    account: &Metadata,
) -> Result<Option<Inventory>, ApiError> {
    Ok(saved_many(db, state, std::slice::from_ref(account))
        .await?
        .remove(&account.id))
}

/// Resolve the exact authorized accounts in one snapshot. Keep projected
/// rows in bounded batches and never carry settings into a later request.
/// OAuth leases still require a fresh lock on their individual grants.
pub async fn saved_many(
    db: &mut PgConnection,
    state: &AppState,
    accounts: &[Metadata],
) -> Result<BTreeMap<i32, Inventory>, ApiError> {
    let mut inventories = BTreeMap::new();
    for batch in accounts.chunks(64) {
        let mut ids = Vec::new();
        let mut agents = Vec::new();
        let mut services = Vec::new();
        let mut active = Vec::new();
        for account in batch.iter().filter(|account| account.managed) {
            ids.push(account.id);
            agents.push(account.agent_id);
            services.push(account.service_id);
            active.push(account.active);
        }
        if ids.is_empty() {
            continue;
        }
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT c.id,c.agent_id,c.service_id,{CONNECTION_COLUMNS},can_disable,global_params,
                    coalesce((SELECT jsonb_object_agg(p.param_name,p.param_value)
                              FROM public.connection_params p WHERE p.connection_id=c.id),'{{}}') AS locals
             FROM unnest($1::int[],$2::int[],$3::int[],$4::bool[]) r(account,agent,service,enabled)
             JOIN public.connections c ON c.id=r.account AND c.agent_id=r.agent
               AND c.service_id=r.service AND c.active=r.enabled
             JOIN public.services s ON s.id=c.service_id ORDER BY c.id"
        )))
        .bind(ids)
        .bind(agents)
        .bind(services)
        .bind(active)
        .fetch_all(&mut *db)
        .await?;
        for row in rows {
            let id = row.try_get("id")?;
            let saved = Some((id, row.try_get("agent_id")?));
            let SqlJson(locals) = row.try_get("locals")?;
            let service = row.try_get("service_id")?;
            if let Some(target) = inventory(db, state, service, saved, locals, &row).await? {
                inventories.insert(id, target);
            }
        }
    }
    Ok(inventories)
}

async fn service_row(db: &mut PgConnection, service: i32) -> Result<Option<PgRow>, sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {CONNECTION_COLUMNS},can_disable,global_params FROM public.services WHERE id=$1"
    )))
    .bind(service)
    .fetch_optional(db)
    .await
}

pub async fn prepare(
    db: &mut PgConnection,
    state: &AppState,
    service: i32,
    saved: Option<(i32, i32)>,
    locals: LocalParams,
) -> Result<Option<Inventory>, ApiError> {
    let Some(row) = service_row(db, service).await? else {
        return Ok(None);
    };
    inventory(db, state, service, saved, locals, &row).await
}

async fn inventory(
    db: &mut PgConnection,
    state: &AppState,
    service: i32,
    saved: Option<(i32, i32)>,
    locals: LocalParams,
    row: &PgRow,
) -> Result<Option<Inventory>, ApiError> {
    let source = row.try_get::<Option<Value>, _>("mcp_config")?.unwrap_or_default();
    let settings = (catalogue().from_row)(row)?;
    let values = ConnectionValues::configured(settings.schema, settings.globals, locals)?;
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    Ok((catalogue().inventory)(db, key, service, saved, &values, &source).await?)
}

#[derive(Deserialize)]
struct Preview {
    service_id: i32,
    #[serde(default)]
    params: LocalParams,
}

async fn preview(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(input): Json<Preview>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, READ_PRIVILEGES).await?;
    let mut tx = state.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY").await?;
    let row = service_row(&mut tx, input.service_id).await?;
    let mcp = row.as_ref().map(|row| row.try_get::<Option<Value>, _>("mcp_config"))
        .transpose()?.flatten();
    if !mcp.is_some_and(|source| source.is_object()) {
        let template = if row.is_none() {
            localized(
                &headers,
                [
                    "Service {} not found",
                    "Service {} introuvable",
                    "找不到服务 {}",
                ],
            )
        } else {
            localized(
                &headers,
                [
                    "Service {} has no MCP configuration",
                    "Le service {} ne possède aucune configuration MCP",
                    "服务 {} 没有 MCP 配置",
                ],
            )
        };
        let message = template.replace("{}", &input.service_id.to_string());
        return Ok(Json(json!({"success":false,"message":message,"tools":[]})));
    }
    let target = inventory(
        &mut tx,
        &state,
        input.service_id,
        None,
        input.params,
        &row.ok_or_else(ApiError::internal)?,
    )
    .await?;
    tx.commit().await?;
    let rows = match target {
        Some(target) => probe(&state.pool, &target, Check::PublicTools).await?,
        None => None,
    };
    authorize::require_any(&state.pool, &actor, &headers, READ_PRIVILEGES).await?;
    let Some(rows) = rows else {
        let message = localized(
            &headers,
            [
                "The external service could not be reached",
                "Le service externe n’a pas pu être joint",
                "无法连接外部服务",
            ],
        );
        return Ok(Json(json!({"success":false,"message":message,"tools":[]})));
    };
    let tools: Vec<_> = rows
        .into_iter()
        .map(|(_, name, description)| {
            json!({
                "name":name,"description":description
            })
        })
        .collect();
    let message = format!(
        "{} {}",
        tools.len(),
        localized(
            &headers,
            ["tool(s) available", "outil(s) disponible(s)", "个可用工具"]
        )
    );
    Ok(Json(
        json!({"success":true,"message":message,"tools":tools}),
    ))
}
