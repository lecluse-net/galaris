//! Embeddings for the installed shared index, identified by the historical model key.

use std::{fmt::Write, time::Duration};

use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;

use crate::{app::harness::contracts::InferenceError, core::params::crypto::Encryption};

use super::{
    embedding::{EmbeddingBatch, EmbeddingDriver},
    model_admission::provider_credential,
    profile_selection::CURRENT_PROFILE_PARAM,
};

#[derive(sqlx::FromRow)]
pub(crate) struct ConfiguredEmbedding {
    provider_id: i32,
    provider_type: String,
    catalog_code: Option<String>,
    base_url: String,
    api_key: Option<String>,
    model_code: String,
    model_name: String,
}

pub(crate) async fn current(
    db: &mut PgConnection,
) -> Result<Option<ConfiguredEmbedding>, sqlx::Error> {
    Ok(selected(db, Projection::Runtime).await?.and_then(Selection::configured))
}

pub(crate) async fn current_key(db: &mut PgConnection) -> Result<Option<String>, sqlx::Error> {
    Ok(selected(db, Projection::Identity).await?.and_then(Selection::configured).map(|row| row.key()))
}

enum Projection {
    Runtime,
    Identity,
    FileSearch,
}

#[derive(sqlx::FromRow)]
struct Selection {
    profile_code: String,
    embedding: bool,
    #[sqlx(flatten)]
    model: ConfiguredEmbedding,
}

impl Selection {
    fn configured(self) -> Option<ConfiguredEmbedding> {
        (self.embedding && !self.model.base_url.trim().is_empty()).then_some(self.model)
    }
}

/// File search requires the canonical current pointer and a shared account.
/// Keys are read without a credential. The caller retains the locks through
/// admission, which reports its own protocol and capability errors.
pub(super) async fn shared_search_key(
    db: &mut PgConnection,
) -> Result<Option<String>, sqlx::Error> {
    Ok(selected(db, Projection::FileSearch).await?.and_then(Selection::configured).map(|row| row.key()))
}

pub(super) async fn shared_selector(
    db: &mut PgConnection,
) -> Result<Option<String>, sqlx::Error> {
    Ok(selected(db, Projection::FileSearch).await?.map(|row| {
        format!("{}/embedding/default", row.profile_code)
    }))
}

async fn selected(
    db: &mut PgConnection,
    projection: Projection,
) -> Result<Option<Selection>, sqlx::Error> {
    let scope = match projection {
        Projection::FileSearch => "AND f.id::text=btrim(v.value) AND p.user_id IS NULL
            AND NOT m.is_subscription FOR SHARE OF v,f FOR NO KEY UPDATE OF m,p",
        _ => "",
    };
    sqlx::query_as::<_, Selection>(&format!(
        "SELECT f.code AS profile_code,p.id AS provider_id,p.provider_type,p.catalog_code,p.base_url,
                CASE WHEN $2 THEN p.api_key END AS api_key,
                m.code AS model_code, m.llm_name AS model_name,
                m.resource_type = 'model' AND (m.primary_capability = 'embedding'
                    OR m.service_capabilities ? 'embedding') AS embedding
         FROM public.params v
         JOIN public.llm_profiles f ON f.id = CASE WHEN pg_input_is_valid(btrim(v.value), 'integer')
                         THEN btrim(v.value)::integer END
         JOIN public.llms m ON m.id = f.vector_llm_id
         JOIN public.llm_providers p ON p.id = m.llm_provider_id
         WHERE v.name = $1
           AND m.deleted_at IS NULL AND p.deleted_at IS NULL AND p.is_active
           {scope}",
    ))
    .bind(CURRENT_PROFILE_PARAM)
    .bind(matches!(projection, Projection::Runtime))
    .fetch_optional(db)
    .await
}

impl ConfiguredEmbedding {
    pub(crate) fn has_api_key(&self) -> bool {
        self.api_key.as_deref().is_some_and(|key| !key.is_empty())
    }

    pub(crate) fn code(&self) -> &str {
        &self.model_code
    }

    fn service_code(&self) -> &str {
        self.catalog_code
            .as_deref()
            .filter(|code| !code.is_empty())
            .unwrap_or(&self.provider_type)
    }

    fn endpoint(&self) -> String {
        let endpoint = self.base_url.trim_end_matches('/');
        if matches!(self.service_code(), "ollama" | "mammouth" | "perplexity")
            && !endpoint.ends_with("/v1")
        {
            format!("{endpoint}/v1").trim().to_owned()
        } else {
            endpoint.trim().to_owned()
        }
    }

    pub(crate) fn key(&self) -> String {
        #[derive(Serialize)]
        struct Identity<'a> {
            base_url: &'a str,
            contract: u8,
            model_code: &'a str,
            model_name: &'a str,
            provider_id: i32,
            provider_type: &'a str,
        }
        // The key must address vectors previously indexed by Python json.dumps
        // with sort_keys and ensure_ascii. Credentials are not part of identity.
        let text = serde_json::to_string(&Identity {
            base_url: &self.endpoint(),
            contract: 1,
            model_code: &self.model_code,
            model_name: &self.model_name,
            provider_id: self.provider_id,
            provider_type: &self.provider_type,
        })
        .expect("Serializable embedding identity");
        let mut ascii = String::new();
        for ch in text.chars() {
            if ch.is_ascii() && ch != '\u{7f}' {
                ascii.push(ch);
            } else {
                for code in ch.encode_utf16(&mut [0; 2]) {
                    write!(ascii, "\\u{code:04x}").expect("String writer");
                }
            }
        }
        hex::encode(Sha256::digest(ascii))
    }

    pub(crate) async fn embed(
        &self,
        encryption: Option<&Encryption>,
        texts: Vec<String>,
        timeout: Duration,
    ) -> Result<Vec<Vec<f32>>, InferenceError> {
        let base = self.endpoint();
        let huggingface = self.service_code() == "huggingface"
            || self.catalog_code.is_none()
                && url::Url::parse(&base).is_ok_and(|url| {
                    url.scheme() == "https"
                        && url.host_str() == Some("router.huggingface.co")
                        && url.path() == "/v1"
                });
        let ollama = self.service_code() == "ollama";
        let key = provider_credential(self.api_key.as_deref(), encryption)?;
        let driver = if huggingface {
            EmbeddingDriver::huggingface(self.model_name.clone(), &key, None)?
        } else {
            EmbeddingDriver::new(&base, self.model_name.clone(), key, ollama, None)?
        };
        let batch = EmbeddingBatch::new(texts, None)?;
        let output = tokio::time::timeout(timeout, driver.run(batch))
            .await
            .map_err(|_| {
                InferenceError::Unavailable("The configured embedding provider timed out.")
            })??;
        output
            .vectors
            .into_iter()
            .map(|vector| {
                vector
                    .into_iter()
                    .map(|value| {
                        let value = value as f32;
                        value
                            .is_finite()
                            .then_some(value)
                            .ok_or(InferenceError::Unavailable(
                                "Invalid embedding coordinates.",
                            ))
                    })
                    .collect()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_key_matches_python_index_with_unicode_and_ignores_credentials() {
        let mut model = ConfiguredEmbedding {
            provider_id: 7,
            provider_type: "ollama".into(),
            catalog_code: Some("ollama".into()),
            base_url: "http://localhost:11434/".into(),
            api_key: Some("first-synthetic-key".into()),
            model_code: "fixture-vector".into(),
            model_name: "Étoile 🪐".into(),
        };
        let expected = "639c8fc4916a9b11842c1b7d9360a6ebe4beeeb8301f49399865542d5e7d4541";
        assert_eq!(model.key(), expected);
        model.api_key = Some("rotated-synthetic-key".into());
        assert_eq!(model.key(), expected);
        model.model_name.push('!');
        assert_ne!(model.key(), expected);
    }
}
