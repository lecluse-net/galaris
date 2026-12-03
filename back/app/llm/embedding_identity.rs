//! Resolve the credential-free identity used by the durable embedding index.
//! No provider call or credential read belongs to reconciliation of its queue.

use std::fmt::Write;

use galaris_database::{PgConnection, Row, Settings, query, query_scalar};
use galaris_dbadmin::native_action::sql_diagnostic;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::dbadmin::{CURRENT_PARAM, parse_profile_id};

fn endpoint<'a>(base: &'a str, catalog: Option<&str>, kind: &str) -> std::borrow::Cow<'a, str> {
    let adapter = catalog.filter(|code| !code.is_empty()).unwrap_or(kind);
    let base = base.trim_end_matches('/');
    // Match the OpenAI protocol adapters registered by the three bridges.
    // An explicitly configured catalog code takes precedence over type.
    if matches!(adapter, "ollama" | "mammouth" | "perplexity") && !base.ends_with("/v1") {
        return format!("{base}/v1").trim_matches(python_space).to_owned().into();
    }
    base.trim_matches(python_space).into()
}

pub(super) fn python_space(ch: char) -> bool {
    ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch)
}

fn payload(id: i32, kind: &str, base: &str, code: &str, model: &str) -> String {
    let value = json!({
        "base_url": base, "contract": 1, "model_code": code, "model_name": model,
        "provider_id": id, "provider_type": kind,
    });
    let mut ascii = String::new();
    for ch in value.to_string().chars() {
        if ch.is_ascii() && ch != '\u{7f}' {
            ascii.push(ch);
        } else {
            for unit in ch.encode_utf16(&mut [0; 2]) {
                write!(ascii, "\\u{unit:04x}").expect("writing to a String is infallible");
            }
        }
    }
    ascii
}

pub(super) fn identity<'a>(
    id: i32, kind: &str, base: &'a str, catalog: Option<&str>, code: &str, model: &str,
) -> Option<(std::borrow::Cow<'a, str>, String)> {
    let base = endpoint(base, catalog, kind);
    if base.is_empty() {
        return None;
    }
    let key = format!("{:x}", Sha256::digest(payload(id, kind, &base, code, model)));
    Some((base, key))
}

pub async fn current_key(connection: &mut PgConnection, database: &Settings) -> Result<Option<String>, String> {
    let error = |stage, error| sql_diagnostic(database, stage, &error);
    let raw: Option<Option<String>> = query_scalar("SELECT value FROM public.params WHERE name=$1")
        .bind(CURRENT_PARAM).fetch_optional(&mut *connection).await
        .map_err(|cause| error("read the active embedding profile parameter", cause))?;
    let Some(profile) = raw.flatten().as_deref().and_then(parse_profile_id) else { return Ok(None) };
    let config = query(
        "SELECT provider.id AS provider_id, provider.catalog_code, provider.provider_type,
                provider.base_url, model.code, model.llm_name
           FROM public.llm_profiles profile
           JOIN public.llms model ON model.id=profile.vector_llm_id AND model.deleted_at IS NULL
           JOIN public.llm_providers provider ON provider.id=model.llm_provider_id
             AND provider.deleted_at IS NULL AND provider.is_active
          WHERE profile.id=$1",
    ).bind(profile).fetch_optional(&mut *connection).await
        .map_err(|cause| error("read the configured embedding model identity", cause))?;
    let Some(config) = config else { return Ok(None) };
    Ok(identity(config.get("provider_id"), config.get("provider_type"), config.get("base_url"),
        config.get("catalog_code"), config.get("code"), config.get("llm_name")).map(|(_, key)| key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_normalization_respects_adapter_precedence_and_legacy_order() {
        for key in ["ollama", "mammouth", "perplexity"] {
            assert_eq!(endpoint("https://vector.invalid///", Some(key), "openai_compatible"),
                "https://vector.invalid/v1");
            assert_eq!(endpoint("https://vector.invalid/v1/", Some(key), "openai_compatible"),
                "https://vector.invalid/v1");
        }
        assert_eq!(endpoint("https://vector.invalid/", Some("custom"), "ollama"), "https://vector.invalid");
        assert_eq!(endpoint("https://vector.invalid/", None, "ollama"), "https://vector.invalid/v1");
        assert_eq!(endpoint(" \u{1c} ", None, "openai_compatible"), "");
        assert_eq!(endpoint("https://vector.invalid/ ", None, "openai_compatible"), "https://vector.invalid/");
    }

    #[test]
    fn serializes_the_cache_key_like_python_including_unicode() {
        assert_eq!(
            payload(4, "openai_compatible", "https://vector.invalid/v1", "mòdèle", "Vector \u{1f680} \u{7f}"),
            r#"{"base_url":"https://vector.invalid/v1","contract":1,"model_code":"m\u00f2d\u00e8le","model_name":"Vector \ud83d\ude80 \u007f","provider_id":4,"provider_type":"openai_compatible"}"#,
        );
    }
}
