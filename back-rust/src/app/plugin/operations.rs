//! Selection of development samples and publication into the interpreter
//! that owns executable plugin registries during coexistence.

use std::time::Duration;

use axum::http::{HeaderMap, StatusCode, header};
use serde_json::{Value, json};
use sqlx::PgConnection;

use crate::core::http::ApiError;

use super::{
    provider::ProviderPolicy,
    registry::{Action, Error},
};

pub(super) async fn sample(
    db: &mut PgConnection,
    policy: &ProviderPolicy,
    code: &str,
    version: &str,
    action: Action,
) -> Result<Value, Error> {
    let mut entry = super::samples::get(policy, code)
        .await
        .filter(|item| item["manifest"]["version"] == version)
        .ok_or(Error::NotFound)?;
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.plugin_releases WHERE code=$1)",
    )
    .bind(code)
    .fetch_one(&mut *db)
    .await?
    {
        return Err(Error::Conflict("preview_changed"));
    }
    let activate = match action {
        Action::Activate => true,
        Action::Deactivate => false,
        Action::Remove => return Err(Error::Conflict("development_sample")),
    };
    let active = sqlx::query_scalar::<_, bool>(
        "SELECT active FROM public.plugin_development_samples WHERE code=$1",
    )
    .bind(code)
    .fetch_optional(&mut *db)
    .await?
    .unwrap_or(true);
    if active != activate {
        if activate {
            let presets: Vec<Value> = entry["manifest"]["contributions"]
                .as_array()
                .ok_or(Error::Conflict("invalid_bundle"))?
                .iter()
                .filter(|item| item["family"] == "service_preset")
                .cloned()
                .collect();
            super::presets::check_conflicts(db, policy, code, &presets).await?;
        }
        sqlx::query(
            "INSERT INTO public.plugin_development_samples(code,active) VALUES ($1,$2)
             ON CONFLICT(code) DO UPDATE SET active=EXCLUDED.active",
        )
        .bind(code)
        .bind(activate)
        .execute(db)
        .await?;
    }
    entry["active"] = Value::Bool(activate);
    Ok(entry)
}

fn unavailable() -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "runtime_unavailable")
}

// Only the Python worker can prepare and atomically replace its own in-memory
// registries. It validates the exact archive again and records any failed
// activation before returning. Do not retry if its receipt is lost.
pub(super) async fn publish(
    headers: &HeaderMap,
    code: &str,
    version: &str,
    action: Action,
    host: &str,
    digest: &str,
) -> Result<Value, ApiError> {
    let operation = match action {
        Action::Activate => "activate",
        Action::Deactivate => "deactivate",
        Action::Remove => return Err(ApiError::internal()),
    };
    let mut auth = headers
        .get(header::AUTHORIZATION)
        .cloned()
        .ok_or_else(|| ApiError::unauthenticated(headers))?;
    auth.set_sensitive(true);
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|_| unavailable())?;
    let mut response = client
        .post(format!("http://python-back:8000/api/plugins/{code}/{version}/{operation}"))
        .header(header::HOST, "backend")
        .header(header::AUTHORIZATION, auth)
        .header(header::CONTENT_TYPE, "application/json")
        .body(json!({"host_identity":host}).to_string())
        .send()
        .await
        .map_err(|_| unavailable())?;
    let status = response.status();
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
        if bytes.len() + chunk.len() > 1024 * 1024 {
            return Err(unavailable());
        }
        bytes.extend_from_slice(&chunk);
    }
    receipt(status, &bytes, code, version, digest, matches!(action, Action::Activate))
}

fn receipt(
    status: StatusCode,
    bytes: &[u8],
    code: &str,
    version: &str,
    digest: &str,
    activate: bool,
) -> Result<Value, ApiError> {
    let mut value: Value = serde_json::from_slice(bytes).map_err(|_| unavailable())?;
    if !status.is_success() {
        let detail = value["detail"].as_str().unwrap_or_default();
        return match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                Err(ApiError::new(status, "plugin_access_denied"))
            }
            StatusCode::NOT_FOUND => Err(ApiError::new(status, "not_found")),
            StatusCode::CONFLICT if matches!(detail,
                "activation_error" | "not_installed" | "revoked" | "invalid_bundle"
                | "untrusted_publisher" | "native_publisher_required" | "missing_dependency"
                | "runtime_unconfigured" | "unsupported_service" | "host_version"
                | "preset_conflict" | "preview_changed" | "development_sample"
            ) => Err(ApiError::new(status, detail.to_owned())),
            _ => Err(unavailable()),
        };
    }
    if value["digest"] != digest
        || value["manifest"]["code"] != code
        || value["manifest"]["version"] != version
        || value["selected"] != activate
        || value["active"] != activate
        || value["installed"] != true
        || !value["forced"].is_boolean()
        || !value["can_force"].is_boolean()
        || !value["compatibility"].is_string()
        || !value["host_version"].is_string()
        || !value["host_identity"].as_str().is_some_and(super::manifest::digest)
        || !value["signer"].as_str().is_some_and(super::manifest::digest)
    {
        return Err(unavailable());
    }
    value.as_object_mut().ok_or_else(unavailable)?.retain(|field, _| {
        matches!(field.as_str(), "manifest" | "digest" | "signer" | "compatibility"
            | "host_version" | "host_identity" | "can_force" | "installed"
            | "selected" | "active" | "forced")
    });
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_matching_runtime_receipt_confirms_publication() {
        let digest = "d".repeat(64);
        let release = json!({
            "manifest":{"code":"fixture.document","version":"2.0.0"},
            "digest":digest, "signer":"c".repeat(64), "compatibility":"supported",
            "host_identity":"b".repeat(64), "host_version":"0.2.0",
            "active":true, "selected":true, "installed":true, "forced":false, "can_force":false,
        });
        let check = |status, value: &Value| {
            receipt(status, &serde_json::to_vec(value).unwrap(), "fixture.document", "2.0.0", &digest, true)
        };
        let mut reply = release.clone();
        reply["private_context"] = json!("synthetic");
        assert_eq!(check(StatusCode::OK, &reply).unwrap(), release);
        for (field, bad) in [
            ("active", json!(false)),
            ("selected", json!(false)),
            ("digest", json!("e".repeat(64))),
        ] {
            let mut changed = release.clone();
            changed[field] = bad;
            assert_eq!(check(StatusCode::OK, &changed).unwrap_err().status(), StatusCode::SERVICE_UNAVAILABLE);
        }
        let failure = json!({"detail":"activation_error"});
        assert_eq!(check(StatusCode::CONFLICT, &failure).unwrap_err().status(), StatusCode::CONFLICT);
        let unknown = json!({"detail":"synthetic private output"});
        assert_eq!(check(StatusCode::CONFLICT, &unknown).unwrap_err().status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}
