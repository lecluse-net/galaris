//! Human administration diagnostics. Resolve credentials from a single snapshot,
//! then release the database connection before contacting the remote service.
use axum::{
    Json, Router,
    extract::{Path, State},
    http::HeaderMap,
    routing::post,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, types::Json as SqlJson};

use super::{
    management_read::{Metadata, READ_PRIVILEGES},
    parameters::LocalParams,
    runtime::ConnectionValues,
};
use crate::{
    app::services::{
        external_mcp::{self, Inventory},
        management_read::connection_configuration,
    },
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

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

async fn test_saved(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    actor.require_web_session(&headers)?;
    authorize::require_any(&state.pool, &actor, &headers, READ_PRIVILEGES).await?;
    if let Some((service, mail, calendar, files, carddav)) =
        sqlx::query_as::<_, (i32, bool, bool, bool, bool)>(
            "SELECT s.id,coalesce(jsonb_typeof(s.mail_config)='object',false),
            coalesce(jsonb_typeof(s.calendar_config)='object',false),
            coalesce(jsonb_typeof(s.file_share_config)='object',false),
            coalesce(jsonb_typeof(s.carddav_config)='object',false)
         FROM connections c JOIN services s ON s.id=c.service_id WHERE c.id=$1 AND c.user_id=$2",
        )
        .bind(id)
        .bind(actor.user.id)
        .fetch_optional(&state.pool)
        .await?
    {
        let mut checks = Vec::new();
        let mut status = "unsupported";
        for (protocol, enabled) in [
            ("mail", mail),
            ("calendar", calendar),
            ("file_share", files),
            ("carddav", carddav),
        ] {
            if !enabled {
                continue;
            }
            let probe = async {
                match protocol {
                    "calendar" => crate::app::calendar::test_saved_connection(&state, id).await,
                    "file_share" => crate::app::file_share::test_saved_connection(&state, id).await,
                    "mail" => crate::bridge::mail::test_personal(&state, id, actor.user.id).await,
                    "carddav" => crate::app::contact::test_carddav(&state, &actor, id).await,
                    _ => None,
                }
            };
            let ok = matches!(
                tokio::time::timeout(std::time::Duration::from_secs(30), probe).await,
                Ok(Some(true))
            );
            if !ok {
                status = "error"
            } else if status != "error" {
                status = "success"
            }
            checks.push(
                json!({"protocol":protocol,"status":if ok{"success"}else{"error"},
                "message":if ok{""}else{check_failure(&headers)}}),
            );
        }
        let mut tx = state.pool.begin().await?;
        actor.lock_grant(&mut tx, &headers, READ_PRIVILEGES).await?;
        sqlx::query(
            "SELECT id FROM connections WHERE id=$1 AND user_id=$2 AND service_id=$3 FOR SHARE",
        )
        .bind(id)
        .bind(actor.user.id)
        .bind(service)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| super::administration::missing(&headers))?;
        tx.commit().await?;
        return Ok(Json(json!({"status":status,"checks":checks})));
    }
    let (mut tx, account) =
        super::administration::read_managed(&state, &actor, &headers, id).await?;
    let (code, mcp, mut protocols) = sqlx::query_as::<_, (String,bool,Vec<String>)>(
        "SELECT code,coalesce(mcp_config <> 'null'::jsonb,false),
        array_remove(ARRAY[
          CASE WHEN mail_config <> 'null'::jsonb THEN 'mail' END,
          CASE WHEN carddav_config <> 'null'::jsonb THEN 'carddav' END,
          CASE WHEN calendar_config <> 'null'::jsonb THEN 'calendar' END,
          CASE WHEN rest_config <> 'null'::jsonb THEN 'rest' END,
          CASE WHEN file_share_config <> 'null'::jsonb AND NOT
            (coalesce(mail_config <> 'null'::jsonb,false) AND coalesce(file_share_config->>'service','')='mail')
            THEN 'file_share' END,
          CASE WHEN messenger_config <> 'null'::jsonb AND NOT
            (coalesce(mail_config <> 'null'::jsonb,false) AND coalesce(messenger_config->>'service','')='mail')
            THEN 'messenger' END,
          CASE WHEN listener_config <> 'null'::jsonb THEN 'listener' END
        ],NULL) FROM public.services WHERE id=$1",
    ).bind(account.service_id).fetch_one(&mut *tx).await?;
    if code == "console" {
        protocols = vec![code.clone()];
    }
    let target = if mcp {
        saved(&mut tx, &state, &account).await?
    } else {
        None
    };
    tx.commit().await?;
    let mut checks = Vec::new();
    let mut status = "success";
    if mcp {
        let success = match &target {
            Some(target) => target.list(&state.pool, false).await.is_some(),
            None => false,
        };
        let (mut tx, current) =
            super::administration::read_managed(&state, &actor, &headers, id).await?;
        if current.service_id != account.service_id
            || current.agent_id != account.agent_id
            || (success && saved(&mut tx, &state, &current).await? != target)
        {
            return Err(super::administration::missing(&headers));
        }
        tx.commit().await?;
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
    if !mcp && protocols.is_empty() {
        protocols.push("internal".into());
    }
    for protocol in protocols {
        let probe = async {
            match protocol.as_str() {
                "console" => {
                    let values = super::managed_console(&state, &actor, &headers, id)
                        .await
                        .ok()?;
                    crate::app::console::test_saved_connection(&state, id, &values).await
                }
                "mail" => Some(
                    crate::bridge::mail::test_saved_connection(&state, &actor, &headers, id)
                        .await
                        .is_ok(),
                ),
                "messenger" if account.active => {
                    crate::app::messenger::test_saved_connection(&state, id).await
                }
                "carddav" => crate::app::contact::test_carddav(&state, &actor, id).await,
                "calendar" => crate::app::calendar::test_saved_connection(&state, id).await,
                "file_share" => crate::app::file_share::test_saved_connection(&state, id).await,
                "internal"
                    if crate::app::services::inventory_router::definitions()
                        .iter()
                        .any(|d| d.service == code) =>
                {
                    Some(true)
                }
                _ => None,
            }
        };
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(30), probe)
            .await
            .unwrap_or(Some(false));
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
    let (tx, current) =
        super::administration::read_managed(&state, &actor, &headers, id).await?;
    if current.service_id != account.service_id
        || current.agent_id != account.agent_id
        || current.active != account.active
    {
        return Err(super::administration::missing(&headers));
    }
    tx.commit().await?;
    Ok(Json(json!({"status":status,"checks":checks})))
}

pub(crate) async fn saved(
    db: &mut PgConnection,
    state: &AppState,
    account: &Metadata,
) -> Result<Option<Inventory>, ApiError> {
    let locals: SqlJson<LocalParams> = sqlx::query_scalar(
        "SELECT coalesce(jsonb_object_agg(param_name,param_value),'{}'::jsonb)
         FROM public.connection_params WHERE connection_id=$1",
    )
    .bind(account.id)
    .fetch_one(&mut *db)
    .await?;
    prepare(
        db,
        state,
        account.service_id,
        Some((account.id, account.agent_id)),
        locals.0,
    )
    .await
}

pub(crate) async fn prepare(
    db: &mut PgConnection,
    state: &AppState,
    service: i32,
    saved: Option<(i32, i32)>,
    locals: LocalParams,
) -> Result<Option<Inventory>, ApiError> {
    let Some(settings) = connection_configuration(db, service).await? else {
        return Ok(None);
    };
    let values = ConnectionValues::diagnostic(settings, locals)?;
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    Ok(external_mcp::inventory(db, key, service, saved, &values).await?)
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
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let mcp = sqlx::query_scalar::<_, bool>(
        "SELECT coalesce(jsonb_typeof(mcp_config)='object',false) FROM public.services WHERE id=$1",
    )
    .bind(input.service_id)
    .fetch_optional(&mut *tx)
    .await?;
    if mcp != Some(true) {
        let template = if mcp.is_none() {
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
    let target = prepare(&mut tx, &state, input.service_id, None, input.params).await?;
    tx.commit().await?;
    let rows = match target {
        Some(target) => target.public_list(&state.pool, false).await,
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
