//! Resolve a configured text model and enforce the physical-call limits.

use chrono::{DateTime, Utc};
use reqwest::{RequestBuilder, header::HeaderValue};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use url::Url;
use uuid::Uuid;

use crate::{
    app::{
        conversation::inference::NativeRoundSource,
        conversation::work_command::worker::ObjectiveSource,
        work::execution::WorkModelSource,
        harness::contracts::{InferenceError, InferenceOrigin, InferenceRequest, Usage, UsageQuality},
    },
    bridge::openai::codex::{self, CodexCredentialBinding, CodexSession},
    core::params::crypto::Encryption,
};

use super::rig::{RigDriver, RigProtocol, RigProviderSettings};

pub(super) mod budget;
pub(crate) mod decision;
pub(super) mod direct;
pub(super) mod embedding;
pub(super) mod personal_audio;
pub(crate) mod specialist;
pub(crate) mod work;

pub(crate) struct AdmittedModel {
    pub driver: RigDriver,
    pub provider_id: i32,
    pub provider_name: String,
    pub provider_code: Option<String>,
    pub model_name: String,
    pub model_code: String,
    pub pricing: TokenPricing,
    pub codex: Option<CodexAdmission>,
    signed: Option<SignedChatAdmission>,
    api_binding: Option<(String, String, [u8; 32])>,
    anthropic: Option<AnthropicTransport>,
}

/// A signed driver can outlive a registry selection while waiting for a lease.
/// Recheck the exact declaration and stored connection before dispatch.
struct SignedChatAdmission {
    declaration: super::provider_signed::ProviderDeclaration,
    llm_id: i32,
    credential_revision: [u8; 32],
}

/// A checked personal model's owner and stored credential revision. This
/// proof stays in memory between model resolution and physical-call admission.
#[derive(Clone)]
pub(crate) struct CodexAdmission {
    access: CodexAccess,
    origin: CodexOrigin,
    provider_id: i32,
    llm_id: i32,
    model_name_digest: [u8; 32],
    credential_revision: [u8; 32],
    rejected_binding: Option<CodexCredentialBinding>,
    is_rejected_call_retry: bool,
}

impl CodexAdmission {
    pub(crate) fn can_refresh_rejected(&self) -> bool {
        self.access.dispatch && !self.is_rejected_call_retry && self.rejected_binding.is_some()
    }

    pub(crate) fn is_rejected_call_retry(&self) -> bool {
        self.is_rejected_call_retry
    }

    pub(crate) fn native_round_source(&self) -> Option<&NativeRoundSource> {
        match &self.origin {
            CodexOrigin::Standalone | CodexOrigin::Work(_) => None,
            CodexOrigin::NativeRound(witness) => Some(witness),
        }
    }

    pub(crate) fn work_source(&self) -> Option<&WorkSource> {
        match &self.origin {
            CodexOrigin::Work(source) => Some(source),
            _ => None,
        }
    }

    pub(crate) fn is_native_round(&self) -> bool {
        self.native_round_source().is_some()
    }

    fn retry_binding(
        &self,
        model: &ConfiguredModel,
        current_access: Option<CodexAccess>,
        scope: ModelAccess<'_>,
    ) -> Result<CodexCredentialBinding, InferenceError> {
        let same_origin = match (&self.origin, scope) {
            (CodexOrigin::Standalone, ModelAccess::AuthenticatedDirect { .. }) => true,
            (CodexOrigin::Work(previous), ModelAccess::Work(current)) => previous == current,
            (CodexOrigin::NativeRound(previous), ModelAccess::NativeRound(current)) => {
                previous.same_source(current)
            }
            _ => false,
        };
        if !self.access.dispatch
            || self.is_rejected_call_retry
            || current_access != Some(self.access)
            || !same_origin
        {
            return Err(InferenceError::Forbidden);
        }
        let binding = self.rejected_binding.ok_or(InferenceError::Forbidden)?;
        if self.provider_id != model.provider_id
            || self.llm_id != model.llm_id
            || !self.matches_model_name(&model.model_name)
        {
            return Err(InferenceError::Unavailable(
                "The rejected ChatGPT model no longer matches its configuration",
            ));
        }
        Ok(binding)
    }

    fn matches_model_name(&self, model_name: &str) -> bool {
        let digest: [u8; 32] = Sha256::digest(model_name.as_bytes()).into();
        self.model_name_digest == digest
    }
}

#[derive(Clone)]
enum CodexOrigin {
    Standalone,
    NativeRound(NativeRoundSource),
    Work(WorkSource),
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum WorkSource {
    Gateway(super::embedded_anthropic::GatewaySource),
    Preparation(ObjectiveSource),
    Execution(WorkModelSource),
}

impl WorkSource {
    fn requester(&self) -> i32 {
        match self {
            Self::Preparation(source) => source.requester(),
            Self::Execution(source) => source.requester(),
            Self::Gateway(source) => source.requester(),
        }
    }

    fn round_id(&self) -> Option<Uuid> {
        match self {
            Self::Preparation(source) => Some(source.round_id()),
            Self::Execution(_) | Self::Gateway(_) => None,
        }
    }
}

struct ManagedCodexSession {
    access: CodexAccess,
    origin: CodexOrigin,
    session: CodexSession,
    is_rejected_call_retry: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CodexAccess {
    owner_id: i32,
    dispatch: bool,
}

#[derive(PartialEq)]
struct AnthropicTransport {
    messages: Url,
    credential: HeaderValue,
}

impl AdmittedModel {
    pub(super) fn native_messages(&self) -> bool { self.anthropic.is_some() }
    /// Waiting for capacity must never redirect an already prepared prompt
    /// or let it use a credential that was replaced in the meantime.
    /// Called only after physical admission has locked the provider and model
    /// and rechecked the requester and budget in the same transaction.
    pub(super) async fn queued_gateway_pricing(
        &self,
        db: &mut PgConnection,
        encryption: &Encryption,
        model_id: i32,
        requester: Option<i32>,
    ) -> Result<TokenPricing, InferenceError> {
        let row = configured_model_in(db, model_id, requester).await?;
        if self.codex.is_some() || self.signed.is_some() {
            // Physical admission already rechecked the credential binding.
            if row.provider_id != self.provider_id || row.model_code != self.model_code
                || row.model_name != self.model_name {
                return Err(InferenceError::Forbidden);
            }
            return Ok(row.pricing);
        }
        row.credential_access(ModelAccess::Scoped(requester))?;
        if row.signed_code().is_some() {
            return Err(InferenceError::Forbidden);
        }
        let current = row.build(Some(encryption), None)?;
        if self.provider_id != current.provider_id
            || self.provider_code != current.provider_code
            || self.model_code != current.model_code
            || self.model_name != current.model_name
            || self.api_binding != current.api_binding
            || self.anthropic != current.anthropic
        {
            return Err(InferenceError::Forbidden);
        }
        Ok(current.pricing)
    }

    pub(super) async fn lock_signed_registry(
        &self,
        db: &mut PgConnection,
    ) -> Result<(), sqlx::Error> {
        if let Some(proof) = &self.signed {
            super::provider_signed::fence(db, &proof.declaration.code).await?;
        }
        Ok(())
    }

    /// Called within the physical-admission transaction after its registry fence.
    pub(super) async fn recheck_signed(&self, db: &mut PgConnection) -> Result<(), InferenceError> {
        use super::provider_signed;

        let Some(proof) = &self.signed else {
            return Ok(());
        };
        let current = provider_signed::resolve(db, &proof.declaration.code)
            .await
            .map_err(storage_error)?;
        if current.as_ref() != Some(&proof.declaration) {
            return Err(signed_unavailable());
        }
        let row: Option<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT p.provider_type, p.base_url, p.api_key
             FROM public.llm_providers p JOIN public.llms m ON m.llm_provider_id=p.id
             WHERE p.id=$1 AND p.catalog_code=$2 AND p.deleted_at IS NULL AND p.is_active
               AND m.id=$3 AND m.deleted_at IS NULL AND m.llm_name=$4
             FOR NO KEY UPDATE OF p FOR SHARE OF m",
        )
        .bind(self.provider_id)
        .bind(&proof.declaration.code)
        .bind(proof.llm_id)
        .bind(&self.model_name)
        .fetch_optional(db)
        .await
        .map_err(storage_error)?;
        if !row.is_some_and(|(provider_type, base_url, credential)| {
            provider_signed::matches_connection(&proof.declaration, &provider_type, &base_url)
                && signed_credential_revision(credential.as_deref()) == proof.credential_revision
        }) {
            return Err(signed_unavailable());
        }
        Ok(())
    }

    /// Preserve Anthropic's opaque signed blocks for the SDK's native protocol.
    /// Credentials only leave this module attached to this admitted endpoint.
    pub(crate) fn anthropic_request(
        &self,
        count_tokens: bool,
    ) -> Result<RequestBuilder, InferenceError> {
        let transport = self.anthropic.as_ref().ok_or(InferenceError::Unavailable(
            "The admitted model does not use native Anthropic transport",
        ))?;
        let mut endpoint = transport.messages.clone();
        if count_tokens {
            endpoint
                .path_segments_mut()
                .map_err(|_| InferenceError::Unavailable("Invalid Anthropic endpoint"))?
                .push("count_tokens");
        }
        Ok(provider_client()?
            .post(endpoint)
            .header("anthropic-version", "2023-06-01")
            .header("x-api-key", transport.credential.clone()))
    }
}

#[derive(sqlx::FromRow)]
struct ConfiguredModel {
    llm_id: i32,
    model_name: String,
    model_code: String,
    #[sqlx(default)]
    context_length: Option<i32>,
    #[sqlx(default)]
    input_image: bool,
    provider_id: i32,
    provider_name: String,
    catalog_code: Option<String>,
    provider_type: String,
    base_url: String,
    api_key: Option<String>,
    has_oauth: bool,
    owner_id: Option<i32>,
    #[sqlx(rename = "subscription_acknowledged")]
    connection_confirmed: bool,
    #[sqlx(flatten)]
    pricing: TokenPricing,
}

/// Read only server-owned provider credentials. Caller permission for the
/// inference's subject and requester is checked by the ingress and durable worker.
pub(crate) async fn admit_model(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    llm_id: i32,
    requester_user_id: Option<i32>,
) -> Result<AdmittedModel, InferenceError> {
    resolve_model(
        pool,
        encryption,
        llm_id,
        ModelAccess::Scoped(requester_user_id),
        ModelOperation::Generate,
    )
    .await
}

/// A personal connection may refresh OAuth. Check its signed parent first,
/// then recheck the attempt at physical admission after any wait or refresh.
pub(super) async fn gateway_codex(
    db: &mut PgConnection,
    attempt: Uuid,
    requester: i32,
    scope: &super::embedded_anthropic::EmbeddedAuthority,
) -> Result<bool, InferenceError> {
    if !configured_model_in(db, scope.model_id, Some(requester)).await?.canonical_codex() {
        return Ok(false);
    }
    sqlx::query_scalar::<_, Uuid>(
        "SELECT i.id FROM llm_inference_attempts a JOIN llm_inferences i ON i.id=a.inference_id
         WHERE a.id=$1 AND a.status='running' AND i.status='running' AND i.generation=a.number
           AND a.lease_expires_at>clock_timestamp() AND i.authority->'manual_driver'='true'
           AND i.requester_user_id=$2 AND i.request->'origin'=$3 AND i.request->'run_id'=to_jsonb($4::uuid)
           AND i.request->'llm_id'=to_jsonb($5::int) AND i.request->'agent_id'=to_jsonb($6::int)
           AND i.request->>'purpose'=$7 FOR SHARE OF i,a",
    )
    .bind(attempt).bind(requester).bind(serde_json::json!(scope.origin))
    .bind(scope.run_id).bind(scope.model_id).bind(scope.agent_id).bind(scope.purpose)
    .fetch_optional(db).await.map_err(storage_error)?.ok_or(InferenceError::Forbidden)?;
    Ok(true)
}

/// Validate a direct authenticated API request without refreshing OAuth.
pub(crate) async fn prepare_direct_model(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    llm_id: i32,
    requester_user_id: i32,
    check_budget: bool,
) -> Result<AdmittedModel, InferenceError> {
    resolve_model(
        pool,
        encryption,
        llm_id,
        ModelAccess::AuthenticatedDirect {
            user_id: requester_user_id,
            refresh_oauth: false,
        },
        ModelOperation::preflight(check_budget),
    )
    .await
}

/// Dispatch from a durable request with validated direct API provenance.
pub(crate) async fn admit_direct_model(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    llm_id: i32,
    requester_user_id: i32,
) -> Result<AdmittedModel, InferenceError> {
    resolve_model(
        pool,
        encryption,
        llm_id,
        ModelAccess::AuthenticatedDirect {
            user_id: requester_user_id,
            refresh_oauth: true,
        },
        ModelOperation::Generate,
    )
    .await
}

/// Select the saved connection for the external Chat protocol. API keys use
/// Chat Completions even when the native model prefers Responses. Managed
/// connections keep their own transport and account binding.
pub(super) async fn openai_chat_model(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    llm_id: i32,
    requester_user_id: i32,
    refresh_oauth: bool,
) -> Result<AdmittedModel, InferenceError> {
    admit_openai_wire(
        pool,
        encryption,
        llm_id,
        requester_user_id,
        refresh_oauth,
        TextWire::OpenAiChat,
    )
    .await
}

pub(super) async fn openai_responses_model(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    llm_id: i32,
    requester_user_id: i32,
    refresh_oauth: bool,
) -> Result<AdmittedModel, InferenceError> {
    admit_openai_wire(
        pool,
        encryption,
        llm_id,
        requester_user_id,
        refresh_oauth,
        TextWire::OpenAiResponses,
    )
    .await
}

async fn admit_openai_wire(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    llm_id: i32,
    requester_user_id: i32,
    refresh_oauth: bool,
    wire: TextWire,
) -> Result<AdmittedModel, InferenceError> {
    resolve_model_for_wire(
        pool,
        encryption,
        llm_id,
        ModelAccess::AuthenticatedDirect {
            user_id: requester_user_id,
            refresh_oauth,
        },
        ModelOperation::Generate,
        wire,
    )
    .await
}

/// Refresh the exact account-bound credential rejected by a prior physical call.
pub(crate) async fn admit_codex_retry(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    llm_id: i32,
    requester_id: i32,
    rejected: &CodexAdmission,
) -> Result<AdmittedModel, InferenceError> {
    resolve_model(
        pool,
        encryption,
        llm_id,
        ModelAccess::AuthenticatedDirect {
            user_id: requester_id,
            refresh_oauth: true,
        },
        ModelOperation::RetryCodex(rejected),
    )
    .await
}

pub(super) async fn admit_work_model(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    llm_id: i32,
    source: &WorkSource,
    rejected: Option<&CodexAdmission>,
) -> Result<AdmittedModel, InferenceError> {
    resolve_model(
        pool,
        encryption,
        llm_id,
        ModelAccess::Work(source),
        rejected.map_or(ModelOperation::Generate, ModelOperation::RetryCodex),
    )
    .await
}

/// A native private Chat round may use only the account proven by its live witness.
pub(crate) async fn admit_native_codex_model(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    request: &InferenceRequest,
    witness: &NativeRoundSource,
) -> Result<AdmittedModel, InferenceError> {
    resolve_native_codex(pool, encryption, request, witness, ModelOperation::Generate).await
}

pub(crate) async fn admit_native_codex_retry(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    request: &InferenceRequest,
    witness: &NativeRoundSource,
    rejected: &CodexAdmission,
) -> Result<AdmittedModel, InferenceError> {
    resolve_native_codex(
        pool,
        encryption,
        request,
        witness,
        ModelOperation::RetryCodex(rejected),
    )
    .await
}

async fn resolve_native_codex(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    request: &InferenceRequest,
    witness: &NativeRoundSource,
    operation: ModelOperation<'_>,
) -> Result<AdmittedModel, InferenceError> {
    if !witness.permits(request) {
        return Err(InferenceError::Forbidden);
    }
    resolve_model(
        pool,
        encryption,
        request.llm_id,
        ModelAccess::NativeRound(witness),
        operation,
    )
    .await
}

/// Anthropic token counting is free of generation spend and retains the same
/// model, requester, and provider access checks.
pub(super) async fn admit_model_for_count(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    authority: &super::embedded_anthropic::EmbeddedAuthority,
    gateway: Option<super::embedded_anthropic::GatewaySource>,
) -> Result<AdmittedModel, InferenceError> {
    let source = gateway.map(WorkSource::Gateway);
    let access = match &source {
        Some(source) => ModelAccess::Work(source),
        None => ModelAccess::Scoped(authority.requester_user_id),
    };
    let model = resolve_model(
        pool,
        encryption,
        authority.model_id,
        access,
        ModelOperation::CountTokens,
    )
    .await?;
    if !model.native_messages() && !matches!(authority.origin, InferenceOrigin::Work { .. } | InferenceOrigin::Deep { .. }) {
        return Err(InferenceError::Unavailable(
            "The admitted model does not use native Anthropic transport",
        ));
    }
    Ok(model)
}

#[derive(Clone, Copy)]
enum ModelOperation<'a> {
    Generate,
    Prepare,
    CountTokens,
    RetryCodex(&'a CodexAdmission),
}

impl ModelOperation<'_> {
    fn preflight(check_budget: bool) -> Self {
        if check_budget {
            Self::Generate
        } else {
            Self::Prepare
        }
    }
}

#[derive(Clone, Copy)]
enum ModelAccess<'a> {
    Scoped(Option<i32>),
    AuthenticatedDirect { user_id: i32, refresh_oauth: bool },
    NativeRound(&'a NativeRoundSource),
    Work(&'a WorkSource),
}

impl ModelAccess<'_> {
    fn requester(self) -> Option<i32> {
        match self {
            Self::Scoped(requester) => requester,
            Self::AuthenticatedDirect { user_id, .. } => Some(user_id),
            Self::NativeRound(witness) => Some(witness.requester()),
            Self::Work(source) => Some(source.requester()),
        }
    }
}

#[derive(Clone, Copy)]
enum TextWire {
    Native,
    OpenAiChat,
    OpenAiResponses,
}

async fn resolve_model(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    llm_id: i32,
    access: ModelAccess<'_>,
    operation: ModelOperation<'_>,
) -> Result<AdmittedModel, InferenceError> {
    resolve_model_for_wire(
        pool,
        encryption,
        llm_id,
        access,
        operation,
        TextWire::Native,
    )
    .await
}

// Text profile selection and physical admission must resolve the same
// connection. Both queries bind the requester at $2 and the pinned URL at $3.
// A retired catalogue entry describes a model, never a usable credential.
const TEXT_PROVIDER_JOIN: &str = "
         JOIN public.llm_providers template ON template.id=m.llm_provider_id AND template.deleted_at IS NULL
         JOIN public.llm_providers p ON p.id=CASE WHEN template.catalog_code='openai-chatgpt'
              AND template.provider_type='openai_chatgpt' AND rtrim(template.base_url,'/')=$3 THEN
                coalesce((SELECT personal.id FROM public.llm_providers personal WHERE personal.user_id=$2
                    AND personal.catalog_code='openai-chatgpt' AND personal.deleted_at IS NULL),template.id)
              ELSE template.id END";

async fn configured_model_in(
    connection: &mut PgConnection,
    llm_id: i32,
    requester: Option<i32>,
) -> Result<ConfiguredModel, InferenceError> {
    static MODEL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!(
        "SELECT m.id AS llm_id, m.llm_name AS model_name, m.code AS model_code, m.input_image, m.context_length,
                p.id AS provider_id, p.name AS provider_name,
                p.catalog_code, p.provider_type, p.base_url, p.api_key,
                NULLIF(p.oauth_credentials, '') IS NOT NULL AS has_oauth,
                p.user_id AS owner_id, (p.subscription_acknowledged AND p.is_active) AS subscription_acknowledged,
                m.is_subscription AS subscription,
                m.cost_per_input_token AS input_rate,
                m.cost_per_cached_input_token AS cached_input_rate,
                m.cost_per_output_token AS output_rate
         FROM public.llms m {TEXT_PROVIDER_JOIN}
         WHERE m.id = $1 AND m.deleted_at IS NULL AND p.deleted_at IS NULL
           AND (p.is_active OR p.catalog_code='openai-chatgpt')
           AND m.resource_type = 'model' AND m.input_text AND m.output_text
           AND (m.primary_capability = 'chat' OR m.service_capabilities ? 'chat')"
    )
    });
    sqlx::query_as(MODEL.as_str())
        .bind(llm_id)
        .bind(requester)
        .bind(crate::bridge::openai::CHATGPT_PROFILE.base_url)
        .fetch_optional(connection)
        .await
        .map_err(storage_error)?
        .ok_or(InferenceError::ModelNotFound)
}

async fn resolve_model_for_wire(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    llm_id: i32,
    access: ModelAccess<'_>,
    operation: ModelOperation<'_>,
    wire: TextWire,
) -> Result<AdmittedModel, InferenceError> {
    if llm_id <= 0 {
        return Err(InferenceError::InvalidRequest("Invalid LLM identifier"));
    }

    let mut connection = pool.acquire().await.map_err(storage_error)?;
    let model = configured_model_in(&mut connection, llm_id, access.requester()).await?;

    let credential_access = model.credential_access(access)?;
    let signed = model.signed_declaration(&mut connection).await?;
    let rejected_binding = match operation {
        ModelOperation::RetryCodex(rejected) => {
            Some(rejected.retry_binding(&model, credential_access, access)?)
        }
        _ => None,
    };
    if let Some(user_id) = access.requester() {
        budget::assert_active_user(&mut connection, user_id)
            .await
            .map_err(AdmissionError::inference_error)?;
        if matches!(
            operation,
            ModelOperation::Generate | ModelOperation::RetryCodex(_)
        ) {
            budget::check(&mut connection, user_id)
                .await
                .map_err(AdmissionError::inference_error)?;
        }
    }
    // The bridge may need its own connection and an OAuth refresh. Release the
    // model read connection before entering either of those operations.
    drop(connection);
    let managed_session = if let Some(grant) = credential_access {
        let encryption = encryption.ok_or(InferenceError::Unavailable(
            "Credential encryption is unavailable",
        ))?;
        let origin = match access {
            ModelAccess::AuthenticatedDirect { .. } => CodexOrigin::Standalone,
            ModelAccess::Work(source) => CodexOrigin::Work(source.clone()),
            ModelAccess::NativeRound(witness) => {
                let mut transaction = pool.begin().await.map_err(storage_error)?;
                let current = recheck_native_round(witness, &mut transaction).await?;
                transaction.commit().await.map_err(storage_error)?;
                CodexOrigin::NativeRound(current)
            }
            ModelAccess::Scoped(_) => return Err(InferenceError::Forbidden),
        };
        let client = provider_client()?;
        let session = if let Some(rejected) = rejected_binding {
            codex::refresh_after_rejection(pool, &client, encryption, rejected).await?
        } else {
            codex::load_session(
                pool,
                &client,
                encryption,
                model.provider_id,
                grant.owner_id,
                grant.dispatch,
            )
            .await?
        };
        Some(ManagedCodexSession {
            access: grant,
            origin,
            session,
            is_rejected_call_retry: rejected_binding.is_some(),
        })
    } else {
        None
    };
    let admitted = if let Some(declaration) = signed {
        if matches!(wire, TextWire::OpenAiResponses) {
            return Err(InferenceError::InvalidRequest(
                "This signed connection declares Chat Completions only",
            ));
        }
        model.build_signed(encryption, declaration)?
    } else {
        model.build_for_wire(encryption, managed_session, wire)?
    };
    Ok(admitted)
}

impl ConfiguredModel {
    fn signed_code(&self) -> Option<&str> {
        self.catalog_code
            .as_deref()
            .filter(|code| super::provider_signed::is_signed_code(code))
    }

    async fn signed_declaration(
        &self,
        db: &mut PgConnection,
    ) -> Result<Option<super::provider_signed::ProviderDeclaration>, InferenceError> {
        let Some(code) = self.signed_code() else {
            return Ok(None);
        };
        let declaration = super::provider_signed::resolve(db, code)
            .await
            .map_err(storage_error)?
            .filter(|declaration| {
                super::provider_signed::matches_connection(
                    declaration,
                    &self.provider_type,
                    &self.base_url,
                )
            })
            .ok_or_else(signed_unavailable)?;
        Ok(Some(declaration))
    }

    fn build_signed(
        self,
        encryption: Option<&Encryption>,
        declaration: super::provider_signed::ProviderDeclaration,
    ) -> Result<AdmittedModel, InferenceError> {
        let api_key = provider_credential(self.api_key.as_deref(), encryption)?;
        if declaration.requires_api_key() && api_key.trim().is_empty() {
            return Err(InferenceError::Unavailable(
                "The provider credential is missing",
            ));
        }
        let driver = RigDriver::new(RigProviderSettings {
            protocol: RigProtocol::for_provider(super::provider_signed::PROVIDER_TYPE, None)?,
            base_url: declaration.base_url.clone(),
            api_key,
            model: self.model_name.clone(),
        })?;
        let proof = SignedChatAdmission {
            declaration,
            llm_id: self.llm_id,
            credential_revision: signed_credential_revision(self.api_key.as_deref()),
        };
        Ok(AdmittedModel {
            driver: driver.with_context_length(self.context_length),
            provider_id: self.provider_id,
            provider_name: self.provider_name,
            provider_code: self.catalog_code,
            model_name: self.model_name,
            model_code: self.model_code,
            pricing: self.pricing,
            codex: None,
            signed: Some(proof),
            api_binding: None,
            anthropic: None,
        })
    }

    fn canonical_codex(&self) -> bool {
        self.catalog_code.as_deref() == Some("openai-chatgpt")
            && self.provider_type == "openai_chatgpt"
            && codex::is_pinned_endpoint(&self.base_url)
    }

    // Checking that an account can be selected does not authorize opening it.
    fn check_personal_connection(&self, user_id: i32) -> Result<(), InferenceError> {
        if !self.canonical_codex() {
            return Err(InferenceError::Unavailable(
                "The model connection is incomplete",
            ));
        }
        if codex_policy_denies(self.owner_id, self.connection_confirmed, user_id) {
            return Err(InferenceError::ConnectionDenied);
        }
        if !self.has_oauth {
            return Err(InferenceError::Unavailable(
                "The model connection is incomplete",
            ));
        }
        Ok(())
    }

    fn credential_access(
        &self,
        access: ModelAccess<'_>,
    ) -> Result<Option<CodexAccess>, InferenceError> {
        if self.owner_id.is_some() && self.owner_id != access.requester() && !self.canonical_codex()
        {
            return Err(InferenceError::Forbidden);
        }
        if self.catalog_code.as_deref() == Some("openai-chatgpt")
            || self.provider_type == "openai_chatgpt"
        {
            let (user_id, refresh_oauth) = match access {
                ModelAccess::AuthenticatedDirect {
                    user_id,
                    refresh_oauth,
                } => (user_id, refresh_oauth),
                ModelAccess::NativeRound(witness) => (witness.requester(), true),
                ModelAccess::Work(source) => (source.requester(), true),
                ModelAccess::Scoped(_) => return Err(InferenceError::Forbidden),
            };
            self.check_personal_connection(user_id)
                .map_err(|error| match error {
                    InferenceError::ConnectionDenied
                        if !matches!(access, ModelAccess::AuthenticatedDirect { .. }) =>
                    {
                        InferenceError::Forbidden
                    }
                    other => other,
                })?;
            return Ok(Some(CodexAccess {
                owner_id: user_id,
                dispatch: refresh_oauth,
            }));
        }
        if matches!(access, ModelAccess::NativeRound(_) | ModelAccess::Work(_)) {
            return Err(InferenceError::Forbidden);
        }
        if self.has_oauth {
            return Err(InferenceError::Unavailable(
                "The model requires an unsupported OAuth provider",
            ));
        }
        Ok(None)
    }

    fn build(
        self,
        encryption: Option<&Encryption>,
        managed_session: Option<ManagedCodexSession>,
    ) -> Result<AdmittedModel, InferenceError> {
        self.build_for_wire(encryption, managed_session, TextWire::Native)
    }

    fn build_for_wire(
        self,
        encryption: Option<&Encryption>,
        managed_session: Option<ManagedCodexSession>,
        wire: TextWire,
    ) -> Result<AdmittedModel, InferenceError> {
        let (driver, anthropic, codex) = if let Some(ManagedCodexSession {
            access,
            origin,
            session,
            is_rejected_call_retry,
        }) = managed_session
        {
            let admission = CodexAdmission {
                access,
                origin,
                provider_id: self.provider_id,
                llm_id: self.llm_id,
                model_name_digest: Sha256::digest(self.model_name.as_bytes()).into(),
                credential_revision: session.credential_revision(),
                rejected_binding: session.rejected_credential_binding(),
                is_rejected_call_retry,
            };
            let driver = RigDriver::new_codex(&self.base_url, self.model_name.clone(), session)?;
            (driver, None, Some(admission))
        } else {
            let (driver, anthropic) = self.build_api_key_transport(encryption, wire)?;
            (driver, anthropic, None)
        };
        let api_binding = codex.is_none().then(|| (
            self.provider_type.clone(), self.base_url.clone(), signed_credential_revision(self.api_key.as_deref()),
        ));
        let provider_code = self
            .catalog_code
            .or_else(|| (self.provider_type != "openai_compatible").then_some(self.provider_type));
        Ok(AdmittedModel {
            driver: driver.with_context_length(self.context_length),
            provider_id: self.provider_id,
            provider_name: self.provider_name,
            provider_code,
            model_name: self.model_name,
            model_code: self.model_code,
            pricing: self.pricing,
            codex,
            signed: None,
            api_binding,
            anthropic,
        })
    }

    fn build_api_key_transport(
        &self,
        encryption: Option<&Encryption>,
        wire: TextWire,
    ) -> Result<(RigDriver, Option<AnthropicTransport>), InferenceError> {
        let (protocol, inferred) = self.text_protocol()?;
        let protocol = match (wire, protocol) {
            (TextWire::OpenAiChat, RigProtocol::OpenAiResponses | RigProtocol::Anthropic) => {
                RigProtocol::OpenAiChat
            }
            (TextWire::OpenAiChat, RigProtocol::Compatible { dialect, .. }) => {
                RigProtocol::Compatible {
                    dialect,
                    responses: false,
                }
            }
            (TextWire::OpenAiResponses, RigProtocol::OpenAiChat | RigProtocol::Anthropic) => {
                RigProtocol::OpenAiResponses
            }
            (TextWire::OpenAiResponses, RigProtocol::Compatible { dialect, .. }) => {
                RigProtocol::Compatible {
                    dialect,
                    responses: true,
                }
            }
            (TextWire::OpenAiResponses, RigProtocol::Ollama) => {
                return Err(InferenceError::InvalidRequest(
                    "This connection does not support native Responses",
                ));
            }
            (_, protocol) => protocol,
        };
        let api_key = provider_credential(self.api_key.as_deref(), encryption)?;
        let anthropic = if protocol == RigProtocol::Anthropic {
            let mut messages = Url::parse(self.base_url.trim_end_matches('/'))
                .map_err(|_| InferenceError::Unavailable("Invalid Anthropic endpoint"))?;
            messages
                .path_segments_mut()
                .map_err(|_| InferenceError::Unavailable("Invalid Anthropic endpoint"))?
                .pop_if_empty()
                .push("messages");
            let mut credential = HeaderValue::from_str(&api_key)
                .map_err(|_| InferenceError::Unavailable("Invalid Anthropic credential"))?;
            credential.set_sensitive(true);
            Some(AnthropicTransport {
                messages,
                credential,
            })
        } else {
            None
        };
        let settings = RigProviderSettings {
            protocol,
            base_url: self.base_url.trim().into(),
            api_key,
            model: self.model_name.clone(),
        };
        let driver = if self.input_image
            && matches!(protocol, RigProtocol::Compatible { dialect, responses: true }
                if dialect == &crate::bridge::fireworks::DIALECT)
        {
            RigDriver::with_admitted_fireworks_vision(settings, !inferred)?
        } else if inferred {
            RigDriver::with_saved_endpoint(settings)?
        } else {
            RigDriver::new(settings)?
        };
        Ok((driver, anthropic))
    }

    fn text_protocol(&self) -> Result<(RigProtocol, bool), InferenceError> {
        let saved = self.catalog_code.as_deref();
        if self.signed_code().is_some() {
            return Err(signed_unavailable());
        }
        let configured = RigProtocol::for_provider(&self.provider_type, saved);
        if self.provider_type != "openai_compatible"
            || saved.is_some_and(|code| {
                configured.is_ok()
                    || matches!(
                        code,
                        "openai-chatgpt"
                            | "google-cloud-tts"
                            | "azure-speech"
                            | "elevenlabs"
                            | "byteplus"
                            | "sunoapi"
                    )
            })
        {
            return configured.map(|protocol| (protocol, false));
        }
        let Some(profile) = saved_provider_profile(&self.base_url) else {
            // A stale catalog code does not disable Python's ordinary
            // OpenAI-compatible transport for an unrecognized gateway.
            return RigProtocol::for_provider(&self.provider_type, None)
                .map(|protocol| (protocol, false));
        };
        let protocol = RigProtocol::for_provider(&self.provider_type, Some(profile))?;
        // Pydantic's Responses policy substitutes the matched profile only
        // when the stored catalog code is NULL. A stale non-NULL code can
        // still pick up the matched provider's Chat parameter policy.
        let protocol = match (saved, protocol) {
            // Legacy Anthropic uses its configured OpenAI-compatible endpoint.
            (_, RigProtocol::Anthropic) => RigProtocol::for_provider(&self.provider_type, None)?,
            (Some(_), RigProtocol::OpenAiResponses) => RigProtocol::OpenAiChat,
            (Some(_), RigProtocol::Compatible { dialect, .. }) => RigProtocol::Compatible {
                dialect,
                responses: false,
            },
            (_, protocol) => protocol,
        };
        Ok((protocol, true))
    }
}

fn signed_unavailable() -> InferenceError {
    InferenceError::Unavailable("The signed provider configuration is no longer available")
}

fn signed_credential_revision(credential: Option<&str>) -> [u8; 32] {
    Sha256::digest(credential.unwrap_or_default().as_bytes()).into()
}

/// Text admission shares the bridge catalog with model administration.
/// Endpoint identity follows its exact, case-insensitive comparison without
/// URL parsing, which would otherwise collapse distinct saved endpoints.
fn saved_provider_profile(base_url: &str) -> Option<&'static str> {
    super::provider_catalog::by_endpoint(base_url)
        .filter(|profile| profile.capabilities.contains(&"chat"))
        .map(|profile| profile.code)
}

fn provider_client() -> Result<reqwest::Client, InferenceError> {
    super::rig::provider_transport()?
        .inner()
        .cloned()
        .ok_or(InferenceError::Unavailable(
            "Could not initialize provider transport",
        ))
}

pub(super) fn provider_credential(
    stored: Option<&str>,
    encryption: Option<&Encryption>,
) -> Result<String, InferenceError> {
    let Some(value) = stored.filter(|value| !value.is_empty()) else {
        return Ok(String::new());
    };
    if let Some(plaintext) = encryption.and_then(|key| key.decrypt(value).ok()) {
        return Ok(plaintext);
    }
    // Historical API keys may be stored as plaintext. A Fernet token with the
    // wrong master key still looks like a token and must never be transmitted.
    if value.starts_with("gAAAA") {
        return Err(InferenceError::Unavailable(
            "The model provider credential could not be decrypted",
        ));
    }
    Ok(value.to_owned())
}

/// Only accounting consumes the billing flag and rates.
#[derive(Clone, Copy, Debug, Default, sqlx::FromRow)]
pub(crate) struct TokenPricing {
    #[sqlx(rename = "subscription")]
    pub(super) is_subscription: bool,
    #[sqlx(rename = "input_rate")]
    input: Option<f64>,
    #[sqlx(rename = "cached_input_rate")]
    cached_input: Option<f64>,
    #[sqlx(rename = "output_rate")]
    output: Option<f64>,
}

impl TokenPricing {
    pub(super) fn charge(&self, inference_cost: f64) -> f64 {
        if self.is_subscription {
            0.0
        } else {
            inference_cost
        }
    }

    /// Rates are USD per million tokens. Rig's input counter includes cache usage.
    pub fn cost(&self, usage: &Usage) -> Option<f64> {
        let input = self.input.filter(|rate| valid_rate(*rate))?;
        let output = self.output.filter(|rate| valid_rate(*rate))?;
        let cached_input = self.cached_input.unwrap_or(input);
        if !valid_rate(cached_input) {
            return None;
        }
        let uncached = usage
            .input_tokens
            .saturating_sub(usage.cache_read_tokens)
            .saturating_sub(usage.cache_write_tokens);
        let costs = [
            (uncached, input),
            (usage.cache_read_tokens, cached_input),
            (usage.cache_write_tokens, input),
            (usage.output_tokens, output),
        ];
        let cost: f64 = costs
            .into_iter()
            .map(|(tokens, rate)| tokens as f64 * (rate / 1_000_000.0))
            .sum();
        cost.is_finite().then_some(cost)
    }

    pub(crate) fn evidence(&self, usage: &Usage) -> Value {
        let total_tokens = usage.input_tokens.saturating_add(usage.output_tokens);
        // A provider can explicitly report zero tokens. Preserve that evidence
        // while leaving omitted usage counters unvalued.
        if (total_tokens == 0 && usage.token_quality != UsageQuality::Exact)
            || self.cost(usage).is_none()
        {
            return json!({
                "version": "llm-cost/v1",
                "currency": "USD",
                "source": "unknown",
            });
        }
        json!({
            "version": "llm-cost/v1",
            "currency": "USD",
            "source": "pricing",
            "input_rate": self.input,
            "cached_input_rate": self.cached_input,
            "output_rate": self.output,
            "input_includes_cache": true,
            "counters": {
                "input_tokens": usage.input_tokens,
                "output_tokens": usage.output_tokens,
                "total_tokens": total_tokens,
                "cache_read_tokens": usage.cache_read_tokens,
                "cache_write_tokens": usage.cache_write_tokens,
                "reasoning_tokens": usage.reasoning_tokens,
            },
        })
    }
}

fn valid_rate(rate: f64) -> bool {
    rate.is_finite() && rate >= 0.0
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum AdmissionError {
    Inference(InferenceError),
    ProviderCapacity,
    BudgetBusy,
    BudgetExhausted,
    SharedRound,
}

impl AdmissionError {
    pub(crate) fn inference_error(self) -> InferenceError {
        match self {
            Self::Inference(error) => error,
            Self::ProviderCapacity => {
                InferenceError::Unavailable("The model provider is at capacity")
            }
            Self::BudgetBusy => {
                InferenceError::Unavailable("Another inference occupies this budget")
            }
            Self::BudgetExhausted => InferenceError::BudgetExhausted,
            Self::SharedRound => {
                InferenceError::Unavailable("This shared response has no single budget owner")
            }
        }
    }
}

impl From<sqlx::Error> for AdmissionError {
    fn from(error: sqlx::Error) -> Self {
        Self::Inference(storage_error(error))
    }
}

fn codex_policy_denies(owner_id: Option<i32>, acknowledged: bool, requester_id: i32) -> bool {
    owner_id != Some(requester_id) || !acknowledged
}

/// Verify that the primary is still denied when the worker admits the alternate.
pub(crate) async fn lock_connection_denial(
    connection: &mut PgConnection,
    llm_id: i32,
    requester_id: i32,
) -> Result<bool, sqlx::Error> {
    // Keep an absent owner binding stable through fallback admission, even
    // when an editor assigns a staged card concurrently.
    sqlx::query("SELECT pg_advisory_xact_lock(5497933, 2)")
        .execute(&mut *connection)
        .await?;
    let template: Option<String> = sqlx::query_scalar(
        "SELECT p.base_url
         FROM llms m JOIN llm_providers p ON p.id = m.llm_provider_id
         WHERE m.id = $1 AND m.deleted_at IS NULL AND p.deleted_at IS NULL
           AND m.resource_type = 'model' AND m.input_text AND m.output_text
           AND (m.primary_capability = 'chat' OR m.service_capabilities ? 'chat')
           AND p.catalog_code = 'openai-chatgpt' AND p.provider_type = 'openai_chatgpt'
         FOR NO KEY UPDATE OF p, m",
    )
    .bind(llm_id)
    .fetch_optional(&mut *connection)
    .await?;
    if !template.as_deref().is_some_and(codex::is_pinned_endpoint) {
        return Ok(false);
    }
    let personal: Option<(String, bool)> = sqlx::query_as(
        "SELECT base_url, subscription_acknowledged AND is_active FROM llm_providers
         WHERE catalog_code='openai-chatgpt' AND user_id=$1 AND deleted_at IS NULL FOR NO KEY UPDATE",
    )
    .bind(requester_id)
    .fetch_optional(connection)
    .await?;
    Ok(personal.is_none_or(|(endpoint, acknowledged)| {
        codex::is_pinned_endpoint(&endpoint) && !acknowledged
    }))
}

/// Serialize admission on the provider. The caller inserts its
/// physical call and permit before committing, with no network work in this transaction.
pub(crate) async fn lock_physical_admission(
    connection: &mut PgConnection,
    provider_id: i32,
    llm_id: i32,
    priority: i32,
    requester_user_id: Option<i32>,
    round_id: Option<Uuid>,
    credential: Option<&CodexAdmission>,
) -> Result<DateTime<Utc>, AdmissionError> {
    if credential.is_some_and(|proof| proof.is_native_round() || proof.work_source().and_then(WorkSource::round_id) != round_id) {
        return Err(AdmissionError::Inference(InferenceError::Forbidden));
    }
    lock_model_physical_admission(
        connection,
        provider_id,
        llm_id,
        priority,
        requester_user_id,
        round_id,
        credential,
    )
    .await
}

/// A managed Chat call revalidates the native source in the permit transaction.
pub(crate) async fn lock_native_codex_physical_admission(
    transaction: &mut Transaction<'_, Postgres>,
    request: &InferenceRequest,
    provider_id: i32,
    priority: i32,
    proof: &CodexAdmission,
) -> Result<DateTime<Utc>, AdmissionError> {
    let original = proof
        .native_round_source()
        .filter(|witness| witness.permits(request))
        .ok_or(AdmissionError::Inference(InferenceError::Forbidden))?;
    let live = recheck_native_round(original, transaction)
        .await
        .map_err(AdmissionError::Inference)?;
    let started_at = lock_model_physical_admission(
        transaction,
        provider_id,
        request.llm_id,
        priority,
        Some(live.requester()),
        Some(live.round_id()),
        Some(proof),
    )
    .await?;
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **transaction)
        .await?;
    if now >= live.lease_until() {
        return Err(AdmissionError::Inference(InferenceError::Forbidden));
    }
    Ok(started_at)
}

async fn recheck_native_round(
    witness: &NativeRoundSource,
    transaction: &mut Transaction<'_, Postgres>,
) -> Result<NativeRoundSource, InferenceError> {
    witness
        .recheck(transaction)
        .await
        .map_err(|error| match error {
            InferenceError::ConnectionDenied => InferenceError::Forbidden,
            _ => error,
        })
}

async fn physical_model(
    connection: &mut PgConnection,
    provider_id: i32,
    llm_id: i32,
    requester_user_id: Option<i32>,
    credential: Option<&CodexAdmission>,
    lock: bool,
) -> Result<Option<(i32, String)>, sqlx::Error> {
    const MODEL: &str = "SELECT coalesce(p.max_concurrent_calls,
                        CASE WHEN p.provider_type = 'ollama' OR p.catalog_code IS NULL
                             THEN 1 ELSE 10 END), m.llm_name
           FROM llm_providers p JOIN llms m ON m.id=$2
           JOIN llm_providers template ON template.id=m.llm_provider_id AND template.deleted_at IS NULL
          WHERE p.id = $1 AND m.id = $2 AND p.deleted_at IS NULL AND m.deleted_at IS NULL
            AND p.is_active AND m.resource_type = 'model' AND m.input_text AND m.output_text
            AND (m.primary_capability = 'chat' OR m.service_capabilities ? 'chat')
            AND (p.user_id IS NULL OR p.user_id = $3)
            AND (CASE WHEN $4 THEN
                  template.catalog_code='openai-chatgpt' AND template.provider_type='openai_chatgpt'
                  AND rtrim(template.base_url,'/')=$5
                  AND p.catalog_code = 'openai-chatgpt' AND p.provider_type = 'openai_chatgpt'
                  AND p.user_id = $3 AND p.subscription_acknowledged
                  AND NULLIF(p.oauth_credentials, '') IS NOT NULL
                ELSE
                  template.id=p.id AND p.catalog_code IS DISTINCT FROM 'openai-chatgpt' AND p.provider_type <> 'openai_chatgpt'
                  AND NULLIF(p.oauth_credentials, '') IS NULL
                END)";
    // Work can already hold a shared model lock when it reads the provider.
    // Share that read lock to avoid waiting on Work while holding the provider.
    // Model edits still wait, and only the provider serializes permit allocation.
    static LOCKED: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!("{MODEL} FOR NO KEY UPDATE OF p, template FOR SHARE OF m")
    });
    sqlx::query_as(if lock { LOCKED.as_str() } else { MODEL })
        .bind(provider_id)
        .bind(llm_id)
        .bind(requester_user_id)
        .bind(credential.is_some())
        .bind(crate::bridge::openai::CHATGPT_PROFILE.base_url)
        .fetch_optional(connection)
        .await
}

/// A scheduling hint after a real capacity refusal. Neither query locks
/// the provider or reserves a permit. An ineligible or missing model goes
/// through full admission to obtain the authoritative refusal.
pub(super) async fn anthropic_still_saturated(
    connection: &mut PgConnection,
    provider_id: i32,
    llm_id: i32,
    priority: i32,
    requester: Option<i32>,
) -> Result<bool, InferenceError> {
    let Some((limit, _)) = physical_model(connection, provider_id, llm_id, requester, None, false)
        .await
        .map_err(storage_error)?
    else {
        return Ok(false);
    };
    match check_provider_capacity(connection, provider_id, priority, limit, false).await {
        Ok(()) => Ok(false),
        Err(AdmissionError::ProviderCapacity) => Ok(true),
        Err(error) => Err(error.inference_error()),
    }
}

async fn lock_model_physical_admission(
    connection: &mut PgConnection,
    provider_id: i32,
    llm_id: i32,
    priority: i32,
    requester_user_id: Option<i32>,
    round_id: Option<Uuid>,
    credential: Option<&CodexAdmission>,
) -> Result<DateTime<Utc>, AdmissionError> {
    if credential.is_some_and(|proof| {
        !proof.access.dispatch
            || requester_user_id != Some(proof.access.owner_id)
            || provider_id != proof.provider_id
            || llm_id != proof.llm_id
    }) {
        return Err(AdmissionError::Inference(InferenceError::Forbidden));
    }
    let admitted = physical_model(
        connection, provider_id, llm_id, requester_user_id, credential, true,
    )
    .await?;
    let Some((limit, model_name)) = admitted else {
        if let Some(proof) = credential
            && lock_connection_denial(connection, llm_id, proof.access.owner_id).await?
        {
            let error = if proof.is_native_round() || proof.work_source().is_some() {
                InferenceError::Forbidden
            } else {
                InferenceError::ConnectionDenied
            };
            return Err(AdmissionError::Inference(error));
        }
        return Err(AdmissionError::Inference(InferenceError::Unavailable(
            "The model provider is no longer available",
        )));
    };
    if let Some(proof) = credential {
        if !proof.matches_model_name(&model_name) {
            return Err(AdmissionError::Inference(InferenceError::Unavailable(
                "The admitted ChatGPT model changed before dispatch",
            )));
        }
        let revision =
            codex::current_credential_revision(connection, provider_id, proof.access.owner_id)
                .await
                .map_err(AdmissionError::Inference)?;
        if revision != proof.credential_revision {
            return Err(AdmissionError::Inference(InferenceError::Unavailable(
                "The model provider credentials changed during admission",
            )));
        }
    }
    // The locked predicate above requires exactly the shared Codex pool
    // for managed credentials, and excludes it for all other requests.
    check_provider_capacity(connection, provider_id, priority, limit, credential.is_some()).await?;
    budget::admit(connection, requester_user_id, round_id).await
}

async fn check_provider_capacity(
    connection: &mut PgConnection,
    provider_id: i32,
    priority: i32,
    limit: i32,
    shared: bool,
) -> Result<(), AdmissionError> {
    // Admission holds the provider row until permit insertion and requires
    // a fresh snapshot. An unlocked hint may only defer and cannot admit.
    let limit = if shared {
        super::provider_capacity::lock(connection).await?;
        super::provider_capacity::limit(connection).await?
    } else {
        limit
    };
    if limit <= 0 {
        return Ok(());
    }
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE priority = 2),
                count(*) FILTER (WHERE priority = $2)
           FROM llm_provider_permits
          WHERE (NOT $3 AND provider_id = $1)
             OR ($3 AND provider_id IN (SELECT id FROM llm_providers
                                         WHERE catalog_code = 'openai-chatgpt'))",
    )
    .bind(provider_id)
    .bind(priority)
    .bind(shared)
    .fetch_one(connection)
    .await?;
    if !provider_has_capacity(i64::from(limit), priority, counts) {
        return Err(AdmissionError::ProviderCapacity);
    }
    Ok(())
}

fn provider_has_capacity(limit: i64, priority: i32, counts: (i64, i64, i64)) -> bool {
    let (total, background, same_priority) = counts;
    if total >= limit {
        return false;
    }
    if limit == 1 {
        return true;
    }
    if priority == 2 {
        return background < (limit - 2).max(1);
    }
    limit == 2 || same_priority + background < limit - 1
}

pub(crate) async fn insert_permit(
    connection: &mut PgConnection,
    call_id: Uuid,
    provider_id: i32,
    priority: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO llm_provider_permits (call_id, provider_id, priority, expires_at)
         VALUES ($1, $2, $3, clock_timestamp() + interval '3 minutes')",
    )
    .bind(call_id)
    .bind(provider_id)
    .bind(priority)
    .execute(connection)
    .await?;
    Ok(())
}

pub(crate) async fn release_permit(
    connection: &mut PgConnection,
    call_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "WITH released AS (
            DELETE FROM llm_provider_permits WHERE call_id = $1 RETURNING provider_id
         )
         SELECT pg_notify('llm_provider_capacity',
                CASE WHEN p.catalog_code = 'openai-chatgpt' THEN '0' ELSE provider_id::text END)
           FROM released JOIN llm_providers p ON p.id = released.provider_id",
    )
    .bind(call_id)
    .execute(connection)
    .await?;
    Ok(())
}

fn storage_error(error: sqlx::Error) -> InferenceError {
    let code = error
        .as_database_error()
        .and_then(|database| database.code());
    tracing::error!(?code, "Model admission database operation failed");
    InferenceError::Storage
}

#[cfg(test)]
pub(super) async fn running_background_call(
    transaction: &mut PgConnection,
    user: i32,
    model: i32,
    provider: i32,
    started: DateTime<Utc>,
) -> Uuid {
    let running_call = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO llm_calls (
            id, user_id, llm_id, provider_name, requested_model, effective_model,
            status, stream, request_messages, prompt, system_prompt, response_text,
            reasoning, tool_calls, usage, input_tokens, output_tokens, total_tokens,
            cache_read_tokens, cache_write_tokens, reasoning_tokens, duration,
            started_at, created_at, updated_at
         ) VALUES (
            $1, $2, $3, 'Synthetic fixture', 'synthetic-model', 'synthetic-model',
            'running', true, '[]', '', '', '', '', '[]', '{}', 0, 0, 0, 0, 0, 0, 0,
            $4, $4, $4
         )",
    )
    .bind(running_call)
    .bind(user)
    .bind(model)
    .bind(started)
    .execute(&mut *transaction)
    .await
    .unwrap();
    insert_permit(transaction, running_call, provider, 2)
        .await
        .unwrap();
    running_call
}

#[cfg(test)]
#[path = "tests/model_admission/mod.rs"]
mod tests;

pub(crate) async fn contact_budget_blocked(
    db: &mut PgConnection,
    user: i32,
) -> Result<bool, InferenceError> {
    match budget::check(db, user).await {
        Ok(()) => Ok(false),
        Err(AdmissionError::BudgetExhausted | AdmissionError::BudgetBusy) => Ok(true),
        Err(error) => Err(error.inference_error()),
    }
}
