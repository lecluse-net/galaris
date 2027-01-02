//! Named Decision profiles and the model bindings checked at physical admission.

use crate::app::inference::work_calls::WorkCalls;
use crate::modules::Turns;
use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::header::HeaderValue;
use rig_reqwest::ReqwestClient;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::{
    app::inference::{
        contracts::{InferenceError, InferenceRequest},
        decision::{DecisionQuestions, DecisionRequest, ProviderDecisionResponse},
    },
    bridge::systemone::{self, DecisionError, Protocol},
    core::crypto::Encryption,
};

use crate::app::llm::profile_selection::effective_goal_profile_id;

use super::super::store::InferenceAuthority;

/// Private message inputs stay bound to the original source through queued
/// retries. Both checks are local and never open an interactive approval.
pub(crate) struct MessageSource {
    pub owns: fn(Uuid, &InferenceRequest, &InferenceAuthority, &DecisionProfileBinding) -> bool,
    pub lock_input: for<'a, 't> fn(
        &'a mut sqlx::Transaction<'t, sqlx::Postgres>,
        Uuid,
        &'a InferenceRequest,
        &'a InferenceAuthority,
        &'a DecisionProfileBinding,
    ) -> crate::core::events::Reply<'a, Result<(), InferenceError>>,
}

pub(crate) static MESSAGE_SOURCE: std::sync::OnceLock<MessageSource> = std::sync::OnceLock::new();

pub(crate) fn message_source() -> &'static MessageSource {
    #[cfg(test)]
    crate::bind_domain_adapters();
    MESSAGE_SOURCE.get().expect("message source bound at startup")
}
use super::super::{ store::Claim};
use super::{
    AdmissionError, AdmittedModel, CodexAdmission, ConfiguredModel, ModelAccess,
    TEXT_PROVIDER_JOIN, TokenPricing, WorkSource, admit_work_model, budget,
    check_provider_capacity, provider_credential, storage_error,
};

#[cfg(test)]
#[path = "../tests/model_admission/decision/mod.rs"]
mod tests;

/// A durable route issued from one named profile for the authenticated requester.
/// This snapshot contains only identifiers and fingerprints of non-secret settings.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DecisionProfileBinding {
    pub selector: String,
    // Explicit Process models have no profile row. Existing serialized
    // profile bindings still carry the same integer identifier.
    pub profile_id: Option<i32>,
    pub reasoning_effort: Option<String>,
    requester: i32,
    profile_fingerprint: String,
    primary: ModelBinding,
    text_fallback: Option<ModelBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    decision_backup: Option<(i32, ModelBinding)>,
    #[serde(default, skip_serializing_if = "DecisionUsage::is_profile")]
    usage: DecisionUsage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    goal_agent_id: Option<i32>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum DecisionUsage {
    #[default]
    Profile,
    WorkDispatch,
    DreamTopic {
        agent_id: i32,
    },
    GoalTracking,
    ProcessGate {
        agent_id: i32,
    },
    ProcessReply {
        agent_id: i32,
    },
    LabRun {
        run_id: Uuid,
    },
    ContactOwner {
        agent_id: i32,
    },
    QuestionReply { agent_id:i32, role_id:Option<i32>, room:Uuid, #[serde(default,skip_serializing_if="Option::is_none")] external:Option<Uuid> },
    MemoryDuplicate {
        agent_id: i32,
        role_id: Option<i32>,
    },
}

impl DecisionUsage {
    fn work_text_owner(self, leg: Leg, requester: i32) -> Option<i32> {
        (self == Self::WorkDispatch && leg == Leg::Text).then_some(requester)
    }

    fn is_profile(&self) -> bool {
        *self == Self::Profile
    }
}

impl DecisionProfileBinding {
    /// Explicit Lab models cannot select a named profile or any fallback.
    pub(crate) fn lab_run(&self) -> Option<Uuid> {
        if let DecisionUsage::LabRun { run_id } = self.usage
            && !run_id.is_nil()
            && self.requester > 0
            && self.primary.llm_id > 0
            && self.profile_id.is_none()
            && self.reasoning_effort.is_none()
            && self.goal_agent_id.is_none()
            && self.text_fallback.is_none()
            && self.decision_backup.is_none()
            && self.selector == format!("lab/model/{}", self.primary.llm_id)
            && self.profile_fingerprint == fingerprint(json!({"lab_run":run_id}))
        {
            return Some(run_id);
        }
        None
    }

    pub(crate) fn dream_agent(&self) -> Option<i32> {
        if let DecisionUsage::DreamTopic { agent_id } = self.usage
            && agent_id > 0
            && self.goal_agent_id.is_none()
        {
            Some(agent_id)
        } else {
            None
        }
    }

    pub(crate) fn process_agent(&self) -> Option<i32> {
        if let DecisionUsage::ProcessGate { agent_id } = self.usage
            && agent_id > 0
            && self.profile_id.is_none_or(|id| id > 0)
            && self.text_fallback.is_none()
            && self.goal_agent_id.is_none()
            && self.reasoning_effort.is_none()
            && self.selector == format!("process/model/{}", self.primary.llm_id)
            && self.profile_fingerprint.is_empty()
        {
            return Some(agent_id);
        }
        None
    }

    pub(crate) fn process_reply_agent(&self) -> Option<i32> {
        if let DecisionUsage::ProcessReply { agent_id } = self.usage
            && agent_id > 0
            && self.goal_agent_id.is_none()
            && self.decision_backup.is_none()
        {
            return Some(agent_id);
        }
        None
    }

    pub(crate) fn contact_agent(&self) -> Option<i32> {
        if let DecisionUsage::ContactOwner { agent_id } = self.usage
            && agent_id > 0
            && self.goal_agent_id.is_none()
        {
            return Some(agent_id);
        }
        None
    }

    pub(crate) async fn authorize_contact_text(
        &self,
        db: &mut PgConnection,
        requester: i32,
        text_model: i32,
    ) -> Result<(), InferenceError> {
        self.contact_agent().ok_or(InferenceError::Forbidden)?;
        self.recheck_profile(db, requester, true).await?;
        let current = read_memory_profile(db, self.profile_id.ok_or(CHANGED_PROFILE)?, true)
            .await
            .map_err(storage_error)?
            .ok_or(CHANGED_PROFILE)?;
        if current.text_standard_llm_id != Some(text_model) {
            return Err(CHANGED_PROFILE);
        }
        check_requester(db, requester, true).await
    }

    pub(crate) fn question_scope(&self) -> Option<(i32, Option<i32>,Uuid,Option<Uuid>)> {
        if let DecisionUsage::QuestionReply {agent_id,role_id,room,external}=self.usage
            && agent_id>0 && self.goal_agent_id.is_none() {
            return Some((agent_id,role_id,room,external));
        }
        None
    }

    pub(crate) fn memory_scope(&self) -> Option<(i32, Option<i32>)> {
        if let DecisionUsage::MemoryDuplicate { agent_id, role_id } = self.usage
            && agent_id > 0
            && self.goal_agent_id.is_none()
        {
            return Some((agent_id, role_id));
        }
        None
    }

    pub(crate) fn is_direct_profile(&self) -> bool {
        self.usage == DecisionUsage::Profile && self.goal_agent_id.is_none()
    }

    pub(crate) fn goal_agent_id(&self) -> Option<i32> {
        if self.usage == DecisionUsage::GoalTracking && self.text_fallback.is_none() {
            self.goal_agent_id.filter(|agent| *agent > 0)
        } else {
            None
        }
    }

    pub(crate) fn is_work_dispatch(&self) -> bool {
        self.usage == DecisionUsage::WorkDispatch
    }

    pub(crate) fn primary_llm_id(&self) -> i32 {
        self.primary.llm_id
    }

    pub(crate) fn primary_provider_code(&self) -> &str {
        self.primary.decision_code()
    }

    pub(crate) fn text_fallback_llm_id(&self) -> Option<i32> {
        self.text_fallback.as_ref().map(|model| model.llm_id)
    }

    pub(crate) fn has_text_fallback(&self) -> bool {
        self.text_fallback.is_some()
    }

    pub(crate) fn decision_alternate(&self) -> Option<(i32, i32)> {
        self.process_agent()?;
        let primary = self.profile_id?;
        let (profile, model) = self.decision_backup.as_ref()?;
        (*profile > 0 && *profile != primary && self.primary.llm_id != model.llm_id)
            .then_some((*profile, model.llm_id))
    }

    pub(crate) fn has_alternate(&self) -> bool {
        self.has_text_fallback() || self.decision_alternate().is_some()
    }

    fn model(&self, leg: Leg) -> Result<&ModelBinding, InferenceError> {
        match leg {
            Leg::Primary => Ok(&self.primary),
            Leg::Backup if self.decision_alternate().is_some() => Ok(&self
                .decision_backup
                .as_ref()
                .ok_or(InferenceError::Forbidden)?
                .1),
            Leg::Backup => Err(InferenceError::Forbidden),
            Leg::Text => self.text_fallback.as_ref().ok_or(InferenceError::Forbidden),
        }
    }

    async fn recheck_profile(
        &self,
        connection: &mut PgConnection,
        requester: i32,
        lock: bool,
    ) -> Result<(), InferenceError> {
        if self.requester != requester || requester < 1 {
            return Err(InferenceError::Forbidden);
        }
        if matches!(self.usage, DecisionUsage::LabRun { .. }) && self.lab_run().is_none() {
            return Err(InferenceError::Forbidden);
        }
        if self.process_agent().is_some() || self.lab_run().is_some() {
            // The owning domain authorizes this exact model and occurrence
            // in the journal. Model admission still verifies the live account.
            return Ok(());
        }
        let profile_id = self.profile_id.ok_or(CHANGED_PROFILE)?;
        let profile = if let Some(agent) = self
            .memory_scope()
            .map(|s| s.0)
            .or_else(|| self.contact_agent())
            .or_else(|| self.dream_agent())
        {
            let selected = effective_goal_profile_id(connection, agent, lock)
                .await
                .map_err(storage_error)?
                .ok_or(CHANGED_PROFILE)?;
            read_memory_profile(connection, selected, lock).await
        } else if let Some(agent) = self.process_reply_agent().or_else(|| self.question_scope().map(|s|s.0)) {
            let selected = effective_goal_profile_id(connection, agent, lock)
                .await
                .map_err(storage_error)?
                .ok_or(CHANGED_PROFILE)?;
            read_process_reply_profile(connection, selected, lock).await
        } else if let Some(agent) = self.goal_agent_id() {
            let selected = effective_goal_profile_id(connection, agent, lock)
                .await
                .map_err(storage_error)?
                .ok_or(CHANGED_PROFILE)?;
            read_goal_tracking_profile(connection, selected, lock).await
        } else if self.is_work_dispatch() && self.goal_agent_id.is_none() {
            read_work_dispatch_profile(connection, profile_id, lock).await
        } else if self.is_direct_profile() {
            read_profile(connection, selector_profile(&self.selector)?, lock).await
        } else {
            return Err(InferenceError::Forbidden);
        }
        .map_err(storage_error)?
        .ok_or(CHANGED_PROFILE)?;
        if profile.id != profile_id
            || profile.fingerprint() != self.profile_fingerprint
            || profile.effort() != self.reasoning_effort
            || profile.decision_llm_id != Some(self.primary.llm_id)
            || self
                .text_fallback_llm_id()
                .is_some_and(|id| profile.text_id() != Some(id))
        {
            return Err(CHANGED_PROFILE);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct ModelBinding {
    llm_id: i32,
    fingerprint: String,
    // Older queued decisions used OpenRouter exclusively. Keep their exact binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    systemone_provider: Option<String>,
}

impl ModelBinding {
    fn decision_code(&self) -> &str {
        self.systemone_provider.as_deref().unwrap_or(crate::modules::LEGACY_DECISION_PROVIDER)
    }
}

pub(in crate::app::inference) fn decision_provider(
    catalog_code: Option<&str>,
    provider_type: &str,
) -> Option<(&'static str, Protocol)> {
    match (catalog_code, provider_type) {
        (Some(code), kind) => crate::app::llm::provider_catalog::by_code(code)
            .filter(|profile| profile.provider_type == kind)
            .and_then(|profile| crate::app::inference::adapters::registration(Some(profile.code))?.decision.map(|protocol| (profile.code, protocol))),
        (None, "decision") => Some(("systemone", Protocol::SystemOne)),
        (None, kind) => crate::app::llm::provider_catalog::managed(kind)
            .filter(|provider| provider.capabilities.contains(&"decision"))
            .map(|provider| (provider.code, Protocol::SystemOne)),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Leg {
    Primary,
    Backup,
    Text,
}

/// In-memory proof of the exact selected model and the credential version used
/// to initialize its transport. Credential fingerprints are never persisted.
pub(crate) struct DecisionPermit {
    profile_id: Option<i32>,
    profile_fingerprint: String,
    requester: i32,
    leg: Leg,
    binding: ModelBinding,
    provider_id: i32,
    provider_type: String,
    model_name: String,
    credential_revision: Option<[u8; 32]>,
    work_credential: Option<Box<CodexAdmission>>,
    signed: Option<crate::app::llm::provider_signed::ProviderDeclaration>,
}

impl DecisionPermit {
    pub(crate) async fn lock_signed_registry(
        &self,
        db: &mut PgConnection,
    ) -> Result<(), sqlx::Error> {
        if let Some(declaration) = &self.signed {
            crate::app::llm::provider_signed::fence(db, &declaration.code).await?;
        }
        Ok(())
    }

    pub(crate) fn work_credential(&self) -> Option<&CodexAdmission> {
        self.work_credential.as_deref()
    }

    pub(crate) fn llm_id(&self) -> i32 {
        self.binding.llm_id
    }

    pub(crate) fn provider_id(&self) -> i32 {
        self.provider_id
    }

    pub(crate) fn decision_code(&self) -> &str {
        self.binding.decision_code()
    }

    pub(crate) fn model_name(&self) -> &str {
        &self.model_name
    }

    pub(crate) fn is_text_fallback(&self) -> bool {
        self.leg == Leg::Text
    }
    pub(crate) fn is_decision_alternate(&self) -> bool {
        self.leg == Leg::Backup
    }
}

pub(crate) struct AdmittedDecisionModel {
    pub proof: DecisionPermit,
    pub provider_name: String,
    pub model_name: String,
    pub context_length: Option<i32>,
    pub pricing: TokenPricing,
    transport: ReqwestClient,
    protocol: Protocol,
    base_url: String,
    api_key: String,
}

impl AdmittedDecisionModel {
    pub(crate) async fn decide(
        &self,
        system_prompt: &str,
        prompt: &str,
        questions: &DecisionQuestions,
        timeout: Option<Duration>,
    ) -> Result<ProviderDecisionResponse, DecisionError> {
        systemone::decide(
            self.protocol,
            &self.transport,
            &self.base_url,
            &self.api_key,
            DecisionRequest {
                model: self.proof.model_name(),
                system_prompt,
                prompt,
                questions,
                timeout,
            },
        )
        .await
    }
}

const CHANGED_PROFILE: InferenceError =
    InferenceError::Unavailable("The decision profile changed after admission");
const CHANGED_MODEL: InferenceError =
    InferenceError::Unavailable("The decision model binding changed after admission");

pub(crate) async fn resolve_decision_profile(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    selector: &str,
    requester: i32,
    check_budget: bool,
) -> Result<DecisionProfileBinding, InferenceError> {
    let code = selector_profile(selector)?;
    let mut transaction = pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await
        .map_err(storage_error)?;
    check_requester(&mut transaction, requester, check_budget).await?;
    let profile = read_profile(&mut transaction, code, false)
        .await
        .map_err(storage_error)?
        .ok_or(InferenceError::ModelNotFound)?;
    let primary_id = profile
        .decision_llm_id
        .ok_or(InferenceError::ModelNotFound)?;
    let primary = read_model(&mut transaction, primary_id, false)
        .await
        .map_err(storage_error)?
        .ok_or(InferenceError::ModelNotFound)?;
    primary.authorize(Leg::Primary, requester)?;
    primary.decision_credential(encryption)?;
    let text_fallback = if let Some(id) = profile.text_id() {
        read_model(&mut transaction, id, false)
            .await
            .map_err(storage_error)?
            .filter(|model| model.authorize(Leg::Text, requester).is_ok())
            .map(|model| model.binding())
    } else {
        None
    };
    transaction.commit().await.map_err(storage_error)?;
    Ok(DecisionProfileBinding {
        selector: selector.to_owned(),
        profile_id: Some(profile.id),
        reasoning_effort: profile.effort(),
        requester,
        profile_fingerprint: profile.fingerprint(),
        primary: primary.binding(),
        text_fallback,
        decision_backup: None,
        usage: DecisionUsage::Profile,
        goal_agent_id: None,
    })
}

/// Freeze Work's dispatch profile inside the already-authorized admission. The
/// ordinary text slot is a fallback only and never substitutes for admission
/// of a configured, inaccessible Decision selection.
pub(crate) async fn resolve_work_dispatch_decision_in(
    connection: &mut PgConnection,
    encryption: Option<&Encryption>,
    profile_id: i32,
    requester: i32,
) -> Result<Option<(DecisionProfileBinding, String)>, InferenceError> {
    let profile = read_work_dispatch_profile(connection, profile_id, true)
        .await
        .map_err(storage_error)?
        .ok_or(InferenceError::ModelNotFound)?;
    bind_profile_in(
        connection,
        encryption,
        requester,
        profile,
        DecisionUsage::WorkDispatch,
    )
    .await
}

pub(crate) async fn resolve_contact_in(
    connection: &mut PgConnection,
    encryption: Option<&Encryption>,
    agent_id: i32,
    requester: i32,
) -> Result<(DecisionProfileBinding, i32), InferenceError> {
    resolve_dream_in(
        connection,
        encryption,
        agent_id,
        requester,
        DecisionUsage::ContactOwner { agent_id },
    )
    .await
}

pub(crate) async fn resolve_topic_in(
    connection: &mut PgConnection,
    encryption: Option<&Encryption>,
    agent_id: i32,
    requester: i32,
) -> Result<DecisionProfileBinding, InferenceError> {
    // Live topics only need a closed choice. bind_profile_in includes the
    // text fallback only when policy and current provider access allow it.
    let (binding, _) = resolve_dream_in(
        connection,
        encryption,
        agent_id,
        requester,
        DecisionUsage::DreamTopic { agent_id },
    )
    .await?;
    Ok(binding)
}

async fn resolve_dream_in(
    connection: &mut PgConnection,
    encryption: Option<&Encryption>,
    agent_id: i32,
    requester: i32,
    usage: DecisionUsage,
) -> Result<(DecisionProfileBinding, i32), InferenceError> {
    let id = effective_goal_profile_id(connection, agent_id, true)
        .await
        .map_err(storage_error)?
        .ok_or(CHANGED_PROFILE)?;
    let profile = read_memory_profile(connection, id, true)
        .await
        .map_err(storage_error)?
        .ok_or(CHANGED_PROFILE)?;
    // Owner extraction always uses Dream text, even when the profile
    // disallows a text fallback for the separate closed-choice decision.
    let text = profile.text_standard_llm_id.ok_or(CHANGED_PROFILE)?;
    let (binding, _) = bind_profile_in(connection, encryption, requester, profile, usage)
        .await?
        .ok_or(CHANGED_PROFILE)?;
    Ok((binding, text))
}

/// A profile without a decision model still uses an independent structured
/// text judgment. A configured but unavailable model must not be bypassed.
pub(crate) async fn resolve_process_reply_in(
    connection: &mut PgConnection,
    encryption: &Encryption,
    agent_id: i32,
    requester: i32,
) -> Result<Option<DecisionProfileBinding>, InferenceError> {
    let Some(id) = effective_goal_profile_id(connection, agent_id, true)
        .await
        .map_err(storage_error)? else { return Ok(None) };
    let profile = read_process_reply_profile(connection, id, true)
        .await
        .map_err(storage_error)?
        .ok_or(CHANGED_PROFILE)?;
    Ok(bind_profile_in(
        connection, Some(encryption), requester, profile, DecisionUsage::ProcessReply { agent_id },
    ).await?.map(|(binding, _)| binding))
}

pub(crate) async fn resolve_question_in(
    connection:&mut PgConnection,encryption:Option<&Encryption>,agent_id:i32,
    role_id:Option<i32>,requester:i32,room:Uuid,external:Option<Uuid>,
) -> Result<Option<DecisionProfileBinding>,InferenceError> {
    let Some(id)=effective_goal_profile_id(connection,agent_id,true).await.map_err(storage_error)?
        else {return Ok(None)};
    let profile=read_process_reply_profile(connection,id,true).await.map_err(storage_error)?.ok_or(CHANGED_PROFILE)?;
    Ok(bind_profile_in(connection,encryption,requester,profile,
        DecisionUsage::QuestionReply{agent_id,role_id,room,external}).await?.map(|(binding,_)|binding))
}

pub(crate) async fn resolve_memory_duplicate_in(
    connection: &mut PgConnection,
    encryption: Option<&Encryption>,
    agent_id: i32,
    role_id: Option<i32>,
    requester: i32,
) -> Result<DecisionProfileBinding, InferenceError> {
    let id = effective_goal_profile_id(connection, agent_id, true)
        .await
        .map_err(storage_error)?
        .ok_or(CHANGED_PROFILE)?;
    let profile = read_memory_profile(connection, id, true)
        .await
        .map_err(storage_error)?
        .ok_or(CHANGED_PROFILE)?;
    bind_profile_in(
        connection,
        encryption,
        requester,
        profile,
        DecisionUsage::MemoryDuplicate { agent_id, role_id },
    )
    .await?
    .map(|(binding, _)| binding)
    .ok_or(CHANGED_PROFILE)
}

async fn bind_profile_in(
    connection: &mut PgConnection,
    encryption: Option<&Encryption>,
    requester: i32,
    profile: ProfileRow,
    usage: DecisionUsage,
) -> Result<Option<(DecisionProfileBinding, String)>, InferenceError> {
    let Some(primary_id) = profile.decision_llm_id else {
        return Ok(None);
    };
    check_requester(connection, requester, false).await?;
    let primary = read_model(connection, primary_id, true)
        .await
        .map_err(storage_error)?
        .ok_or(InferenceError::ModelNotFound)?;
    primary.authorize(Leg::Primary, requester)?;
    primary.decision_credential(encryption)?;
    let text_fallback = if let Some(id) = profile.text_id() {
        let owner = usage.work_text_owner(Leg::Text, requester);
        read_selected_model(connection, id, true, owner)
            .await
            .map_err(storage_error)?
            .filter(|model| model.authorize(Leg::Text, requester).is_ok())
            .map(|model| model.binding())
    } else {
        None
    };
    let model_code = primary.model.model_code.clone();
    Ok(Some((
        DecisionProfileBinding {
            selector: format!("{}/decision/default", profile.code),
            profile_id: Some(profile.id),
            reasoning_effort: profile.effort(),
            requester,
            profile_fingerprint: profile.fingerprint(),
            primary: primary.binding(),
            text_fallback,
            decision_backup: None,
            usage,
            goal_agent_id: None,
        },
        model_code,
    )))
}

/// Goal's source-owned route. Freeze only the specialized Decision slot of
/// the effective profile, never a text fallback or its reasoning options.
pub(crate) async fn resolve_goal_tracking_decision_in(
    connection: &mut PgConnection,
    encryption: Option<&Encryption>,
    agent: i32,
    requester: i32,
) -> Result<Option<DecisionProfileBinding>, InferenceError> {
    let Some(profile_id) = effective_goal_profile_id(connection, agent, true)
        .await
        .map_err(storage_error)?
    else {
        return Ok(None);
    };
    let profile = read_goal_tracking_profile(connection, profile_id, true)
        .await
        .map_err(storage_error)?
        .ok_or(InferenceError::ModelNotFound)?;
    let Some(primary_id) = profile.decision_llm_id else {
        return Ok(None);
    };
    check_requester(connection, requester, false).await?;
    let primary = read_model(connection, primary_id, true)
        .await
        .map_err(storage_error)?
        .ok_or(InferenceError::ModelNotFound)?;
    primary.authorize(Leg::Primary, requester)?;
    primary.decision_credential(encryption)?;
    Ok(Some(DecisionProfileBinding {
        selector: format!("{}/decision/default", profile.code),
        profile_id: Some(profile_id),
        reasoning_effort: None,
        requester,
        profile_fingerprint: profile.fingerprint(),
        primary: primary.binding(),
        text_fallback: None,
        decision_backup: None,
        usage: DecisionUsage::GoalTracking,
        goal_agent_id: Some(agent),
    }))
}

pub(crate) async fn resolve_lab_in(
    db: &mut PgConnection,
    requester: i32,
    model: i32,
    run: Uuid,
) -> Result<Option<DecisionProfileBinding>, sqlx::Error> {
    if requester < 1 || model < 1 || run.is_nil() {
        return Ok(None);
    }
    let Some(primary) = read_model(db, model, true).await? else {
        return Ok(None);
    };
    if primary.authorize(Leg::Primary, requester).is_err() {
        return Ok(None);
    }
    Ok(Some(DecisionProfileBinding {
        selector: format!("lab/model/{model}"),
        profile_id: None,
        decision_backup: None,
        reasoning_effort: None,
        requester,
        profile_fingerprint: fingerprint(json!({"lab_run":run})),
        primary: primary.binding(),
        text_fallback: None,
        usage: DecisionUsage::LabRun { run_id: run },
        goal_agent_id: None,
    }))
}

pub(crate) async fn process_gate(
    db: &mut PgConnection,
    source: &super::super::process::Decision,
) -> Result<Option<DecisionProfileBinding>, sqlx::Error> {
    let (agent_id, requester, model) = (source.agent, source.requester, source.model);
    let Some(primary) = read_model(db, model, true).await? else {
        return Ok(None);
    };
    if primary.authorize(Leg::Primary, requester).is_err() {
        return Ok(None);
    }
    let decision_backup = if let Some(backup) = &source.backup {
        let Some(row) = read_model(db, backup.llm_id, true).await? else {
            return Ok(None);
        };
        if row.authorize(Leg::Backup, requester).is_err() {
            return Ok(None);
        }
        Some((backup.profile_id, row.binding()))
    } else {
        None
    };
    Ok(Some(DecisionProfileBinding {
        selector: format!("process/model/{model}"),
        profile_id: source.tier.as_ref().map(|m| m.profile_id),
        decision_backup,
        reasoning_effort: None,
        requester,
        profile_fingerprint: String::new(),
        primary: primary.binding(),
        text_fallback: None,
        usage: DecisionUsage::ProcessGate { agent_id },
        goal_agent_id: None,
    }))
}

#[cfg(test)]
pub(crate) async fn admit_decision_primary(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    binding: &DecisionProfileBinding,
    requester: i32,
) -> Result<AdmittedDecisionModel, InferenceError> {
    admit_specialized(pool, encryption, binding, requester, false).await
}

pub(crate) async fn admit_specialized(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    binding: &DecisionProfileBinding,
    requester: i32,
    alternate: bool,
) -> Result<AdmittedDecisionModel, InferenceError> {
    let leg = if alternate { Leg::Backup } else { Leg::Primary };
    let selected = read_bound_model(pool, binding, requester, leg).await?;
    let proof = selected.permit(binding, leg);
    let (protocol, api_key) = selected.decision_credential(encryption)?;
    Ok(AdmittedDecisionModel {
        proof,
        protocol,
        provider_name: selected.model.provider_name,
        model_name: selected.model.model_name,
        context_length: selected.model.context_length,
        pricing: selected.model.pricing,
        transport: super::super::transport::provider_transport()?,
        base_url: selected.model.base_url,
        api_key,
    })
}

pub(crate) async fn admit_decision_text(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    binding: &DecisionProfileBinding,
    requester: i32,
) -> Result<(AdmittedModel, DecisionPermit), InferenceError> {
    if binding.usage == DecisionUsage::GoalTracking {
        return Err(InferenceError::Forbidden);
    }
    let selected = read_bound_model(pool, binding, requester, Leg::Text).await?;
    build_text_model(pool, encryption, binding, selected).await
}

pub(in crate::app::inference) async fn admit_dispatch_text(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    binding: &DecisionProfileBinding,
    claim: &Claim,
    original: &InferenceRequest,
) -> Result<(AdmittedModel, DecisionPermit), InferenceError> {
    let requester = claim
        .authority
        .requester_user_id
        .ok_or(InferenceError::Forbidden)?;
    if !binding.is_work_dispatch()
        || original.purpose != "agent.dispatch"
        || original.llm_id != binding.primary_llm_id()
    {
        return Err(InferenceError::Forbidden);
    }
    let selected = read_bound_model(pool, binding, requester, Leg::Text).await?;
    if !selected.personal_work_connection {
        return build_text_model(pool, encryption, binding, selected).await;
    }
    // Prove the original Work claim before opening the requester's connection.
    // The text successor keeps the same attempt and the primary's decision scope.
    let source = Turns::model_source(
        pool,
        claim.lease.inference_id,
        original,
        &claim.authority,
    )
    .await?;
    let mut proof = selected.permit(binding, Leg::Text);
    let mut model = admit_work_model(
        pool,
        encryption,
        proof.llm_id(),
        &WorkSource::Execution(source),
        None,
    )
    .await?;
    if model.provider_id != proof.provider_id || model.model_name != proof.model_name {
        return Err(CHANGED_MODEL);
    }
    proof.work_credential = Some(Box::new(
        model.codex.take().ok_or(InferenceError::Forbidden)?,
    ));
    Ok((model, proof))
}

async fn build_text_model(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    binding: &DecisionProfileBinding,
    selected: DecisionModelRow,
) -> Result<(AdmittedModel, DecisionPermit), InferenceError> {
    if selected.personal_work_connection {
        return Err(InferenceError::Forbidden);
    }
    let mut proof = selected.permit(binding, Leg::Text);
    let signed = if selected.model.signed_code().is_some() {
        selected
            .model
            .signed_declaration(&mut *pool.acquire().await.map_err(storage_error)?)
            .await?
    } else {
        None
    };
    proof.signed.clone_from(&signed);
    let model = if let Some(declaration) = signed {
        selected.model.build_signed(encryption, declaration)?
    } else {
        selected.model.build(encryption, None)?
    };
    Ok((model, proof))
}

/// Recheck the frozen route and selected provider under the current journal
/// transaction. The caller also holds and rechecks the inference lease.
pub(crate) async fn lock_decision_admission(
    connection: &mut PgConnection,
    binding: &DecisionProfileBinding,
    proof: &DecisionPermit,
    requester: i32,
    priority: i32,
) -> Result<DateTime<Utc>, AdmissionError> {
    let expected = binding
        .model(proof.leg)
        .map_err(AdmissionError::Inference)?;
    if binding.requester != requester
        || proof.requester != requester
        || proof.profile_id != binding.profile_id
        || proof.profile_fingerprint != binding.profile_fingerprint
        || &proof.binding != expected
    {
        return Err(AdmissionError::Inference(InferenceError::Forbidden));
    }
    binding
        .recheck_profile(connection, requester, true)
        .await
        .map_err(AdmissionError::Inference)?;
    let owner = binding.usage.work_text_owner(proof.leg, requester);
    let selected = read_selected_model(connection, expected.llm_id, true, owner)
        .await?
        .ok_or(AdmissionError::Inference(CHANGED_MODEL))?;
    selected
        .authorize(proof.leg, requester)
        .map_err(AdmissionError::Inference)?;
    if selected.model.provider_id != proof.provider_id
        || selected.model.provider_type != proof.provider_type
        || selected.binding() != *expected
        || selected.personal_work_connection != proof.work_credential.is_some()
        || selected.credential_revision() != proof.credential_revision
        || selected
            .model
            .signed_declaration(connection)
            .await
            .map_err(AdmissionError::Inference)?
            != proof.signed
    {
        return Err(AdmissionError::Inference(CHANGED_MODEL));
    }
    if let Some(credential) = proof.work_credential() {
        return super::lock_model_physical_admission(
            connection,
            proof.provider_id,
            proof.llm_id(),
            priority,
            Some(requester),
            None,
            Some(credential),
        )
        .await;
    }
    check_provider_capacity(
        connection,
        proof.provider_id,
        priority,
        selected.provider_limit,
        selected.model.catalog_code.as_deref() == Some(crate::modules::SUBSCRIPTION.code),
    )
    .await?;
    budget::admit(connection, Some(requester), None).await
}

async fn read_bound_model(
    pool: &PgPool,
    binding: &DecisionProfileBinding,
    requester: i32,
    leg: Leg,
) -> Result<DecisionModelRow, InferenceError> {
    let expected = binding.model(leg)?;
    let mut transaction = pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await
        .map_err(storage_error)?;
    binding
        .recheck_profile(&mut transaction, requester, false)
        .await?;
    check_requester(&mut transaction, requester, true).await?;
    let owner = binding.usage.work_text_owner(leg, requester);
    let selected = read_selected_model(&mut transaction, expected.llm_id, false, owner)
        .await
        .map_err(storage_error)?
        .ok_or(CHANGED_MODEL)?;
    selected.authorize(leg, requester)?;
    if selected.binding() != *expected {
        return Err(CHANGED_MODEL);
    }
    transaction.commit().await.map_err(storage_error)?;
    Ok(selected)
}

async fn check_requester(
    connection: &mut PgConnection,
    requester: i32,
    check_budget: bool,
) -> Result<(), InferenceError> {
    budget::assert_active_user(connection, requester)
        .await
        .map_err(AdmissionError::inference_error)?;
    if check_budget {
        budget::check(connection, requester)
            .await
            .map_err(AdmissionError::inference_error)?;
    }
    Ok(())
}

fn selector_profile(selector: &str) -> Result<&str, InferenceError> {
    selector
        .strip_suffix("/decision/default")
        .filter(|code| !code.is_empty() && code.chars().count() <= 100 && !code.contains('/'))
        .ok_or(InferenceError::InvalidRequest(
            "Invalid decision profile selector",
        ))
}

#[derive(sqlx::FromRow)]
struct ProfileRow {
    id: i32,
    code: String,
    decision_llm_id: Option<i32>,
    text_standard_llm_id: Option<i32>,
    text_standard_reasoning_effort: Option<String>,
    decision_fallback_policy: String,
}

impl ProfileRow {
    fn text_id(&self) -> Option<i32> {
        self.text_standard_llm_id
            .filter(|_| self.decision_fallback_policy == "text_on_failure")
    }

    fn effort(&self) -> Option<String> {
        let value = self
            .text_standard_reasoning_effort
            .as_deref()?
            .trim()
            .to_ascii_lowercase();
        match value.as_str() {
            "minimal" => Some("low".to_owned()),
            "none" | "low" | "medium" | "high" | "xhigh" | "max" => Some(value),
            _ => None,
        }
    }

    fn fingerprint(&self) -> String {
        fingerprint(json!({
            "code": self.code, "decision": self.decision_llm_id, "text": self.text_id(),
            "fallback": self.decision_fallback_policy, "effort": self.effort(),
        }))
    }
}

async fn read_profile(
    connection: &mut PgConnection,
    code: &str,
    lock: bool,
) -> Result<Option<ProfileRow>, sqlx::Error> {
    let suffix = if lock { " FOR SHARE" } else { "" };
    let query = format!("SELECT id, code, decision_llm_id, text_standard_llm_id,
        text_standard_reasoning_effort, decision_fallback_policy FROM llm_profiles WHERE code=$1{suffix}");
    sqlx::query_as(sqlx::AssertSqlSafe(query.as_str()))
        .bind(code)
        .fetch_optional(connection)
        .await
}

// A human answer is independent of the optional low-cost memory slot.
async fn read_process_reply_profile(
    connection: &mut PgConnection,
    id: i32,
    lock: bool,
) -> Result<Option<ProfileRow>, sqlx::Error> {
    let suffix = if lock { " FOR SHARE" } else { "" };
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT id, code, decision_llm_id, text_standard_llm_id,
         text_standard_reasoning_effort, decision_fallback_policy FROM public.llm_profiles WHERE id=$1{suffix}"
    )))
    .bind(id)
    .fetch_optional(connection)
    .await
}

async fn read_work_dispatch_profile(
    connection: &mut PgConnection,
    id: i32,
    lock: bool,
) -> Result<Option<ProfileRow>, sqlx::Error> {
    let suffix = if lock { " FOR SHARE" } else { "" };
    // Work's Python Decision wrapper falls back to DISPATCHER (low), never
    // to the standalone Decision API's standard text slot.
    let query = format!(
        "SELECT id,code,decision_llm_id,text_low_llm_id AS text_standard_llm_id,
        text_low_reasoning_effort AS text_standard_reasoning_effort,decision_fallback_policy
        FROM llm_profiles WHERE id=$1{suffix}"
    );
    sqlx::query_as(sqlx::AssertSqlSafe(query.as_str()))
        .bind(id)
        .fetch_optional(connection)
        .await
}

async fn read_memory_profile(
    connection: &mut PgConnection,
    id: i32,
    lock: bool,
) -> Result<Option<ProfileRow>, sqlx::Error> {
    let suffix = if lock { " FOR SHARE" } else { "" };
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT id,code,decision_llm_id,text_ultra_low_llm_id AS text_standard_llm_id,
         text_ultra_low_reasoning_effort AS text_standard_reasoning_effort,decision_fallback_policy
         FROM public.llm_profiles WHERE id=$1 AND text_ultra_low_llm_id IS NOT NULL{suffix}"
    )))
    .bind(id)
    .fetch_optional(connection)
    .await
}

async fn read_goal_tracking_profile(
    connection: &mut PgConnection,
    id: i32,
    lock: bool,
) -> Result<Option<ProfileRow>, sqlx::Error> {
    let suffix = if lock { " FOR SHARE" } else { "" };
    let query = format!(
        "SELECT id,code,decision_llm_id,NULL::integer AS text_standard_llm_id,
        NULL::text AS text_standard_reasoning_effort,'disabled'::text AS decision_fallback_policy
        FROM public.llm_profiles WHERE id=$1{suffix}"
    );
    sqlx::query_as(sqlx::AssertSqlSafe(query.as_str()))
        .bind(id)
        .fetch_optional(connection)
        .await
}

#[derive(sqlx::FromRow)]
struct DecisionModelRow {
    #[sqlx(flatten)]
    model: ConfiguredModel,
    configuration: Value,
    capabilities: Value,
    input_text: bool,
    output_text: bool,
    provider_limit: i32,
    personal_work_connection: bool,
}

impl DecisionModelRow {
    fn adapter(&self) -> Result<(&'static str, Protocol), InferenceError> {
        decision_provider(
            self.model.catalog_code.as_deref(),
            &self.model.provider_type,
        )
        .ok_or(InferenceError::Unavailable(
            "The selected provider has no Decision adapter",
        ))
    }

    fn supports(&self, capability: &str) -> bool {
        self.capabilities
            .as_array()
            .is_some_and(|all| all.iter().any(|entry| entry == capability))
    }

    fn authorize(&self, leg: Leg, requester: i32) -> Result<(), InferenceError> {
        if self.personal_work_connection && leg == Leg::Text {
            self.model.check_personal_connection(requester)?;
        } else {
            self.model.credential_access(ModelAccess::Scoped(Some(requester)))?;
        }
        let capability = match leg {
            Leg::Primary | Leg::Backup => "decision",
            Leg::Text => "chat",
        };
        if !self.supports(capability) {
            return Err(InferenceError::ModelNotFound);
        }
        match leg {
            Leg::Primary | Leg::Backup => self.adapter().map(|_| ()),
            Leg::Text if !self.input_text || !self.output_text => {
                Err(InferenceError::ModelNotFound)
            }
            _ => Ok(()),
        }
    }

    fn decision_credential(
        &self,
        encryption: Option<&Encryption>,
    ) -> Result<(Protocol, String), InferenceError> {
        let (_, protocol) = self.adapter()?;
        systemone::decision_endpoint(protocol, &self.model.base_url)
            .map_err(|_| InferenceError::Unavailable("Invalid decision provider endpoint"))?;
        let key = provider_credential(self.model.api_key.as_deref(), encryption)?;
        if key.is_empty() {
            return Ok((protocol, key));
        }
        if key.trim().is_empty() || HeaderValue::from_str(&key).is_err() {
            return Err(InferenceError::Unavailable(
                "Invalid decision provider credential",
            ));
        }
        Ok((protocol, key))
    }

    fn binding(&self) -> ModelBinding {
        ModelBinding {
            llm_id: self.model.llm_id,
            systemone_provider: match self.adapter() {
                Ok((code, Protocol::SystemOne)) if self.supports("decision") => {
                    Some(code.to_owned())
                }
                _ => None,
            },
            // Same identity inputs as Python decision_binding.model_binding.
            fingerprint: fingerprint(json!({
                "model": self.model.model_name, "provider": self.model.provider_id,
                "endpoint": self.model.base_url, "catalog_code": self.model.catalog_code,
                "configuration": self.configuration, "capabilities": self.capabilities,
            })),
        }
    }

    fn credential_revision(&self) -> Option<[u8; 32]> {
        self.model
            .api_key
            .as_deref()
            .map(|stored| Sha256::digest(stored.as_bytes()).into())
    }

    fn permit(&self, binding: &DecisionProfileBinding, leg: Leg) -> DecisionPermit {
        DecisionPermit {
            profile_id: binding.profile_id,
            profile_fingerprint: binding.profile_fingerprint.clone(),
            requester: binding.requester,
            leg,
            binding: self.binding(),
            provider_id: self.model.provider_id,
            provider_type: self.model.provider_type.clone(),
            model_name: self.model.model_name.clone(),
            credential_revision: self.credential_revision(),
            work_credential: None,
            signed: None,
        }
    }
}

async fn read_model(
    connection: &mut PgConnection,
    llm_id: i32,
    lock: bool,
) -> Result<Option<DecisionModelRow>, sqlx::Error> {
    read_selected_model(connection, llm_id, lock, None).await
}

async fn read_selected_model(
    connection: &mut PgConnection,
    llm_id: i32,
    lock: bool,
    work_requester: Option<i32>,
) -> Result<Option<DecisionModelRow>, sqlx::Error> {
    let suffix = if lock {
        " FOR NO KEY UPDATE OF p, m"
    } else {
        ""
    };
    let query = format!(
        "SELECT m.id AS llm_id, m.llm_name AS model_name, m.code AS model_code, m.context_length,
            p.id AS provider_id, p.name AS provider_name, p.catalog_code, p.provider_type,
            p.base_url, p.api_key, NULLIF(p.oauth_credentials, '') IS NOT NULL AS has_oauth,
            p.user_id AS owner_id, p.subscription_acknowledged, m.is_subscription AS subscription,
            m.cost_per_input_token AS input_rate, m.cost_per_cached_input_token AS cached_input_rate,
            m.cost_per_output_token AS output_rate, p.configuration,
            m.service_capabilities AS capabilities, m.input_text, m.output_text,
            ($2::integer IS NOT NULL AND p.provider_type=$5) AS personal_work_connection,
            coalesce(p.max_concurrent_calls, CASE WHEN p.provider_type = ANY($6) OR p.catalog_code IS NULL
                 THEN 1 ELSE 10 END) AS provider_limit
         FROM llms m {TEXT_PROVIDER_JOIN}
         WHERE m.id=$1 AND m.deleted_at IS NULL AND p.deleted_at IS NULL AND p.is_active
               AND m.resource_type='model'{suffix}",
    );
    sqlx::query_as(sqlx::AssertSqlSafe(query.as_str()))
        .bind(llm_id)
        .bind(work_requester)
        .bind(crate::modules::SUBSCRIPTION.base_url)
        .bind(crate::modules::SUBSCRIPTION.code)
        .bind(crate::modules::SUBSCRIPTION.provider_type)
        .bind(crate::app::llm::provider_catalog::MANAGED_TYPES.as_slice())
        .fetch_optional(connection)
        .await
}

fn fingerprint(mut value: Value) -> String {
    value.sort_all_objects();
    format!("{:x}", Sha256::digest(value.to_string().as_bytes()))
}
