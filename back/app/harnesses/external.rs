//! Freeze the assigned endpoint and any delegated profile selection without
//! exposing its network coordinates or credentials.
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::bridge::openai_messages::{ExecutionPolicy, Transport};

use super::{
    configuration::{self, ReadError},
    endpoints::normalized,
};
use crate::core::{crypto::Encryption, params::reveal_managed_secret};

pub(crate) const DRIVER: &str = "openai_messages";

/// Management exposes selectable identities, never endpoint coordinates.
pub(crate) async fn options(
    db: &mut sqlx::PgConnection,
    skip: i64,
    limit: i64,
) -> Result<(serde_json::Value, i64), sqlx::Error> {
    sqlx::query_as(
        "WITH choices AS (
            SELECT id,name,provider_code,driver_code,enabled FROM public.harnesses
            WHERE provider_code=$1 AND enabled AND deleted_at IS NULL
         ), page AS (SELECT * FROM choices ORDER BY lower(name),name,id OFFSET $2 LIMIT $3)
         SELECT coalesce(jsonb_agg(to_jsonb(page)||jsonb_build_object('agent_id',null)
                          ORDER BY lower(name),name,id),'[]'::jsonb),
                (SELECT count(*) FROM choices)
         FROM page",
    )
    .bind(DRIVER)
    .bind(skip)
    .bind(limit)
    .fetch_one(db)
    .await
}

#[derive(Serialize, Deserialize, PartialEq)]
pub(crate) struct Target {
    pub(crate) assignment: Uuid,
    catalogue: Uuid,
    pub(crate) revision: i32,
    catalogue_revision: i32,
    coordinates: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) principal: Option<i32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) gateway: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) run_scoped_llm: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile_model: Option<String>,
}

pub(crate) struct Endpoint {
    pub target: Target,
    pub deep_streaming: bool,
    pub extensions: bool,
    pub transport: Transport,
}

#[derive(sqlx::FromRow)]
struct Stored {
    passthrough: bool,
    profile_id: Option<i32>,
    owner: i32,
    run_scoped_llm: bool,
    gateway: bool,
    extensions: bool,
    deep_streaming: bool,
    assignment: Uuid,
    catalogue: Uuid,
    revision: i32,
    catalogue_revision: i32,
    base: Option<String>,
    model: Option<String>,
    token: Option<String>,
}

pub(crate) async fn resolve(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    encryption: Option<&Encryption>,
) -> Result<Option<Endpoint>, sqlx::Error> {
    let Some(row)=sqlx::query_as::<_,Stored>(
        "SELECT g.user_id AS owner,g.profile_id,a.provider_metadata @> '{\"model_passthrough\":true}' AS passthrough,
          a.provider_metadata @> '{\"run_scoped_llm\":true}' AS run_scoped_llm, COALESCE(starts_with(a.provider_metadata->>'model_gateway','galaris'),false) AS gateway,a.provider_metadata @> '{\"galaris_extensions\":true}' AS extensions, a.id AS assignment,h.id AS catalogue,a.revision,h.revision AS catalogue_revision,
                COALESCE(NULLIF(a.runtime_base_url,''),h.base_url) AS base,
                COALESCE(NULLIF(a.runtime_model,''),h.model) AS model,
                COALESCE(NULLIF(a.runtime_token_encrypted,''),h.api_token_encrypted) AS token,
                (COALESCE(NULLIF(a.capabilities,'[]'::jsonb),h.capabilities) ?| ARRAY['streaming','stream']
                   AND h.settings->'streams_ai_messages' IS DISTINCT FROM 'false'::jsonb) AS deep_streaming
         FROM public.agents g
         JOIN public.agent_harnesses a ON a.agent_id=g.id AND a.harness_id=g.work_harness_id
         JOIN public.harnesses h ON h.id=a.harness_id AND h.provider_code=a.provider_code
         WHERE g.id=$1 AND g.agent_driver=$2 AND g.deleted_at IS NULL
           AND h.driver_code=$2 AND h.provider_code=$2 AND h.deleted_at IS NULL AND h.enabled
           AND a.lifecycle_status='ready' AND COALESCE(NULLIF(a.capabilities,'[]'::jsonb),h.capabilities) @> '[\"execute\"]'::jsonb
           AND (NOT a.provider_metadata @> '{\"run_scoped_llm\":true}' OR
                (a.provider_metadata @> '{\"galaris_extensions\":true}' AND starts_with(a.provider_metadata->>'model_gateway','galaris')))
           AND (NULLIF(a.runtime_base_url,'') IS NULL OR a.runtime_base_url=h.base_url
                OR NULLIF(a.runtime_token_encrypted,'') IS NOT NULL OR NULLIF(h.api_token_encrypted,'') IS NULL)
         FOR SHARE OF g,a,h")
        .bind(agent).bind(DRIVER).fetch_optional(&mut **tx).await? else{return Ok(None)};
    let policy = match configuration::load_for_execution(tx, DRIVER).await {
        Ok(policy) if !policy.disabled_capabilities.contains("execute") => policy,
        Err(ReadError::Database(error)) => return Err(error),
        _ => return Ok(None),
    };
    let (Some(base), Some(model)) = (
        row.base.and_then(|s| normalized(&s).ok()),
        row.model.filter(|m| !m.trim().is_empty()),
    ) else {
        return Ok(None);
    };
    use super::execution_port::principal::{RuntimeIdentity, identity};
    let principal = match identity(tx, agent, encryption).await? {
        RuntimeIdentity::Direct => None,
        RuntimeIdentity::Managed(id) => Some(id),
        RuntimeIdentity::Unavailable => return Ok(None),
    };
    if row.extensions && principal.is_none() {
        return Ok(None);
    }
    let selected = if row.passthrough {
        let Some(selected) = crate::app::llm::profile_selection::lock_external_executor(
            tx, row.profile_id, row.owner,
        ).await? else {
            return Ok(None);
        };
        Some(selected)
    } else {
        None
    };
    let coordinates = format!(
        "{:x}",
        Sha256::digest(json!([base, model, row.token, policy]).to_string())
    );
    let coordinates = if let Some((profile, id, _)) = &selected {
        format!("profile:{profile}:{id}:{coordinates}")
    } else {
        coordinates
    };
    let profile_model = selected.map(|(_, _, code)| code);
    let model = profile_model.clone().unwrap_or(model);
    let coordinates = if row.extensions {
        format!("extensions:{coordinates}")
    } else {
        coordinates
    };
    let token = match row.token.filter(|s| !s.is_empty()) {
        Some(value) => {
            let Some(token) = encryption.and_then(|key| reveal_managed_secret(key, &value).ok())
            else {
                return Ok(None);
            };
            Some(token.into_owned())
        }
        None => None,
    };
    Ok(Some(Endpoint {
        extensions: row.extensions,
        deep_streaming: row.deep_streaming && !policy.disabled_capabilities.contains("streaming"),
        target: Target {
            assignment: row.assignment,
            catalogue: row.catalogue,
            revision: row.revision,
            catalogue_revision: row.catalogue_revision,
            coordinates,
            principal,
            profile_model,
            gateway: row.gateway,
            run_scoped_llm: row.run_scoped_llm,
        },
        transport: Transport {
            work_identity: None,
            base,
            model,
            token,
            policy: policy.into(),
        },
    }))
}

pub(crate) async fn selected(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query_scalar(
        "SELECT agent_driver=$2 FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(agent)
    .bind(DRIVER)
    .fetch_optional(&mut **tx)
    .await?
    .unwrap_or(false))
}

impl From<configuration::ExecutionPolicy> for ExecutionPolicy {
    fn from(policy: configuration::ExecutionPolicy) -> Self {
        Self {
            stream_close_timeout_seconds: policy.stream_close_timeout_seconds,
            execution_timeout_seconds: policy.execution_timeout_seconds,
            idle_timeout_seconds: policy.idle_timeout_seconds,
            max_message_bytes: policy.max_message_bytes,
            max_result_bytes: policy.max_result_bytes,
            max_stream_bytes: policy.max_stream_bytes,
        }
    }
}
