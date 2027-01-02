//! Connect the Claude transport to a Work or Deep worker's live authority.

use std::{
    ffi::CString,
    path::{Path, PathBuf},
    sync::Arc,
};

use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

use crate::{
    app::{
        inference::{
            contracts::{AgentEvent, AgentStream, InferenceError, InferenceRequest},
            facade::InferenceFacade,
        },
        conversation::{
            deep_tools::DeepTeamDirectory,
            image_input::{authorize_claude_image, input_budget},
            inference::{DeepClaim, DeepDriver, has_bound_checkout},
        },
        inference::{
            embedded_anthropic::{
                ClaudeInputImage, DirectoryBindings, EmbeddedOrigin,
            },
            embedded_receipts::EmbeddedReceiptScope,
        },
        messenger::native_input::ConversationImage,
        mcp::native::console::work::WorkTools,
        services::team_directory::{self, DirectoryRead},
        inference::work_calls::{WorkClaim, WorkDriver},
    },
    core::{crypto::Encryption, storage},
};

use super::{
    ApprovalReceipt, ClaudeConfig, ClaudeDriver, ClaudeGrant, DirectoryProposal, SessionReceipt,
    SteeringSignal, TextSession, ToolContinuation, usable_workspace_root,
};

const GATEWAY: &str = "http://127.0.0.1:8000/api/llm/anthropic";
pub(super) const WIRE_MODEL: &str = "claude-opus-5-5";
const CLAUDE_BINARY: &str = "/usr/local/bin/claude";
const WORKSPACE_ROOT: &str = "/run/galaris-claude/workspaces";

/// Observe the packaged runtime's local prerequisites without spawning it.
pub(crate) fn runtime_unavailability(encryption_configured: bool) -> Option<&'static str> {
    if !encryption_configured {
        return Some("Claude Agent requires backend encryption.");
    }
    if !Path::new(CLAUDE_BINARY).metadata().is_ok_and(|metadata| metadata.is_file())
        || !CString::new(CLAUDE_BINARY).is_ok_and(|path| {
            // SAFETY: path owns a NUL-terminated string for the duration of this syscall.
            unsafe { libc::faccessat(libc::AT_FDCWD, path.as_ptr(), libc::X_OK, libc::AT_EACCESS) == 0 }
        })
    {
        return Some("The packaged Claude Agent executable is unavailable.");
    }
    if !usable_workspace_root(Path::new(WORKSPACE_ROOT)) {
        return Some("Claude Agent workspace is unavailable.");
    }
    None
}

pub(crate) enum ClaudeClaim<'a> {
    Work(&'a WorkClaim, Uuid),
    Deep(&'a DeepClaim),
}

impl ClaudeClaim<'_> {
    fn admit(&self, request: &InferenceRequest) -> Result<EmbeddedOrigin, InferenceError> {
        let wire_model = Some(WIRE_MODEL.into());
        match self {
            Self::Work(claim, lease_token)
                if claim.driver == WorkDriver::ClaudeEmbedded && claim.permits(request) =>
            {
                Ok(EmbeddedOrigin::from_work_lease(
                    claim,
                    wire_model,
                    *lease_token,
                ))
            }
            Self::Deep(claim)
                if claim.driver == DeepDriver::ClaudeEmbedded && claim.permits(request) =>
            {
                Ok(EmbeddedOrigin::from_deep(claim, wire_model))
            }
            _ => Err(InferenceError::Forbidden),
        }
    }

    fn agent_id(&self) -> i32 {
        match self {
            Self::Work(claim, _) => claim.agent_id,
            Self::Deep(claim) => claim.agent_id,
        }
    }
}

/// Backend-owned executable and private workspace configuration.
#[derive(Clone)]
pub(crate) struct ClaudeExecution {
    inference_attempt: Option<Uuid>,
    work_parent: Option<Arc<crate::app::inference::store::Claim>>,
    pool: PgPool,
    encryption: Arc<Encryption>,
    binary: PathBuf,
    workspace_root: PathBuf,
    gateway: Url,
    configured_directory: bool,
}

enum Session {
    Retained {
        previous: Option<TextSession>,
        receipt: SessionReceipt,
        approval: Option<ApprovalReceipt>,
    },
    Resume {
        continuation: ToolContinuation,
        receipt: SessionReceipt,
    },
}

enum DirectoryGrant {
    Native(Box<crate::app::conversation::deep_tools::native::DeepTools>),
    None,
    Enabled(DirectoryBindings),
    Proposal {
        scope: team_directory::PolicyScope,
        read: DirectoryRead,
        list: Option<team_directory::Binding>,
    },
}

impl ClaudeExecution {
    /// Bind one invocation, leaving the shared executor free of call state.
    pub(crate) fn for_attempt(&self, id: Uuid) -> Self {
        Self { inference_attempt: Some(id), work_parent: None, ..self.clone() }
    }

    pub(crate) fn for_work_attempt(&self, parent: Arc<crate::app::inference::store::Claim>) -> Self {
        Self { inference_attempt: Some(parent.lease.attempt_id), work_parent: Some(parent), ..self.clone() }
    }

    pub(crate) fn configured(pool: PgPool, encryption: Arc<Encryption>) -> Self {
        Self {
            configured_directory: true,
            ..Self::new(
                pool,
                encryption,
                CLAUDE_BINARY.into(),
                WORKSPACE_ROOT.into(),
            )
        }
    }

    pub(crate) fn new(
        pool: PgPool,
        encryption: Arc<Encryption>,
        binary: PathBuf,
        workspace_root: PathBuf,
    ) -> Self {
        Self {
            pool,
            encryption,
            binary,
            workspace_root,
            gateway: Url::parse(GATEWAY).expect("constant Claude gateway URL"),
            configured_directory: false,
            inference_attempt: None,
            work_parent: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_test_runtime(
        mut self,
        binary: PathBuf,
        workspace_root: PathBuf,
        gateway: Url,
    ) -> Self {
        self.binary = binary;
        self.workspace_root = workspace_root;
        self.gateway = gateway;
        self
    }

    /// Mint under the domain lock and release it before the SDK starts.
    /// The loopback gateway admits and accounts for each physical model call.
    pub(crate) async fn stream_with_cancellation(
        &self,
        claim: ClaudeClaim<'_>,
        request: InferenceRequest,
        cancellation: CancellationToken,
    ) -> Result<AgentStream, InferenceError> {
        self.stream(claim, request, cancellation, None, None, None)
            .await
    }

    pub(crate) async fn stream_text_session_with_steering(
        &self,
        claim: &DeepClaim,
        request: InferenceRequest,
        cancellation: CancellationToken,
        capture: Option<(Option<TextSession>, SessionReceipt, ApprovalReceipt)>,
        steering: SteeringSignal,
    ) -> Result<AgentStream, InferenceError> {
        self.stream(
            ClaudeClaim::Deep(claim),
            request,
            cancellation,
            capture.map(|(previous, receipt, approval)| Session::Retained {
                previous,
                receipt,
                approval: self.configured_directory.then_some(approval),
            }),
            Some(steering),
            None,
        )
        .await
    }

    pub(crate) async fn stream_tool_continuation(
        &self,
        claim: &DeepClaim,
        request: InferenceRequest,
        cancellation: CancellationToken,
        continuation: ToolContinuation,
        receipt: SessionReceipt,
    ) -> Result<AgentStream, InferenceError> {
        self.stream(
            ClaudeClaim::Deep(claim),
            request,
            cancellation,
            Some(Session::Resume {
                continuation,
                receipt,
            }),
            None,
            None,
        )
        .await
    }

    pub(crate) async fn stream_chat_image(
        &self,
        claim: &DeepClaim,
        request: InferenceRequest,
        cancellation: CancellationToken,
        source: &ConversationImage,
    ) -> Result<AgentStream, InferenceError> {
        let deep = ClaudeClaim::Deep(claim);
        deep.admit(&request)?;
        InferenceFacade::validate(&request)?;
        let image = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(InferenceError::Cancelled),
            image = self.load_chat_image(claim, source) => image?,
        };
        self.stream(
            deep,
            request,
            cancellation,
            None,
            None,
            Some((source, image)),
        )
        .await
    }

    async fn load_chat_image(
        &self,
        claim: &DeepClaim,
        source: &ConversationImage,
    ) -> Result<ClaudeInputImage, InferenceError> {
        let root = storage::configured_image_root().ok_or(InferenceError::Unavailable(
            "The Chat file store is unavailable.",
        ))?;
        let max_bytes = input_budget(&self.pool).await?;
        let mut connection = self
            .pool
            .acquire()
            .await
            .map_err(|_| InferenceError::Storage)?;
        {
            use sqlx::Acquire;
            let mut transaction = connection
                .begin()
                .await
                .map_err(|_| InferenceError::Storage)?;
            authorize_claude_image(&mut transaction, claim, &self.encryption, source).await?;
            transaction
                .commit()
                .await
                .map_err(|_| InferenceError::Storage)?;
        }
        let image = storage::read_immutable_image(
            &mut connection,
            &root,
            source.binding.file_id,
            max_bytes,
        )
        .await
        .map_err(|error| match error {
            storage::ImageReadError::Storage => InferenceError::Storage,
            _ => InferenceError::Unavailable("The admitted Chat image could not be read."),
        })?;
        ClaudeInputImage::new(image.media_type, image.bytes)
    }

    async fn stream(
        &self,
        claim: ClaudeClaim<'_>,
        mut request: InferenceRequest,
        cancellation: CancellationToken,
        session: Option<Session>,
        steering: Option<SteeringSignal>,
        image: Option<(&ConversationImage, ClaudeInputImage)>,
    ) -> Result<AgentStream, InferenceError> {
        let mut origin = claim.admit(&request)?;
        if let Some(id) = self.inference_attempt {
            origin = origin.for_inference_attempt(id);
        }
        InferenceFacade::validate(&request)?;
        let console = match (&claim, self.inference_attempt) {
            (ClaudeClaim::Work(work, lease), Some(attempt)) => {
                let mounted = Box::pin(WorkTools::open(
                    &self.pool, &self.encryption, work, *lease, attempt, cancellation.clone(),
                    self.work_parent.clone().ok_or(InferenceError::Forbidden)?, request.clone(),
                )).await?;
                if let Some(tools) = &mounted {
                    origin = origin.with_work_tools(tools.grant(), tools.restored);
                }
                mounted
            }
            _ => None,
        };
        let (credential, admitted_at, directory) = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(InferenceError::Cancelled),
            minted = self.mint(
                &origin, match claim { ClaudeClaim::Deep(claim) => Some(claim), _ => None }, session.as_ref(),
                image.as_ref().map(|(source, image)| (*source, image)), cancellation.clone(),
            ) => minted?,
        };
        let mut config = ClaudeConfig::new(
            self.binary.clone(),
            self.workspace_root.clone(),
            self.gateway.clone(),
            origin.gateway_model().to_owned(),
            ClaudeGrant::new(request.run_id, request.llm_id, credential),
        )?;
        let mut approval = None;
        if let Some(console) = console {
            // Use the live admission clock only on the physical request.
            // Deferred dispatch revalidates the frozen profile verbatim.
            request.system_prompt.push_str(&format!(
                "\n\nExecution started at {}.",
                admitted_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            ));
            config.mounted_tools = Some(super::tools::MountedTools::Work(Box::new(console)));
        }
        match session {
            Some(Session::Retained {
                previous,
                receipt,
                approval: wait,
            }) => {
                let previous = match previous {
                    Some(tape)
                        if !matches!(&directory, DirectoryGrant::Enabled(bindings) if bindings.list.is_some())
                            && !tape.tools()?.is_empty() =>
                    {
                        None
                    }
                    previous => previous,
                };
                if previous.is_some() {
                    request.history.clear();
                }
                config = config.retain_text_session(previous, receipt);
                approval = wait;
            }
            Some(Session::Resume {
                continuation,
                receipt,
            }) => {
                config = config.resume_tool_session(continuation, receipt);
                request.prompt = "Tool authorization result received.".into();
                request.history.clear();
            }
            None => {}
        }
        if let Some(steering) = steering {
            config = config.with_steering(steering);
        }
        if let Some((_, image)) = image {
            config = config.with_chat_image(image);
        }
        if let ClaudeClaim::Deep(deep) = claim {
            let make = |binding, read| {
                DeepTeamDirectory::new_for(
                    self.pool.clone(),
                    Arc::clone(&self.encryption),
                    deep.clone(),
                    binding,
                    read,
                )
            };
            match directory {
                DirectoryGrant::Native(tools) => {
                    config.mounted_tools = Some(super::tools::MountedTools::Deep(tools));
                }
                DirectoryGrant::Enabled(bindings) => {
                    config = config.mount_directory_reads(
                        bindings
                            .list
                            .map(|binding| make(binding.into(), DirectoryRead::List)),
                        bindings
                            .members
                            .map(|binding| make(binding.into(), DirectoryRead::Members)),
                        bindings
                            .agents
                            .map(|binding| make(binding.into(), DirectoryRead::Agents)),
                    );
                }
                DirectoryGrant::Proposal { scope, read, list } => {
                    config = config.mount_team_directory_proposals(DirectoryProposal::new_for(
                        self.pool.clone(),
                        Arc::clone(&self.encryption),
                        deep.clone(),
                        scope,
                        read,
                        list.map(|binding| make(binding.into(), DirectoryRead::List)),
                        approval.ok_or(InferenceError::Forbidden)?,
                    ));
                }
                DirectoryGrant::None => {}
            }
        }
        let run_id = request.run_id;
        let scope = EmbeddedReceiptScope::new(
            &request,
            claim.agent_id(),
            admitted_at,
            self.inference_attempt,
        );
        let pool = self.pool.clone();
        let mut stream = InferenceFacade::stream_with_cancellation(
            &ClaudeDriver::new(config),
            request,
            cancellation,
        );
        Ok(Box::pin(async_stream::stream! {
            while let Some(mut event) = stream.next().await {
                if let AgentEvent::Result { result } = &mut event
                    && let Err(error) = scope.account(&pool, result).await
                {
                    if result.success {
                        result.fail(error);
                    } else {
                        tracing::warn!(%run_id, %error, "Could not read Claude Agent physical accounting");
                    }
                }
                yield event;
            }
        }))
    }

    async fn mint(
        &self,
        origin: &EmbeddedOrigin,
        deep: Option<&DeepClaim>,
        session: Option<&Session>,
        image: Option<(&ConversationImage, &ClaudeInputImage)>,
        cancellation: CancellationToken,
    ) -> Result<(String, DateTime<Utc>, DirectoryGrant), InferenceError> {
        let mut transaction = self
            .pool
            .begin()
            .await
            .map_err(|_| InferenceError::Storage)?;
        // This only selects the credential shape. The mint still verifies the
        // lease, live grants, and exact Code target through the origin guard.
        let checkout = if let Some(deep) = deep {
            has_bound_checkout(&mut transaction, deep).await?
        } else {
            false
        };
        let (credential, directory) = if let Some((source, image)) = image {
            (
                origin
                    .mint_chat_image(&mut transaction, &self.encryption, source, image)
                    .await?,
                DirectoryGrant::None,
            )
        } else if let Some(Session::Resume { continuation, .. }) = session {
            (
                origin
                    .mint_team_directory_resume(&mut transaction, &self.encryption, &continuation.into())
                    .await?,
                DirectoryGrant::None,
            )
        } else if !checkout
            && let Some(claim) = deep
            && self.configured_directory
            && self.inference_attempt.is_some()
            && let Some(tools) = Box::pin(
                crate::app::conversation::deep_tools::native::DeepTools::open(
                    &mut transaction,
                    &self.pool,
                    &self.encryption,
                    claim,
                    cancellation,
                ),
            )
            .await?
        {
            let scoped = origin.clone().with_work_tools(tools.grant, None);
            (
                scoped.mint(&mut transaction, &self.encryption).await?,
                DirectoryGrant::Native(Box::new(tools)),
            )
        } else if deep.is_some() && !checkout {
            let proposal = if let Some(Session::Retained {
                previous,
                approval: Some(_),
                ..
            }) = session
                && previous
                    .as_ref()
                    .map(TextSession::tools)
                    .transpose()?
                    .is_none_or(|tools| tools.is_empty())
            {
                let mut proposal = None;
                for read in DirectoryRead::APPROVAL_TOOLS {
                    match origin
                        .mint_directory_proposal_for(&mut transaction, &self.encryption, read.into())
                        .await
                    {
                        Ok((credential, scope, list)) => {
                            proposal =
                                Some((credential, DirectoryGrant::Proposal { scope:scope.into(), read, list:list.map(Into::into) }));
                            break;
                        }
                        Err(InferenceError::Forbidden) => {}
                        Err(error) => return Err(error),
                    }
                }
                proposal
            } else {
                None
            };
            if let Some(proposal) = proposal {
                proposal
            } else {
                let (credential, bindings) = if self.configured_directory {
                    origin
                        .mint_with_directory_reads(&mut transaction, &self.encryption)
                        .await?
                } else {
                    let (credential, list) = origin
                        .mint_with_team_directory(&mut transaction, &self.encryption)
                        .await?;
                    (
                        credential,
                        DirectoryBindings {
                            list,
                            members: None,
                            agents: None,
                        },
                    )
                };
                let directory = if bindings.list.is_some()
                    || bindings.members.is_some()
                    || bindings.agents.is_some()
                {
                    DirectoryGrant::Enabled(bindings)
                } else {
                    DirectoryGrant::None
                };
                (credential, directory)
            }
        } else {
            (
                origin.mint(&mut transaction, &self.encryption).await?,
                DirectoryGrant::None,
            )
        };
        let admitted_at = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut *transaction)
            .await
            .map_err(|_| InferenceError::Storage)?;
        transaction
            .commit()
            .await
            .map_err(|_| InferenceError::Storage)?;
        Ok((credential, admitted_at, directory))
    }
}

#[cfg(test)]
#[path = "tests/execution/mod.rs"]
mod tests;
