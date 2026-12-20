use super::super::{
    catalog_validation, configuration_fields,
    definition_update::{Outcome, Rejection, create_locked},
    management_read,
};
use super::*;
use crate::{
    app::connection::capabilities::lock_service,
    core::{authorize, user::Actor},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use regex::Regex;
use sqlx::{Acquire, Postgres, Transaction};
use std::sync::LazyLock;
use unicode_normalization::{UnicodeNormalization, char::canonical_combining_class};

#[derive(Deserialize)]
pub(super) struct Registration {
    pub(super) relay: Uuid,
    pub(super) label: String,
}

pub(super) fn service_code(label: &str) -> Option<String> {
    static SEPARATOR: LazyLock<Regex> = LazyLock::new(|| Regex::new("[^A-Za-z0-9_-]+").unwrap());
    let name: String = label
        .nfkd()
        .filter(|c| canonical_combining_class(*c) == 0)
        .collect();
    let mut code = SEPARATOR.replace_all(name.trim(), "_").into_owned();
    code.truncate(100);
    if code != label {
        code = code.trim_matches('_').to_owned();
    }
    let lower = code.to_ascii_lowercase();
    if label.contains('\0')
        || !code.bytes().any(|b| b.is_ascii_alphanumeric())
        || !management_read::can_edit_service(&lower, true)
        || configuration_fields::reserved_external_code(&lower)
        || catalog_validation::validate(&json!({"code":code,"label":label})).is_err()
    {
        return None;
    }
    Some(code)
}

fn denied() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Invalid desktop registration")
}
fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid desktop Service name",
    )
}

pub(super) async fn register(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(data): Json<Registration>,
) -> Result<Json<Value>, ApiError> {
    register_device(&state, &actor, &headers, data).await
}

pub(super) async fn register_device(
    state: &AppState, actor: &Actor, headers: &HeaderMap, data: Registration,
) -> Result<Json<Value>, ApiError> {
    actor.require_web_session(headers)?;
    let token = credential(headers, DESKTOP).map_err(|_| denied())?;
    if !(1..=120).contains(&data.label.chars().count()) {
        return Err(invalid());
    }
    let mut tx = state.pool.begin().await?;
    actor.lock_web_session(&mut tx, headers).await?;
    if actor.role_id.is_none()
        || !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["SERVICE_EDIT"]).await?
    {
        return Err(denied());
    }
    let relay = data.relay;
    let url = format!("http://127.0.0.1:8000/api/services/desktop-mcp/{relay}/mcp");
    // Reserve this identity even before its first persistent row exists.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('desktop-mcp:'||$1::uuid::text,0))")
        .bind(relay)
        .execute(&mut *tx)
        .await?;
    let existing: Option<(i32, String)> =
        sqlx::query_as("SELECT service_id,desktop_digest FROM desktop_mcp_relays WHERE id=$1")
            .bind(relay)
            .fetch_optional(&mut *tx)
            .await?;
    let (id, changed) = if let Some((id, stored)) = existing {
        if !matches_digest(&stored, &token) || !lock_service(&mut tx, id).await? {
            return Err(denied());
        }
        (id, rename_legacy(&mut tx, id, &data, &url).await?)
    } else {
        let code = service_code(&data.label).ok_or_else(invalid)?;
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|_| ApiError::internal())?;
        let access = URL_SAFE_NO_PAD.encode(bytes);
        let definition = json!({"code":code,"label":data.label,"mcp_config":{
            "type":"http","url":url,"headers":{(SERVICE):access}}});
        let id = match create_locked(&mut tx, definition, state.encryption.as_deref()).await? {
            Outcome::Updated { definition, .. } => definition["id"]
                .as_i64()
                .and_then(|i| i32::try_from(i).ok())
                .ok_or_else(ApiError::internal)?,
            Outcome::Rejected(Rejection::AlreadyExists) => {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    format!("Service code '{code}' is already in use"),
                ));
            }
            Outcome::Rejected(Rejection::EncryptionUnavailable) => return Err(ApiError::internal()),
            Outcome::Rejected(_) => return Err(invalid()),
        };
        sqlx::query("INSERT INTO desktop_mcp_relays(id,service_id,desktop_digest,service_digest) VALUES($1,$2,$3,$4)")
            .bind(relay).bind(id).bind(token).bind(digest(&access)).execute(&mut *tx).await?;
        (id, true)
    };
    if changed {
        crate::core::store::commit(tx, &state.pool, &["services"]).await?;
    } else {
        tx.commit().await?;
    }
    Ok(Json(json!({"service_id":id})))
}

async fn rename_legacy(
    tx: &mut Transaction<'_, Postgres>,
    id: i32,
    data: &Registration,
    url: &str,
) -> Result<bool, ApiError> {
    let Some(code) = service_code(&data.label) else {
        return Ok(false);
    };
    let legacy = format!("desk_{}", &data.relay.simple().to_string()[..16]);
    // A code collision must not prevent a previously registered desktop reconnecting.
    let mut savepoint = tx.begin().await?;
    let result=sqlx::query("UPDATE services SET code=$1,updated_at=now() WHERE id=$2 AND code=$3 AND can_disable
        AND mcp_config->>'url'=$4 AND NULLIF(file_share_config::jsonb,'null'::jsonb) IS NULL
        AND NULLIF(mail_config::jsonb,'null'::jsonb) IS NULL AND NULLIF(messenger_config::jsonb,'null'::jsonb) IS NULL")
        .bind(code).bind(id).bind(legacy).bind(url).execute(&mut *savepoint).await;
    match result {
        Ok(result) => {
            savepoint.commit().await?;
            Ok(result.rows_affected() != 0)
        }
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
            savepoint.rollback().await?;
            Ok(false)
        }
        Err(error) => Err(error.into()),
    }
}
