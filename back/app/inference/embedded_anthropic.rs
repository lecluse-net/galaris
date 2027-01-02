//! The embedded Claude client sends Anthropic requests under a server-issued
//! credential. The current work or Deep attempt supplies its authority.

use crate::app::inference::work_calls::WorkCalls;
use crate::modules::Turns;
use std::{collections::BTreeSet, net::SocketAddr};

use crate::bridge::claude_agent::ToolContinuation;
use axum::http::{HeaderMap, header};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        conversation::{
            approval_wait::open_resume,
            deep_tools::{
                DeepTeamDirectory, validate_live_directory_receipt, verify_list_receipts,
                verify_live_list_history,
            },
            image_input::authorize_claude_image,
            inference::{DeepClaim, DeepDriver, authorize_deep},
        },
        inference::contracts::{InferenceError, InferenceOrigin},
        messenger::native_input::ConversationImage,
        mcp::native::{Context, console::work::Grant as WorkGrant},
        services::team_directory::{self, DirectoryRead, DirectoryReads},
        inference::work_calls::{WorkClaim, WorkDriver},
    },
    core::crypto::Encryption,
};

const WORK_TOKEN: &str = "galaris-work-v1.";
const WORK_PAYLOAD: &str = "galaris:embedded-work:v1:";
const DEEP_TOKEN: &str = "galaris-deep-v1.";
const DEEP_PAYLOAD: &str = "galaris:embedded-deep:v1:";

#[cfg(test)]
#[path = "tests/support/embedded_anthropic/fixture.rs"]
pub(crate) mod fixture;
mod gateway;
mod translated;
mod image;
mod wire;

pub(crate) use gateway::routes;

/// Created only after verifying the signed execution lease and personal model scope.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct GatewaySource {
    requester: i32,
    scope: Scope,
    work_attempt: Option<Uuid>,
    model: i32,
    inference_attempt: Uuid,
    agent: i32,
    run: Uuid,
}

impl GatewaySource {
    pub(super) fn requester(&self) -> i32 { self.requester }

    pub(super) fn matches(&self, call: &super::store::CallAdmission<'_>, attempt: Option<Uuid>) -> bool {
        attempt == Some(self.inference_attempt)
            && call.agent_id == Some(self.agent) && call.llm_id == self.model
            && call.run_id == self.run && call.conversation_round_id.is_none()
            && call.work_attempt_id == self.work_attempt
            && match self.scope {
                Scope::Work(work) => call.work_id == Some(work) && call.purpose == "agent.exec"
                    && call.deep_session_id.is_none() && call.deep_submission_id.is_none(),
                Scope::Deep(session) => call.work_id.is_none() && call.purpose == "conversation.deep"
                    && call.deep_session_id == Some(session) && call.deep_submission_id == Some(self.run),
            }
    }
}
use image::ImageStamp;
pub(crate) use image::ClaudeInputImage;
use wire::{DirectoryAccess, Tools};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    Work(Uuid),
    Deep(Uuid),
}

impl Scope {
    fn prefixes(self) -> (&'static str, &'static str) {
        match self {
            Self::Work(_) => (WORK_TOKEN, WORK_PAYLOAD),
            Self::Deep(_) => (DEEP_TOKEN, DEEP_PAYLOAD),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CredentialClaims {
    // Separate from the domain attempt_id, which is a secret lease for Deep.
    #[serde(skip_serializing_if = "Option::is_none")]
    inference_attempt: Option<Uuid>,
    agent_id: i32,
    attempt_id: Uuid,
    run_id: Uuid,
    model_id: i32,
    model_code: String,
    wire_model: Option<String>,
    reasoning_effort: Option<String>,
    request_limit: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    work_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    work_lease_token: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    work_tools: Option<WorkGrant>,
    #[serde(skip_serializing_if = "Option::is_none")]
    restored_tools: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    executor_profile_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    team_directory: Option<team_directory::Binding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    team_members: Option<team_directory::Binding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_list: Option<team_directory::Binding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    team_directory_proposal: Option<DirectoryProposalScope>,
    #[serde(skip_serializing_if = "Option::is_none")]
    team_directory_resume: Option<[u8; 32]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    team_members_proposal: Option<DirectoryProposalScope>,
    #[serde(skip_serializing_if = "Option::is_none")]
    team_members_resume: Option<[u8; 32]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_list_proposal: Option<DirectoryProposalScope>,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_list_resume: Option<[u8; 32]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_image: Option<ChatImageGrant>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatImageGrant {
    source: ConversationImage,
    stamp: ImageStamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DirectoryProposalScope {
    service_id: i32,
    connection_id: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EmbeddedOrigin {
    scope: Scope,
    claims: CredentialClaims,
}

pub(crate) struct DirectoryBindings {
    pub list: Option<team_directory::Binding>,
    pub members: Option<team_directory::Binding>,
    pub agents: Option<team_directory::Binding>,
}

#[derive(Clone, Debug)]
pub(crate) struct EmbeddedAuthority {
    pub origin: InferenceOrigin,
    pub requester_user_id: Option<i32>,
    pub run_id: Uuid,
    pub agent_id: i32,
    pub model_id: i32,
    pub model_code: String,
    pub reasoning_effort: Option<String>,
    pub request_limit: Option<u32>,
    lease_until: DateTime<Utc>,
    pub purpose: &'static str,
    pub correlation_ref: String,
}

impl EmbeddedAuthority {
    async fn ensure_unexpired(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
    ) -> Result<(), InferenceError> {
        let live = sqlx::query_scalar::<_, bool>("SELECT clock_timestamp() < $1::timestamptz")
            .bind(self.lease_until)
            .fetch_one(&mut **transaction)
            .await
            .map_err(|_| InferenceError::Storage)?;
        live.then_some(()).ok_or(InferenceError::Forbidden)
    }
}

impl EmbeddedOrigin {
    pub(crate) fn for_inference_attempt(mut self, id: Uuid) -> Self {
        self.claims.inference_attempt = Some(id);
        self
    }

    pub(crate) fn with_work_tools(mut self, grant: WorkGrant, restored: Option<usize>) -> Self {
        self.claims.restored_tools = restored;
        self.claims.work_tools = Some(grant);
        self
    }

    fn tool_context(&self, requester: Option<i32>, key: &Encryption) -> Result<Context, InferenceError> {
        Ok(match self.scope {
            Scope::Work(work) => Context::Work {
                claim: self.work_claim(work),
                lease_token: self.claims.work_lease_token.ok_or(InferenceError::Forbidden)?,
            },
            Scope::Deep(session) => Context::Deep {
                terminal_at: None,
                claim: self.deep_claim(session),
                requester: requester.ok_or(InferenceError::Forbidden)?,
                key: Some(key.clone()),
            },
        })
    }

    fn work_claim(&self, work_id: Uuid) -> WorkClaim {
        let claims = &self.claims;
        WorkClaim {
            work_id,
            attempt_id: claims.attempt_id,
            run_id: claims.run_id,
            agent_id: claims.agent_id,
            model_id: claims.model_id,
            model_code: claims.model_code.clone(),
            reasoning_effort: claims.reasoning_effort.clone(),
            request_limit: claims.request_limit,
            executor_profile_effort: claims.executor_profile_effort.clone(),
            driver: WorkDriver::ClaudeEmbedded,
        }
    }

    pub(crate) fn from_work_lease(
        claim: &WorkClaim,
        wire_model: Option<String>,
        lease_token: Uuid,
    ) -> Self {
        Self {
            scope: Scope::Work(claim.work_id),
            claims: CredentialClaims {
                inference_attempt: None,
                restored_tools: None,
                work_tools: None,
                agent_id: claim.agent_id,
                attempt_id: claim.attempt_id,
                run_id: claim.run_id,
                model_id: claim.model_id,
                model_code: claim.model_code.clone(),
                wire_model,
                reasoning_effort: claim.reasoning_effort.clone(),
                request_limit: claim.request_limit,
                work_id: Some(claim.work_id),
                work_lease_token: Some(lease_token),
                executor_profile_effort: claim.executor_profile_effort.clone(),
                session_id: None,
                team_directory: None,
                team_members: None,
                agent_list: None,
                team_directory_proposal: None,
                team_directory_resume: None,
                team_members_proposal: None,
                team_members_resume: None,
                agent_list_proposal: None,
                agent_list_resume: None,
                chat_image: None,
            },
        }
    }

    pub(crate) fn from_deep(claim: &DeepClaim, wire_model: Option<String>) -> Self {
        Self {
            scope: Scope::Deep(claim.session_id),
            claims: CredentialClaims {
                inference_attempt: None,
                restored_tools: None,
                work_tools: None,
                agent_id: claim.agent_id,
                attempt_id: claim.lease_token,
                run_id: claim.submission_id,
                model_id: claim.model_id,
                model_code: claim.model_code.clone(),
                wire_model,
                reasoning_effort: claim.reasoning_effort.clone(),
                request_limit: claim.request_limit,
                work_id: None,
                work_lease_token: None,
                executor_profile_effort: None,
                session_id: Some(claim.session_id),
                team_directory: None,
                team_members: None,
                agent_list: None,
                team_directory_proposal: None,
                team_directory_resume: None,
                team_members_proposal: None,
                team_members_resume: None,
                agent_list_proposal: None,
                agent_list_resume: None,
                chat_image: None,
            },
        }
    }

    pub(crate) async fn mint(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        encryption: &Encryption,
    ) -> Result<String, InferenceError> {
        self.authorize(transaction, encryption).await?;
        self.encode(encryption)
    }

    pub(crate) async fn mint_chat_image(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        encryption: &Encryption,
        source: &ConversationImage,
        image: &ClaudeInputImage,
    ) -> Result<String, InferenceError> {
        if self.claims.chat_image.is_some() {
            return Err(InferenceError::Forbidden);
        }
        let mut scoped = self.clone();
        scoped.claims.chat_image = Some(ChatImageGrant {
            source: source.clone(),
            stamp: image.stamp(),
        });
        scoped.mint(transaction, encryption).await
    }

    fn image_stamp(&self) -> Option<&ImageStamp> {
        self.claims.chat_image.as_ref().map(|grant| &grant.stamp)
    }

    pub(crate) async fn mint_with_team_directory(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        encryption: &Encryption,
    ) -> Result<(String, Option<team_directory::Binding>), InferenceError> {
        let Scope::Deep(session_id) = self.scope else {
            return Err(InferenceError::Forbidden);
        };
        self.validate()?;
        let claim = self.deep_claim(session_id);
        let binding = DeepTeamDirectory::initial_binding(transaction, encryption, &claim).await?;
        let mut scoped = self.clone();
        scoped.claims.team_directory = binding;
        Ok((scoped.encode(encryption)?, binding))
    }

    pub(crate) async fn mint_with_directory_reads(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        encryption: &Encryption,
    ) -> Result<(String, DirectoryBindings), InferenceError> {
        let Scope::Deep(session_id) = self.scope else {
            return Err(InferenceError::Forbidden);
        };
        self.validate()?;
        let claim = self.deep_claim(session_id);
        let list = DeepTeamDirectory::initial_binding(transaction, encryption, &claim).await?;
        let members = match team_directory::lock_policy(transaction, claim.agent_id).await {
            Ok((_, team_directory::PolicyMode::Ask, _)) | Err(InferenceError::Forbidden) => None,
            Ok(_) => {
                DeepTeamDirectory::initial_binding_for(
                    transaction,
                    encryption,
                    &claim,
                    DirectoryRead::Members,
                )
                .await?
            }
            Err(error) => return Err(error),
        };
        let agents = DeepTeamDirectory::initial_binding_for(
            transaction,
            encryption,
            &claim,
            DirectoryRead::Agents,
        )
        .await?;
        let mut scoped = self.clone();
        scoped.claims.team_directory = list;
        scoped.claims.team_members = members;
        scoped.claims.agent_list = agents;
        Ok((
            scoped.encode(encryption)?,
            DirectoryBindings {
                list,
                members,
                agents,
            },
        ))
    }

    /// Mint a proposal-only credential under the current exact Ask policy.
    #[cfg(test)]
    pub(crate) async fn mint_team_directory_proposal(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        encryption: &Encryption,
    ) -> Result<(String, team_directory::PolicyScope), InferenceError> {
        self.mint_directory_proposal_for(transaction, encryption, DirectoryRead::List)
            .await
            .map(|(credential, scope, _)| (credential, scope))
    }

    pub(crate) async fn mint_directory_proposal_for(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        encryption: &Encryption,
        read: DirectoryRead,
    ) -> Result<
        (
            String,
            team_directory::PolicyScope,
            Option<team_directory::Binding>,
        ),
        InferenceError,
    > {
        let Scope::Deep(session_id) = self.scope else {
            return Err(InferenceError::Forbidden);
        };
        if self.directory_access() != DirectoryAccess::None {
            return Err(InferenceError::Forbidden);
        }
        let authority = self.authorize(transaction, encryption).await?;
        let scope =
            team_directory::lock_proposal_scope(transaction, authority.agent_id, read).await?;
        let list = if read != DirectoryRead::List {
            DeepTeamDirectory::initial_binding(
                transaction,
                encryption,
                &self.deep_claim(session_id),
            )
            .await?
        } else {
            None
        };
        authority.ensure_unexpired(transaction).await?;
        let mut scoped = self.clone();
        let proposal = Some(DirectoryProposalScope {
            service_id: scope.service_id,
            connection_id: scope.connection_id,
        });
        match read {
            DirectoryRead::List => scoped.claims.team_directory_proposal = proposal,
            DirectoryRead::Members => {
                scoped.claims.team_members_proposal = proposal;
                scoped.claims.team_directory = list;
            }
            DirectoryRead::Agents => {
                scoped.claims.agent_list_proposal = proposal;
                scoped.claims.team_directory = list;
            }
        }
        Ok((scoped.encode(encryption)?, scope, list))
    }

    pub(crate) async fn mint_team_directory_resume(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        encryption: &Encryption,
        continuation: &ToolContinuation,
    ) -> Result<String, InferenceError> {
        let Scope::Deep(session_id) = self.scope else {
            return Err(InferenceError::Forbidden);
        };
        if self.directory_access() != DirectoryAccess::None {
            return Err(InferenceError::Forbidden);
        }
        let live = open_resume(transaction, encryption, &self.deep_claim(session_id)).await?;
        if live.id != continuation.id
            || live.read() != continuation.read()
            || live.commitment() != continuation.commitment()
        {
            return Err(InferenceError::Forbidden);
        }
        let mut scoped = self.clone();
        match live.read() {
            DirectoryRead::List => scoped.claims.team_directory_resume = Some(live.commitment()),
            DirectoryRead::Members => scoped.claims.team_members_resume = Some(live.commitment()),
            DirectoryRead::Agents => scoped.claims.agent_list_resume = Some(live.commitment()),
        }
        scoped.encode(encryption)
    }

    fn deep_claim(&self, session_id: Uuid) -> DeepClaim {
        let claims = &self.claims;
        DeepClaim {
            session_id,
            submission_id: claims.run_id,
            lease_token: claims.attempt_id,
            agent_id: claims.agent_id,
            model_id: claims.model_id,
            model_code: claims.model_code.clone(),
            reasoning_effort: claims.reasoning_effort.clone(),
            request_limit: claims.request_limit,
            driver: DeepDriver::ClaudeEmbedded,
        }
    }

    fn directory_access(&self) -> DirectoryAccess {
        let mut reads = DirectoryReads::NONE;
        if self.claims.team_directory.is_some() {
            reads.insert(DirectoryRead::List);
        }
        if self.claims.team_members.is_some() {
            reads.insert(DirectoryRead::Members);
        }
        if self.claims.agent_list.is_some() {
            reads.insert(DirectoryRead::Agents);
        }
        if self.claims.agent_list_proposal.is_some() {
            reads.insert(DirectoryRead::Agents);
            DirectoryAccess::ProposeScoped(DirectoryRead::Agents, reads)
        } else if let Some(commitment) = self.claims.agent_list_resume {
            DirectoryAccess::ResumeAgents(commitment)
        } else if self.claims.team_members_proposal.is_some() {
            reads.insert(DirectoryRead::Members);
            DirectoryAccess::ProposeScoped(DirectoryRead::Members, reads)
        } else if reads != DirectoryReads::NONE {
            DirectoryAccess::Read(reads)
        } else if self.claims.team_directory_proposal.is_some() {
            DirectoryAccess::Propose
        } else if let Some(commitment) = self.claims.team_directory_resume {
            DirectoryAccess::Resume(commitment)
        } else if let Some(commitment) = self.claims.team_members_resume {
            DirectoryAccess::ResumeMembers(commitment)
        } else if let Some(grant) = self.claims.work_tools {
            DirectoryAccess::Work(grant)
        } else {
            DirectoryAccess::None
        }
    }

    async fn authorize_team_directory(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        tools: Tools,
    ) -> Result<(), InferenceError> {
        if !matches!(self.scope, Scope::Deep(_)) {
            return Err(InferenceError::Forbidden);
        }
        match tools {
            Tools::EnabledDirectory { required, .. } => {
                for read in required.iter() {
                    let expected = match read {
                        DirectoryRead::List => self.claims.team_directory,
                        DirectoryRead::Members => self.claims.team_members,
                        DirectoryRead::Agents => self.claims.agent_list,
                    }
                    .ok_or(InferenceError::Forbidden)?;
                    if team_directory::authorize_read(transaction, self.claims.agent_id, read)
                        .await?
                        != expected
                    {
                        return Err(InferenceError::Forbidden);
                    }
                }
                Ok(())
            }
            Tools::Proposal | Tools::ScopedProposal { .. } => {
                let (read, proposal) = if tools == Tools::Proposal {
                    (DirectoryRead::List, self.claims.team_directory_proposal)
                } else if matches!(
                    tools,
                    Tools::ScopedProposal {
                        read: DirectoryRead::Agents,
                        ..
                    }
                ) {
                    (DirectoryRead::Agents, self.claims.agent_list_proposal)
                } else {
                    (DirectoryRead::Members, self.claims.team_members_proposal)
                };
                let proposal = proposal.ok_or(InferenceError::Forbidden)?;
                let scope =
                    team_directory::lock_proposal_scope(transaction, self.claims.agent_id, read)
                        .await?;
                (scope.service_id == proposal.service_id
                    && scope.connection_id == proposal.connection_id)
                    .then_some(())
                    .ok_or(InferenceError::Forbidden)
            }
            _ => Err(InferenceError::Forbidden),
        }
    }

    fn encode(&self, encryption: &Encryption) -> Result<String, InferenceError> {
        self.validate()?;
        let (token_prefix, payload_prefix) = self.scope.prefixes();
        let payload = serde_json::to_string(&self.claims).map_err(|_| InferenceError::Storage)?;
        let token = encryption.encrypt(&format!("{payload_prefix}{payload}"));
        Ok(format!("{token_prefix}{token}"))
    }

    fn decode(encryption: &Encryption, credential: &str) -> Result<Self, InferenceError> {
        let (token, payload_prefix) = if let Some(token) = credential.strip_prefix(WORK_TOKEN) {
            (token, WORK_PAYLOAD)
        } else if let Some(token) = credential.strip_prefix(DEEP_TOKEN) {
            (token, DEEP_PAYLOAD)
        } else {
            // Ordinary rounds use the internal harness. Their formerly reserved
            // token prefix does not grant access to the Claude gateway.
            return Err(InferenceError::Forbidden);
        };
        let decoded = encryption
            .decrypt(token)
            .map_err(|_| InferenceError::Forbidden)?;
        let payload = decoded
            .strip_prefix(payload_prefix)
            .ok_or(InferenceError::Forbidden)?;
        let fields: Map<String, Value> =
            serde_json::from_str(payload).map_err(|_| InferenceError::Forbidden)?;
        let mut claims: CredentialClaims =
            serde_json::from_str(payload).map_err(|_| InferenceError::Forbidden)?;
        if claims.reasoning_effort.as_deref() == Some("minimal") {
            claims.reasoning_effort = Some("low".into());
        }
        let scope = match payload_prefix {
            WORK_PAYLOAD
                if !fields.contains_key("session_id")
                    && !fields.contains_key("team_directory")
                    && !fields.contains_key("team_members")
                    && !fields.contains_key("team_directory_proposal")
                    && !fields.contains_key("team_directory_resume")
                    && !fields.contains_key("team_members_proposal")
                    && !fields.contains_key("team_members_resume")
                    && !fields.contains_key("agent_list_proposal")
                    && !fields.contains_key("agent_list_resume")
                    && !fields.contains_key("chat_image") =>
            {
                Scope::Work(claims.work_id.ok_or(InferenceError::Forbidden)?)
            }
            DEEP_PAYLOAD
                if !fields.contains_key("work_id")
                    && !fields.contains_key("work_lease_token")
                    && !fields.contains_key("executor_profile_effort") =>
            {
                Scope::Deep(claims.session_id.ok_or(InferenceError::Forbidden)?)
            }
            _ => return Err(InferenceError::Forbidden),
        };
        let origin = Self { scope, claims };
        origin.validate()?;
        Ok(origin)
    }

    fn validate(&self) -> Result<(), InferenceError> {
        let claims = &self.claims;
        let approval_roles = [
            claims.team_directory_proposal.is_some(),
            claims.team_members_proposal.is_some(),
            claims.team_directory_resume.is_some(),
            claims.team_members_resume.is_some(),
            claims.agent_list_proposal.is_some(),
            claims.agent_list_resume.is_some(),
        ]
        .into_iter()
        .filter(|role| *role)
        .count();
        if claims.inference_attempt.is_some_and(|id| {
            id.is_nil() || id == claims.attempt_id || Some(id) == claims.work_lease_token
        }) || claims.agent_id <= 0
            || claims.model_id <= 0
            || claims.model_code.trim().is_empty()
            || claims
                .wire_model
                .as_ref()
                .is_some_and(|model| model.trim().is_empty())
            || claims.reasoning_effort.as_deref().is_some_and(|value| {
                !matches!(value, "none" | "low" | "medium" | "high" | "xhigh" | "max")
            })
            || claims.request_limit == Some(0)
            || claims.chat_image.as_ref().is_some_and(|grant| {
                !matches!(self.scope, Scope::Deep(_))
                    || self.directory_access() != DirectoryAccess::None
                    || !grant.stamp.has_minimum_size()
            })
            || match claims.work_tools {
                Some(grant) => self.directory_access() != DirectoryAccess::Work(grant)
                    || claims.inference_attempt.is_none()
                    || match self.scope {
                        Scope::Work(_) => claims.work_lease_token.is_none(),
                        Scope::Deep(_) => claims.work_lease_token.is_some() || claims.restored_tools.is_some(),
                    }
                    || grant.matches_names([]),
                None => self.directory_access() != DirectoryAccess::None && !matches!(self.scope, Scope::Deep(_)),
            }
            || approval_roles > 1
            || (approval_roles != 0
                && (claims.team_members.is_some() || claims.agent_list.is_some()))
            || (approval_roles != 0
                && claims.team_directory.is_some()
                && claims.team_members_proposal.is_none()
                && claims.agent_list_proposal.is_none())
            || claims
                .team_directory
                .zip(claims.team_members_proposal.or(claims.agent_list_proposal))
                .is_some_and(|(list, members)| {
                    list.scope()
                        != team_directory::PolicyScope {
                            service_id: members.service_id,
                            connection_id: members.connection_id,
                        }
                })
            || [
                claims.team_directory_proposal,
                claims.team_members_proposal,
                claims.agent_list_proposal,
            ]
            .into_iter()
            .flatten()
            .any(|scope| scope.service_id < 1 || scope.connection_id < 1)
            || claims
                .team_directory
                .zip(claims.team_members)
                .is_some_and(|(list, members)| list != members)
            || claims.agent_list.is_some_and(|agents| {
                [claims.team_directory, claims.team_members]
                    .into_iter()
                    .flatten()
                    .any(|binding| binding != agents)
            })
            || claims
                .executor_profile_effort
                .as_deref()
                .is_some_and(|effort| !matches!(effort, "standard" | "high"))
        {
            return Err(InferenceError::Forbidden);
        }
        Ok(())
    }

    pub(crate) fn gateway_model(&self) -> &str {
        self.claims
            .wire_model
            .as_deref()
            .unwrap_or(&self.claims.model_code)
    }

    pub(crate) fn scope(&self) -> InferenceOrigin {
        match self.scope {
            Scope::Work(work_id) => InferenceOrigin::Work {
                work_id,
                attempt_id: self.claims.attempt_id,
            },
            Scope::Deep(session_id) => InferenceOrigin::Deep {
                session_id,
                submission_id: self.claims.run_id,
            },
        }
    }

    async fn authorize(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        encryption: &Encryption,
    ) -> Result<EmbeddedAuthority, InferenceError> {
        self.validate()?;
        let claims = &self.claims;
        let (requester_user_id, purpose, correlation_ref, request_limit, lease_until) = match self
            .scope
        {
            Scope::Work(work_id) => {
                let authority = Turns::authorize_work_access(transaction, &self.work_claim(work_id), claims.work_tools.is_some()).await?;
                if claims
                    .work_lease_token
                    .is_some_and(|lease| lease != authority.lease_token)
                {
                    return Err(InferenceError::Forbidden);
                }
                (
                    authority.requester_user_id,
                    "agent.exec",
                    authority.correlation_ref,
                    authority.request_limit,
                    authority.lease_until,
                )
            }
            Scope::Deep(session_id) => {
                let claim = self.deep_claim(session_id);
                if claims.work_tools.is_some() {
                    crate::app::inference::round_requests::lock_directory_room(transaction, claim.origin()).await?;
                }
                let authority = if let Some(grant) = &claims.chat_image {
                    let authority =
                        authorize_claude_image(transaction, &claim, encryption, &grant.source)
                            .await?;
                    grant
                        .stamp
                        .check_manifest(transaction, grant.source.binding.file_id)
                        .await?;
                    authority
                } else {
                    authorize_deep(transaction, &claim, Some(encryption)).await?
                };
                if authority.has_checkout() && self.directory_access() != DirectoryAccess::None {
                    return Err(InferenceError::Forbidden);
                }
                (
                    authority.requester_user_id,
                    "conversation.deep",
                    authority.correlation_ref,
                    authority.request_limit,
                    authority.lease_until,
                )
            }
        };
        let authority = EmbeddedAuthority {
            origin: self.scope(),
            requester_user_id,
            run_id: claims.run_id,
            agent_id: claims.agent_id,
            model_id: claims.model_id,
            model_code: claims.model_code.clone(),
            reasoning_effort: claims.reasoning_effort.clone(),
            request_limit,
            lease_until,
            purpose,
            correlation_ref,
        };
        if claims.chat_image.is_some() {
            authority.ensure_unexpired(transaction).await?;
        }
        Ok(authority)
    }

    /// Validate the exact live origin in the transaction immediately before a
    /// provider dispatch. A parked submission cannot authorize this operation,
    /// even if the SDK still holds valid signed credentials for its old lease.
    async fn authorize_provider_io(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        encryption: &Encryption,
        expected_requester: Option<i32>,
        tools: Tools,
        body: &Map<String, Value>,
    ) -> Result<EmbeddedAuthority, InferenceError> {
        let resume = match self.directory_access() {
            DirectoryAccess::Resume(commitment) => Some((DirectoryRead::List, commitment)),
            DirectoryAccess::ResumeAgents(commitment) => Some((DirectoryRead::Agents, commitment)),
            DirectoryAccess::ResumeMembers(commitment) => {
                Some((DirectoryRead::Members, commitment))
            }
            _ => None,
        };
        if let Some((read, commitment)) = resume {
            let Scope::Deep(session_id) = self.scope else {
                return Err(InferenceError::Forbidden);
            };
            let continuation =
                open_resume(transaction, encryption, &self.deep_claim(session_id)).await?;
            if tools != Tools::History
                || continuation.read() != read
                || continuation.commitment() != commitment
            {
                return Err(InferenceError::Forbidden);
            }
        }
        gateway::stage("provider_authorization");
        let authority = self.authorize(transaction, encryption).await?;
        if authority.requester_user_id != expected_requester {
            return Err(InferenceError::Forbidden);
        }
        if let Some(grant) = self.claims.work_tools {
            gateway::stage("tool_grant");
            if !matches!(tools, Tools::Work { grant: observed, .. } if observed == grant) {
                return Err(InferenceError::Forbidden);
            }
            let context = self.tool_context(expected_requester, encryption)?;
            gateway::stage("tool_history_format");
            let history = wire::console_history(body)?;
            gateway::stage("tool_receipt_verification");
            Box::pin(grant.verify_history(
                transaction, &context, encryption, &history, body,
                self.claims.restored_tools,
            )).await?;
            return Ok(authority);
        }
        let mixed = (self.claims.team_members_proposal.is_some()
            || self.claims.agent_list_proposal.is_some())
            && self.claims.team_directory.is_some();
        if resume.is_none() && (tools.requires_binding() || mixed) {
            if tools.requires_binding() {
                self.authorize_team_directory(transaction, tools.clone()).await?;
            }
            if mixed {
                let Scope::Deep(session_id) = self.scope else {
                    return Err(InferenceError::Forbidden);
                };
                let expected = self
                    .claims
                    .team_directory
                    .ok_or(InferenceError::Forbidden)?;
                let binding = team_directory::authorize_read(
                    transaction,
                    self.claims.agent_id,
                    DirectoryRead::List,
                )
                .await?;
                if binding != expected {
                    return Err(InferenceError::Forbidden);
                }
                verify_live_list_history(
                    transaction,
                    encryption,
                    &self.deep_claim(session_id),
                    &wire::list_history(body)?,
                )
                .await?;
            }
            if let Tools::EnabledDirectory { required, .. } = tools {
                let Scope::Deep(session_id) = self.scope else {
                    return Err(InferenceError::Forbidden);
                };
                let claim = self.deep_claim(session_id);
                let mut reported_missing = BTreeSet::new();
                for read in [DirectoryRead::Members, DirectoryRead::Agents] {
                    if !required.contains(read) {
                        continue;
                    }
                    for (receipt, is_error) in wire::directory_history(body, read)? {
                        if !validate_live_directory_receipt(
                            transaction,
                            encryption,
                            &claim,
                            read,
                            &receipt,
                            is_error,
                        )
                        .await?
                        {
                            return Err(InferenceError::Forbidden);
                        }
                        if read == DirectoryRead::Members && is_error {
                            reported_missing.extend(DirectoryRead::member_team_id(&receipt.arguments));
                        }
                    }
                }
                if required.contains(DirectoryRead::List) {
                    verify_list_receipts(
                        transaction,
                        encryption,
                        &claim,
                        &wire::list_history(body)?,
                        &reported_missing,
                    )
                    .await?;
                }
            }
            // The domain row locks protect revocation. Check elapsed time
            // again because acquiring the Service locks may have waited.
            authority.ensure_unexpired(transaction).await?;
        }
        Ok(authority)
    }

    fn authenticate_request(
        encryption: &Encryption,
        peer: SocketAddr,
        headers: &HeaderMap,
        body: Option<&Map<String, Value>>,
    ) -> Result<Self, InferenceError> {
        if !peer.ip().is_loopback()
            || headers
                .keys()
                .any(|key| key.as_str().starts_with("x-galaris-"))
            || body.is_some_and(|body| body.keys().any(|key| key.starts_with("galaris_")))
        {
            return Err(InferenceError::Forbidden);
        }
        let key = headers.get("x-api-key").map(header_text).transpose()?;
        let credential = match key {
            Some(key) if !key.is_empty() => key,
            _ => headers
                .get(header::AUTHORIZATION)
                .map(header_text)
                .transpose()?
                .and_then(|value| value.strip_prefix("Bearer "))
                .map(str::trim)
                .ok_or(InferenceError::Forbidden)?,
        };
        let origin = Self::decode(encryption, credential)?;
        if body.is_some_and(|body| {
            body.get("model").and_then(Value::as_str) != Some(origin.gateway_model())
        }) {
            return Err(InferenceError::Forbidden);
        }
        Ok(origin)
    }
}

fn header_text(value: &axum::http::HeaderValue) -> Result<&str, InferenceError> {
    value
        .to_str()
        .map(str::trim)
        .map_err(|_| InferenceError::Forbidden)
}

#[cfg(test)]
#[path = "tests/embedded_anthropic/postgres_tests.rs"]
mod postgres_tests;
#[cfg(test)]
#[path = "tests/embedded_anthropic/mod.rs"]
mod tests;
