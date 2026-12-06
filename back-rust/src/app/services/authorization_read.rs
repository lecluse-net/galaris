//! Human approvals for the native Claude Deep team directory.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{Acquire, FromRow, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        agent::contracts::InferenceError,
        conversation::approval_wait::{
            cancel_parked_for, cancellation_matches_for, history_matches_for, parked_proposal_for,
        },
    },
    core::{params::crypto::Encryption, user::Actor},
};

use super::team_directory::{
    self, DirectoryRead, PolicyMode, PolicyScope, PolicySource,
    approval::{self, ApprovalProof, DirectoryApprovalProposal, HumanDecision},
};

type Tx<'a> = Transaction<'a, Postgres>;

pub(super) struct Scope {
    pub viewer: i32,
    pub manage_all: bool,
}

pub(super) struct Filter<'a> {
    pub agent_id: Option<i32>,
    pub status: Option<&'a str>,
    pub search: &'a str,
    pub offset: usize,
    pub limit: usize,
}

pub(super) struct Titles {
    pub list: &'static str,
    pub members: &'static str,
}

impl Titles {
    fn for_read(&self, read: DirectoryRead) -> &'static str {
        match read {
            DirectoryRead::List => self.list,
            DirectoryRead::Members => self.members,
            DirectoryRead::Agents => DirectoryRead::Agents.name(),
        }
    }

    fn matches(&self, read: DirectoryRead, needle: &str) -> bool {
        read.name().contains(needle)
            || "internal".contains(needle)
            || self.for_read(read).to_lowercase().contains(needle)
    }
}

#[derive(Serialize)]
pub(super) struct Page {
    items: Vec<Summary>,
    total: usize,
}

#[derive(Serialize)]
struct Summary {
    id: Uuid,
    agent_id: i32,
    approver_user_id: i32,
    source: &'static str,
    capability_kind: &'static str,
    capability_name: &'static str,
    runtime: &'static str,
    status: String,
    preview: &'static str,
    title: &'static str,
    selected_option_id: Option<&'static str>,
    decision_source: Option<String>,
    remembered: bool,
    created_at: DateTime<Utc>,
    expires_at: Option<DateTime<Utc>>,
    decided_at: Option<DateTime<Utc>>,
    claimed_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    notification_failed: bool,
}

#[derive(Serialize)]
pub(super) struct Detail {
    #[serde(flatten)]
    summary: Summary,
    can_answer: bool,
    can_approve: bool,
    can_deny: bool,
    can_remember: bool,
    can_cancel: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    decision_scope: Option<&'static str>,
}

#[derive(FromRow)]
struct StoredApproval {
    id: Uuid,
    agent_id: i32,
    approver_user_id: i32,
    service_id: i32,
    connection_id: i32,
    context_key: String,
    capability_name: String,
    policy_source: String,
    status: String,
    decision_source: Option<String>,
    remembered: bool,
    cancelled: bool,
    created_at: DateTime<Utc>,
    expires_at: Option<DateTime<Utc>>,
    unexpired: bool,
    decided_at: Option<DateTime<Utc>>,
    claimed_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    notification_failed: bool,
}

impl StoredApproval {
    fn read(&self) -> Result<DirectoryRead, InferenceError> {
        DirectoryRead::from_name(&self.capability_name).ok_or(InferenceError::Storage)
    }

    fn scope(&self) -> PolicyScope {
        PolicyScope {
            service_id: self.service_id,
            connection_id: self.connection_id,
        }
    }

    fn summary(self, read: DirectoryRead, titles: &Titles) -> Summary {
        let title = titles.for_read(read);
        let selected_option_id = (self.decision_source.as_deref() == Some("human")
            && self.decided_at.is_some())
        .then_some(match (self.status.as_str(), self.remembered) {
            ("denied", true) => "deny_always",
            ("denied", false) => "deny",
            (_, true) => "allow_always",
            (_, false) => "allow",
        });
        Summary {
            id: self.id,
            agent_id: self.agent_id,
            approver_user_id: self.approver_user_id,
            source: "mcp",
            capability_kind: "tool",
            capability_name: read.name(),
            runtime: "internal",
            status: self.status,
            preview: title,
            title,
            selected_option_id,
            decision_source: self.decision_source,
            remembered: self.remembered,
            created_at: self.created_at,
            expires_at: self.expires_at,
            decided_at: self.decided_at,
            claimed_at: self.claimed_at,
            finished_at: self.finished_at,
            notification_failed: self.notification_failed,
        }
    }

    async fn bound_proposal(
        &self,
        db: &mut Tx<'_>,
        encryption: &Encryption,
        requester: Option<i32>,
    ) -> Result<Option<(DirectoryApprovalProposal, Option<ApprovalProof>)>, InferenceError> {
        let Some(parked) = self.parked_proposal(db, encryption, requester).await? else {
            return Ok(None);
        };
        let read = self.read()?;
        match team_directory::lock_internal_execute(db).await {
            Ok(()) => {}
            Err(InferenceError::Forbidden) => return Ok(None),
            Err(error) => return Err(error),
        }
        match team_directory::lock_policy_for(db, self.agent_id, read).await {
            Ok((binding, PolicyMode::Ask, source)) => Ok((binding == self.scope()
                && self.policy_source
                    == match source {
                        PolicySource::Connection => "connection",
                        PolicySource::Tool => "tool",
                        PolicySource::Software => "software",
                    })
            .then_some(parked)),
            Ok(_) | Err(InferenceError::Forbidden) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn parked_proposal(
        &self,
        db: &mut Tx<'_>,
        encryption: &Encryption,
        requester: Option<i32>,
    ) -> Result<Option<(DirectoryApprovalProposal, Option<ApprovalProof>)>, InferenceError> {
        let Some((session, submission)) = deep_context(&self.context_key) else {
            return Ok(None);
        };
        let expected = self.scope();
        let read = self.read()?;
        parked_proposal_for(
            db,
            encryption,
            self.agent_id,
            session,
            submission,
            self.id,
            expected,
            requester,
            read,
        )
        .await
    }

    fn human_decision(&self) -> Option<HumanDecision> {
        match (
            self.decision_source.as_deref(),
            self.decided_at,
            self.status.as_str(),
        ) {
            (Some("human"), Some(_), "approved") => Some(HumanDecision::Approved),
            (Some("human"), Some(_), "completed") => Some(HumanDecision::Completed),
            (Some("human"), Some(_), "denied") => Some(HumanDecision::Denied),
            _ => None,
        }
    }

    async fn matches_historical_decision(
        &self,
        db: &mut Tx<'_>,
        encryption: &Encryption,
        decision: HumanDecision,
    ) -> Result<bool, InferenceError> {
        let Some((session, submission)) = deep_context(&self.context_key) else {
            return Ok(false);
        };
        history_matches_for(
            db,
            encryption,
            self.agent_id,
            session,
            submission,
            self.id,
            self.scope(),
            decision,
            self.read()?,
        )
        .await
    }

    async fn matches_recorded_answer(
        &self,
        db: &mut Tx<'_>,
        encryption: &Encryption,
    ) -> Result<bool, InferenceError> {
        let Some(decision) = self.human_decision() else {
            return Ok(false);
        };
        self.matches_historical_decision(db, encryption, decision)
            .await
    }

    async fn matches_cancellation(
        &self,
        db: &mut Tx<'_>,
        encryption: &Encryption,
    ) -> Result<bool, InferenceError> {
        let Some((session, submission)) = deep_context(&self.context_key) else {
            return Ok(false);
        };
        cancellation_matches_for(
            db,
            encryption,
            self.agent_id,
            session,
            submission,
            self.id,
            self.scope(),
            self.read()?,
        )
        .await
    }

    fn managed_by(&self, scope: &Scope) -> bool {
        self.approver_user_id == scope.viewer || scope.manage_all
    }
}

fn deep_context(key: &str) -> Option<(Uuid, Uuid)> {
    let (session, submission) = key.strip_prefix("deep:")?.split_once(":submission:")?;
    let (session, submission): (Uuid, Uuid) = (session.parse().ok()?, submission.parse().ok()?);
    (key == format!("deep:{session}:submission:{submission}")).then_some((session, submission))
}

// Select only fields needed by the public DTO and the current binding checks.
// Private previews, encrypted arguments, receipts and fingerprints are not loaded.
const TEAM_APPROVALS: &str = "SELECT request.id, request.agent_id, request.approver_user_id,
       request.service_id, request.connection_id, request.context_key, request.capability_name, request.policy_source,
       request.status, request.decision_source, (request.mode <> 'ask') AS remembered,
       (request.status='invalidated' AND request.cancelled_at IS NOT NULL) AS cancelled,
       request.created_at, request.expires_at,
       request.expires_at IS NULL OR request.expires_at>clock_timestamp() AS unexpired,
       request.decided_at, request.claimed_at, request.finished_at,
       request.notification_failed_at IS NOT NULL AS notification_failed
    FROM public.service_action_authorizations request
    JOIN public.agents agent ON agent.id=request.agent_id AND agent.deleted_at IS NULL
         AND agent.user_id=request.approver_user_id AND agent.authorization_version=request.policy_version
    JOIN public.users approver ON approver.id=request.approver_user_id AND approver.is_active
    JOIN public.services service ON service.id=request.service_id AND service.code='agent'
    JOIN public.connections connection ON connection.id=request.connection_id AND connection.service_id=service.id
         AND connection.agent_id=agent.id AND connection.active
    WHERE request.source='mcp' AND request.capability_kind='tool' AND request.capability_name IN ('team_list','team_members')
      AND request.runtime='internal' AND request.context_key LIKE 'deep:%:submission:%'
      AND (request.mode='ask' OR (
           request.policy_source='connection' AND request.decision_source='human' AND request.decided_at IS NOT NULL
           AND ((request.mode='enabled' AND (request.status IN ('approved','completed')
                OR request.status='invalidated' AND request.cancelled_at IS NOT NULL))
                OR (request.mode='disabled' AND request.status='denied'))))
      AND request.runtime_grant_id IS NULL AND request.runtime_grant_ref IS NULL
      AND request.runtime_permission_id IS NULL AND NOT request.dispatch_expected";

const PAGE_FILTERS: &str = "AND (agent.user_id=$1 OR request.approver_user_id=$1 OR $2)
      AND ($3::integer IS NULL OR request.agent_id=$3)
      AND ($4::text IS NULL OR request.status=$4)
      AND ($4 IS DISTINCT FROM 'pending' OR request.expires_at IS NULL OR request.expires_at>CURRENT_TIMESTAMP)
      AND ($5::uuid IS NULL OR request.id=$5)
      AND ($6::timestamptz IS NULL OR (request.created_at,request.id)<($6,$7::uuid))
    ORDER BY request.created_at DESC, request.id DESC LIMIT 100";

pub(super) async fn list(
    db: &mut Tx<'_>,
    encryption: Option<&Encryption>,
    scope: Scope,
    filter: Filter<'_>,
    titles: Titles,
) -> Result<Page, InferenceError> {
    let mut page = Page {
        items: Vec::new(),
        total: 0,
    };
    let needle = filter.search.trim().to_lowercase();
    let Some(encryption) = encryption.filter(|_| {
        DirectoryRead::APPROVAL_TOOLS
            .into_iter()
            .any(|read| titles.matches(read, &needle))
    }) else {
        return Ok(page);
    };
    let (mut after_created, mut after_id) = (None::<DateTime<Utc>>, None::<Uuid>);
    loop {
        let candidates: Vec<StoredApproval> =
            sqlx::query_as(&format!("{TEAM_APPROVALS} {PAGE_FILTERS}"))
                .bind(scope.viewer)
                .bind(scope.manage_all)
                .bind(filter.agent_id)
                .bind(filter.status)
                .bind(None::<Uuid>)
                .bind(after_created)
                .bind(after_id)
                .fetch_all(&mut **db)
                .await
                .map_err(storage)?;
        if let Some(last) = candidates.last() {
            after_created = Some(last.created_at);
            after_id = Some(last.id);
        } else {
            return Ok(page);
        }
        for candidate in candidates {
            let read = candidate.read()?;
            if !titles.matches(read, &needle) {
                continue;
            }
            let visible = if candidate.cancelled {
                candidate.matches_cancellation(db, encryption).await?
            } else if candidate.remembered {
                candidate.matches_recorded_answer(db, encryption).await?
            } else {
                // End each parked proof's shared locks before inspecting a
                // different room. A remembered answer may hold that room
                // while it waits for the Agent Service lock.
                let mut proof = db.begin().await.map_err(storage)?;
                let result = candidate.bound_proposal(&mut proof, encryption, None).await;
                let released = proof.rollback().await.map_err(storage);
                let visible = result?.is_some();
                released?;
                visible
            };
            if visible {
                if page.total >= filter.offset && page.items.len() < filter.limit {
                    page.items.push(candidate.summary(read, &titles));
                }
                page.total += 1;
            }
        }
    }
}

pub(super) async fn detail(
    db: &mut Tx<'_>,
    encryption: Option<&Encryption>,
    scope: Scope,
    request_id: Uuid,
    titles: Titles,
    decision_scope: Option<&'static str>,
    remembered_scope: Option<&'static str>,
    can_revoke: bool,
) -> Result<Option<Detail>, InferenceError> {
    let Some(encryption) = encryption else {
        return Ok(None);
    };
    let Some(request) = find_visible(db, &scope, request_id).await? else {
        return Ok(None);
    };
    let parked = if request.cancelled {
        if !request.matches_cancellation(db, encryption).await? {
            return Ok(None);
        }
        None
    } else if let Some(decision) = request.human_decision() {
        if !request
            .matches_historical_decision(db, encryption, decision)
            .await?
        {
            return Ok(None);
        }
        None
    } else {
        let Some(parked) = request.bound_proposal(db, encryption, None).await? else {
            return Ok(None);
        };
        Some(parked)
    };
    let decision_scope = decision_scope.filter(|_| {
        scope.viewer == request.approver_user_id && request.status == "pending" && request.unexpired
    });
    let can_answer = decision_scope.is_some();
    let can_remember = if can_answer && let Some((proposal, Some(proof))) = &parked {
        approval::can_remember(db, encryption, proposal, request.id, *proof).await?
    } else {
        false
    };
    let cancellation = if can_revoke && request.managed_by(&scope) {
        match request.status.as_str() {
            "pending" => parked,
            "approved" => request.parked_proposal(db, encryption, None).await?,
            _ => None,
        }
    } else {
        None
    };
    let can_cancel = if let Some((proposal, Some(proof))) = cancellation {
        approval::can_cancel(db, encryption, &proposal, request.id, proof).await?
    } else {
        false
    };
    let read = request.read()?;
    Ok(Some(Detail {
        summary: request.summary(read, &titles),
        can_answer,
        can_approve: can_answer,
        can_deny: can_answer,
        can_remember,
        can_cancel,
        decision_scope: if can_remember {
            remembered_scope.or(decision_scope)
        } else {
            decision_scope
        },
    }))
}

pub(super) async fn answer(
    db: &mut Tx<'_>,
    encryption: Option<&Encryption>,
    scope: Scope,
    actor: &Actor,
    request_id: Uuid,
    approved: bool,
    remember: bool,
) -> Result<Option<bool>, InferenceError> {
    let Some(encryption) = encryption else {
        return Ok(None);
    };
    let Some(request) = find_visible(db, &scope, request_id).await? else {
        return Ok(None);
    };
    if request.human_decision().is_some() {
        // The router verifies recorded decisions through their read-only
        // history proof, including after the parked lease has been replaced.
        return Ok(None);
    }
    let Some((session_id, submission_id)) = deep_context(&request.context_key) else {
        return Ok(None);
    };
    crate::app::conversation::approval_wait::answer_parked_for(
        db,
        encryption,
        actor,
        request.agent_id,
        session_id,
        submission_id,
        request.id,
        request.scope(),
        approved,
        remember,
        request.read()?,
    )
    .await
}

pub(super) async fn cancel(
    db: &mut Tx<'_>,
    encryption: Option<&Encryption>,
    scope: Scope,
    actor: &Actor,
    request_id: Uuid,
) -> Result<Option<bool>, InferenceError> {
    let Some(encryption) = encryption else {
        return Ok(None);
    };
    let Some(request) = find_visible(db, &scope, request_id).await? else {
        return Ok(None);
    };
    if !request.managed_by(&scope) || !matches!(request.status.as_str(), "pending" | "approved") {
        return Ok(None);
    }
    let Some((session, submission)) = deep_context(&request.context_key) else {
        return Ok(None);
    };
    cancel_parked_for(
        db,
        encryption,
        actor,
        request.agent_id,
        session,
        submission,
        request.id,
        request.scope(),
        request.read()?,
    )
    .await
}

pub(super) async fn has_closed_cancellation_target(
    db: &mut Tx<'_>,
    encryption: Option<&Encryption>,
    scope: Scope,
    request_id: Uuid,
) -> Result<bool, InferenceError> {
    let Some(encryption) = encryption else {
        return Ok(false);
    };
    let Some(request) = find_visible(db, &scope, request_id).await? else {
        return Ok(false);
    };
    if !request.managed_by(&scope) {
        return Ok(false);
    }
    if request.cancelled {
        request.matches_cancellation(db, encryption).await
    } else {
        request.matches_recorded_answer(db, encryption).await
    }
}

pub(super) async fn has_recorded_answer(
    db: &mut Tx<'_>,
    encryption: Option<&Encryption>,
    scope: Scope,
    request_id: Uuid,
) -> Result<bool, InferenceError> {
    let Some(encryption) = encryption else {
        return Ok(false);
    };
    let Some(request) = find_visible(db, &scope, request_id).await? else {
        return Ok(false);
    };
    request.matches_recorded_answer(db, encryption).await
}

async fn find_visible(
    db: &mut Tx<'_>,
    scope: &Scope,
    request_id: Uuid,
) -> Result<Option<StoredApproval>, InferenceError> {
    sqlx::query_as(&format!("{TEAM_APPROVALS} {PAGE_FILTERS}"))
        .bind(scope.viewer)
        .bind(scope.manage_all)
        .bind(None::<i32>)
        .bind(None::<String>)
        .bind(request_id)
        .bind(None::<DateTime<Utc>>)
        .bind(None::<Uuid>)
        .fetch_optional(&mut **db)
        .await
        .map_err(storage)
}

/// Return identifiers only. Conversation supplies the current viewer's own
/// room session and its submissions after checking native room access.
pub(crate) async fn deep_pending_for_viewer(
    db: &mut Tx<'_>,
    encryption: Option<&Encryption>,
    viewer: i32,
    agent: i32,
    session: Uuid,
    submission_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<Uuid>>, InferenceError> {
    let mut pending = HashMap::<_, Vec<Uuid>>::new();
    let Some(encryption) = encryption.filter(|_| !submission_ids.is_empty()) else {
        return Ok(pending);
    };
    let contexts: Vec<_> = submission_ids
        .iter()
        .map(|submission| format!("deep:{session}:submission:{submission}"))
        .collect();
    let candidates: Vec<StoredApproval> = sqlx::query_as(&format!(
        "{TEAM_APPROVALS}
         AND request.approver_user_id=$1 AND request.agent_id=$2 AND request.context_key=ANY($3)
         AND request.status='pending' AND (request.expires_at IS NULL OR request.expires_at>CURRENT_TIMESTAMP)
         ORDER BY request.created_at DESC, request.id DESC"
    ))
    .bind(viewer).bind(agent).bind(contexts)
    .fetch_all(&mut **db).await.map_err(storage)?;
    for candidate in candidates {
        if let Some((_, submission)) = deep_context(&candidate.context_key)
            && candidate
                .bound_proposal(db, encryption, Some(viewer))
                .await?
                .is_some()
        {
            pending.entry(submission).or_default().push(candidate.id);
        }
    }
    Ok(pending)
}

fn storage(error: sqlx::Error) -> InferenceError {
    tracing::error!(%error, "Could not read the native Deep authorization");
    InferenceError::Storage
}
