//! Configuration-only Chat readiness. Never reads credentials into Rust or
//! calls a provider; model admission verifies actual access separately.

use sqlx::PgConnection;

use super::provider_catalog::{by_code, by_endpoint};
use super::provider_signed;

pub(crate) async fn has_configured_chat_model(db: &mut PgConnection) -> Result<bool, sqlx::Error> {
    has_configured_chat_model_in(db, None).await
}

#[cfg(test)]
pub(in crate::app::llm) async fn has_configured_chat_model_for_provider(
    db: &mut PgConnection,
    id: i32,
) -> Result<bool, sqlx::Error> {
    has_configured_chat_model_in(db, Some(id)).await
}

async fn has_configured_chat_model_in(
    db: &mut PgConnection,
    provider_id: Option<i32>,
) -> Result<bool, sqlx::Error> {
    let providers: Vec<(Option<String>, String, String, bool, bool)> = sqlx::query_as(
        "SELECT provider.catalog_code, provider.provider_type, provider.base_url,
                COALESCE(provider.api_key <> '', false),
                COALESCE(provider.oauth_credentials <> '', false)
         FROM public.llm_providers provider
         WHERE provider.is_active AND provider.deleted_at IS NULL
           AND ($1::integer IS NULL OR provider.id = $1)
           AND EXISTS (
               SELECT FROM public.llms model
               WHERE model.llm_provider_id = provider.id AND model.deleted_at IS NULL
                 AND model.service_capabilities @> '[\"chat\"]'::jsonb
           )",
    )
    .bind(provider_id)
    .fetch_all(&mut *db)
    .await?;
    for (code, provider_type, endpoint, api_key, oauth) in &providers {
        if let Some(code) = code
            .as_deref()
            .filter(|code| provider_signed::is_signed_code(code))
        {
            if provider_signed::resolve(db, code)
                .await?
                .is_some_and(|profile| {
                    provider_signed::matches_connection(&profile, provider_type, endpoint)
                        && (!profile.requires_api_key() || *api_key)
                })
            {
                return Ok(true);
            }
            continue;
        }
        let builtin = code
            .as_deref()
            .and_then(by_code)
            .or_else(|| by_endpoint(endpoint));
        if let Some(profile) = builtin {
            let ready = match profile.auth_type {
                "api_key" => *api_key,
                "oauth_device" => *oauth,
                _ => true,
            };
            if ready {
                return Ok(true);
            }
            continue;
        }
        if match provider_signed::match_readiness_endpoint(db, endpoint).await? {
            provider_signed::EndpointMatch::Unique(profile) => {
                !profile.requires_api_key() || *api_key
            }
            provider_signed::EndpointMatch::Ambiguous => false,
            provider_signed::EndpointMatch::Absent => true,
        } {
            return Ok(true);
        }
    }
    Ok(false)
}
