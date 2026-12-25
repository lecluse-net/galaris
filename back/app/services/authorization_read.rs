//! Human approvals for the native team directory in Work and Claude Deep.

pub(crate) mod notifications;
pub(super) mod journal;
pub(crate) mod reconciliation;

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{Acquire, FromRow, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        conversation::approval_wait::{
            cancel_parked_for, cancellation_matches_for, history_matches_for, parked_proposal_for,
        },
        harness::contracts::InferenceError,
    },
    core::{params::crypto::Encryption, user::Actor},
};

use super::team_directory::{
    self, PolicyMode, PolicyScope, PolicySource,
    approval::{
        self, Action, ApprovalProof, DirectoryApprovalInput, DirectoryApprovalProposal,
        HumanDecision,
    },
};

use super::external_mcp::approval as external;
use crate::app::connection::capabilities::{self, State};
type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) struct Scope {
    pub viewer: i32,
    pub manage_all: bool,
}

/// Expire only operations held by this conversation checkpoint. Its
/// caller owns continuation and recovery of the queued tool batch.
pub(crate) async fn expire_operations(
    db: &mut sqlx::PgConnection,
    ids: &[Uuid],
) -> Result<(), sqlx::Error> {
    if ids.is_empty() {
        return Ok(());
    }
    let expired = sqlx::query(
        "UPDATE public.service_action_authorizations SET status='expired',
             notification_due_at=NULL,finished_at=clock_timestamp()
         WHERE id=ANY($1) AND status IN ('pending','approved') AND expires_at<=clock_timestamp()",
    )
    .bind(ids)
    .execute(&mut *db)
    .await?;
    if expired.rows_affected() != 0 {
        notifications::changed(db).await?;
    }
    Ok(())
}

pub(super) struct Filter<'a> {
    pub agent_id: Option<i32>,
    pub status: Option<&'a str>,
    pub search: &'a str,
    pub offset: usize,
    pub limit: usize,
}

pub(super) struct Titles {
    pub create_file: &'static str,
    pub create_service_skill: &'static str,
    pub set_harness: &'static str,
    pub reset_harness: &'static str,
    pub agents: &'static str,
    pub list: &'static str,
    pub members: &'static str,
}

fn preview_change(input: &DirectoryApprovalInput) -> Option<String> {
    if let Some((path, _)) = input.service_skill() {
        return Some(path.to_owned());
    }
    match input {
        DirectoryApprovalInput::Browser(_, args, _) | DirectoryApprovalInput::SearchWeb(args) => Some(args.to_string()),
        DirectoryApprovalInput::Mail(mail)=>Some(mail.preview()),
        DirectoryApprovalInput::Inspect(_, args) => Some(args.to_string()),
        DirectoryApprovalInput::Service(change) => Some(change.preview()),
        DirectoryApprovalInput::AgentAdmin(change) => Some(change.preview()),
        DirectoryApprovalInput::CreateFile(args) => {
            let (collection, default_name) = match (
                args["path"].as_str(),
                args["document_format"].as_str(),
            ) {
                (Some("document://"), None | Some("text")) => ("document://", "Document"),
                _ => ("data://", "Dataset"),
            };
            let name = args["name"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(default_name)
                .chars()
                .filter(|c| !c.is_control())
                .take(500)
                .collect::<String>();
            Some(format!("{collection} · {name}"))
        }
        _ => None,
    }
}

impl Titles {
    fn for_read(&self, read: Action, service_skill: bool) -> &'static str {
        match read {
            Action::Connected(op) => op.description(),
            Action::Console(op) => op.tool().description,
            Action::Browser(tool) => tool.description,
            Action::SearchWeb => super::native_capabilities::search::SEARCH_WEB.description,
            Action::MailProcess=>"Allow processing of one incoming email",
            Action::MailChange(op)=>op.tool().description,
            Action::List => self.list,
            Action::Members => self.members,
            Action::Agents => self.agents,
            Action::CreateFile if service_skill => self.create_service_skill,
            Action::CreateFile => self.create_file,
            Action::Service(item) => item.tool().description,
            Action::Change(item) => item.tool().description,
            Action::Inspect(item) => item.tool().description,
            Action::SetHarness => self.set_harness,
            Action::ResetHarness => self.reset_harness,
        }
    }

    fn matches(&self, read: Action, needle: &str, service_skill: bool) -> bool {
        read.name().contains(needle)
            || "internal".contains(needle)
            || self.for_read(read, service_skill).to_lowercase().contains(needle)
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
    capability_kind: String,
    capability_name: String,
    runtime: &'static str,
    status: String,
    preview: String,
    title: String,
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
    capability_kind: String,
    external: bool,
    runtime_action: bool,
    id: Uuid,
    agent_id: i32,
    approver_user_id: i32,
    service_id: i32,
    connection_id: i32,
    context_key: String,
    live_deep: bool,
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
    fn native_call(&self) -> bool {
        !self.runtime_action && live_context(&self.context_key).is_some()
    }

    async fn remember_call(&self, db: &mut Tx<'_>, approved: bool) -> Result<(), InferenceError> {
        let code: String = sqlx::query_scalar("SELECT code FROM services WHERE id=$1")
            .bind(self.service_id).fetch_one(&mut **db).await.map_err(storage)?;
        let tool = super::native_capabilities::for_configuration(&code, false)
            .find(|tool| tool.name == self.capability_name).ok_or(InferenceError::Forbidden)?;
        let state = if approved { State::Enabled } else { State::Disabled };
        capabilities::write(db, self.connection_id, self.service_id, tool.capability(),
            capabilities::Level::Connection, state).await.map_err(|error| match error {
                capabilities::Error::Storage(_) => InferenceError::Storage,
                _ => InferenceError::Forbidden,
            })?;
        let changed = sqlx::query("UPDATE service_action_authorizations SET policy_source='connection',
            mode=CASE WHEN $2 THEN 'enabled' ELSE 'disabled' END
            WHERE id=$1 AND mode='ask' AND decision_source='human' AND status=CASE WHEN $2 THEN 'approved' ELSE 'denied' END")
            .bind(self.id).bind(approved).execute(&mut **db).await.map_err(storage)?;
        if changed.rows_affected() != 1 { return Err(InferenceError::Forbidden); }
        Ok(())
    }

    async fn review(
        &self,
        db: &mut Tx<'_>,
        key: &Encryption,
    ) -> Result<Option<external::Review>, InferenceError> {
        if let Some((origin, parent, attempt)) = live_context(&self.context_key) && !self.runtime_action {
            let query = match origin {
                "conversation" => "SELECT true FROM conversation_rounds r
                    JOIN conversation_round_attempts a ON a.round_id=r.id
                     JOIN messenger_rooms m ON m.id=r.room_id JOIN connections c ON c.id=m.connection_id
                    WHERE r.id=$1 AND a.id=$2 AND c.agent_id=$3 AND r.status IN ('CLAIMED','RUNNING')
                    AND r.control_action IS NULL AND r.lease_token=a.lease_token AND a.status='CLAIMED'
                    AND r.lease_expires_at>clock_timestamp() FOR SHARE OF r,a",
                "native-work" => "SELECT true FROM work w JOIN work_attempts a ON a.work_id=w.id
                    WHERE w.id=$1 AND a.id=$2 AND w.agent_id=$3 AND NOT w.paused AND NOT w.cancel_requested
                    AND w.lease_token=a.lease_token AND a.finished_at IS NULL
                    AND w.lease_expires_at>clock_timestamp() FOR SHARE OF w,a",
                "native-deep" => "SELECT true FROM deep_sessions s JOIN deep_submissions d ON d.session_id=s.id
                    WHERE s.id=$1 AND d.id=$2 AND s.agent_id=$3 AND s.closed_at IS NULL
                    AND d.state='running' AND NOT d.stop_requested AND d.lease_until>clock_timestamp() FOR SHARE OF s,d",
                _ => return Ok(None),
            };
            if sqlx::query_scalar::<_, bool>(query).bind(parent).bind(attempt).bind(self.agent_id)
                .fetch_optional(&mut **db).await.map_err(storage)?.is_none() { return Ok(None); }
            let Some((code, version, fields, fingerprint, signature)) = sqlx::query_as::<_, (String,i32,String,String,String)>(
                "SELECT s.code,q.policy_version,q.preview,q.fingerprint,q.configuration_fingerprint
                 FROM service_action_authorizations q JOIN services s ON s.id=q.service_id
                 JOIN agents a ON a.id=q.agent_id AND a.user_id=q.approver_user_id AND a.authorization_version=q.policy_version
                 JOIN connections c ON c.id=q.connection_id AND c.active AND c.agent_id=a.id AND c.service_id=s.id
                 WHERE q.id=$1 AND a.deleted_at IS NULL AND q.expires_at>clock_timestamp()")
                .bind(self.id)
                .fetch_optional(&mut **db).await.map_err(storage)? else {return Ok(None)};
            let expected = hex::encode(key.authenticate(b"conversation-review/v1:",
                serde_json::json!([self.context_key,self.approver_user_id,version,self.service_id,self.connection_id,
                    self.capability_name,fields,fingerprint]).to_string().as_bytes()));
            let Some(tool) = super::native_capabilities::for_configuration(&code,false)
                .find(|t|t.name==self.capability_name) else {return Ok(None)};
            let policy = super::native_capabilities::policy(db,self.service_id,self.connection_id,tool.capability()).await?;
            let state = if self.remembered { State::Enabled } else { State::Ask };
            if signature != expected || policy.effective_state != state
                || policy.policy_source()!=self.policy_source {return Ok(None)}
            Ok(Some(external::Review::runtime(self.id,self.approver_user_id,self.capability_name.clone(),fields)))
        } else if self.runtime_action {
            super::runtime_authorizations::review(db, key, self.agent_id, self.id).await
        } else {
            external::review(db, key, self.agent_id, self.id).await
        }
    }
    fn read(&self) -> Result<Action, InferenceError> {
        Action::from_name(&self.capability_name).ok_or(InferenceError::Storage)
    }

    fn remote_summary(self, review: &external::Review) -> Summary {
        let mut summary = self.make_summary(&review.title);
        summary.preview = review.preview.clone();
        summary
    }
    fn scope(&self) -> PolicyScope {
        PolicyScope {
            service_id: self.service_id,
            connection_id: self.connection_id,
        }
    }

    fn summary(self, read: Action, titles: &Titles, service_skill: bool) -> Summary {
        self.make_summary(titles.for_read(read, service_skill))
    }
    fn make_summary(self, title: &str) -> Summary {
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
            source: if self.runtime_action {
                "runtime"
            } else {
                "mcp"
            },
            capability_kind: self.capability_kind,
            capability_name: self.capability_name,
            runtime: if self.runtime_action {
                "openai_messages"
            } else {
                "internal"
            },
            status: self.status,
            preview: title.into(),
            title: title.into(),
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
        match team_directory::lock_internal_execute(db).await {
            Ok(()) => {}
            Err(InferenceError::Forbidden) => return Ok(None),
            Err(error) => return Err(error),
        }
        match team_directory::proposal_policy(db,&parked.0).await {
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

    fn single_use(&self) -> bool {
        if self.context_key.starts_with("deep:") {
            // A parked directory decision can already be completed while its
            // successor is running. It still needs the signed history proof.
            let directory = matches!(self.read(), Ok(Action::List | Action::Members | Action::Agents));
            return !directory || (self.live_deep && matches!(self.status.as_str(), "pending" | "approved"));
        }
        self.context_key.starts_with("work:") || self.context_key.starts_with("principal:")
    }

    async fn single_proposal(
        &self,
        db: &mut Tx<'_>,
        encryption: &Encryption,
        for_update: bool,
    ) -> Result<Option<(DirectoryApprovalProposal, Option<ApprovalProof>)>, InferenceError> {
        if let Some((session,submission)) = deep_context(&self.context_key) {
            let proposal = match Box::pin(crate::app::conversation::deep_tools::native::recover(
                db, encryption, session, submission, self.id,
            )).await {
                Ok(value) => value,
                Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => return Ok(None),
                Err(error) => return Err(error),
            };
            if proposal.agent_id != self.agent_id || proposal.scope != self.scope() || proposal.read() != self.read()? {
                return Ok(None);
            }
            let current = approval::inspect(db,encryption,&proposal,self.id).await?;
            return Ok(Some((proposal,current.proof)));
        }
        if self.context_key.starts_with("principal:") {
            return match approval::principal::recover(
                db,
                encryption,
                self.agent_id,
                &self.context_key,
                self.read()?,
                self.id,
            )
            .await
            {
                Ok(found) => Ok(Some(found)),
                Err(
                    InferenceError::Forbidden
                    | InferenceError::InvalidRequest(_)
                    | InferenceError::Unavailable(_),
                ) => Ok(None),
                Err(error) => Err(error),
            };
        }
        let Some(work_id) = self
            .context_key
            .strip_prefix("work:")
            .and_then(|id| Uuid::parse_str(id).ok())
        else {
            return Ok(None);
        };
        let parked =
            crate::app::work::execution::parked_tool(db, encryption, work_id, self.id, for_update)
                .await;
        let (claim, requester, binding, call) = match parked {
            Ok(Some(held)) => held,
            Ok(None) | Err(InferenceError::Forbidden) => return Ok(None),
            Err(error) => return Err(error),
        };
        let proposal = crate::app::mcp::native::work_proposal(&claim, requester, &binding, &call)?;
        if proposal.scope != self.scope()
            || proposal.agent_id != self.agent_id
            || proposal.read() != self.read()?
        {
            return Ok(None);
        }
        let current = match approval::inspect(db, encryption, &proposal, self.id).await {
            Ok(current) => current,
            Err(InferenceError::Forbidden) => return Ok(None),
            Err(error) => return Err(error),
        };
        Ok(Some((proposal, current.proof)))
    }

    async fn parked_proposal(
        &self,
        db: &mut Tx<'_>,
        encryption: &Encryption,
        requester: Option<i32>,
    ) -> Result<Option<(DirectoryApprovalProposal, Option<ApprovalProof>)>, InferenceError> {
        if self.single_use() {
            return self.single_proposal(db, encryption, false).await;
        }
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
            read.directory()?,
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
        let Ok(read) = self.read()?.directory() else { return Ok(false) };
        history_matches_for(
            db,
            encryption,
            self.agent_id,
            session,
            submission,
            self.id,
            self.scope(),
            decision,
            read,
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
        let Ok(read) = self.read()?.directory() else { return Ok(false) };
        cancellation_matches_for(
            db,
            encryption,
            self.agent_id,
            session,
            submission,
            self.id,
            self.scope(),
            read,
        )
        .await
    }

    fn managed_by(&self, scope: &Scope) -> bool {
        self.approver_user_id == scope.viewer || scope.manage_all
    }
}

fn live_context(key: &str) -> Option<(&str, Uuid, Uuid)> {
    let (origin, rest) = key.split_once(':')?;
    if !matches!(origin, "conversation" | "native-work" | "native-deep") { return None; }
    let (parent, attempt) = rest.split_once(':')?;
    Some((origin, parent.parse().ok()?, attempt.parse().ok()?))
}

fn deep_context(key: &str) -> Option<(Uuid, Uuid)> {
    let (session, submission) = key.strip_prefix("deep:")?.split_once(":submission:")?;
    let (session, submission): (Uuid, Uuid) = (session.parse().ok()?, submission.parse().ok()?);
    (key == format!("deep:{session}:submission:{submission}")).then_some((session, submission))
}

// Select only fields needed by the public DTO and the current binding checks.
// Private previews, encrypted arguments, receipts and fingerprints are not loaded.
const TEAM_APPROVALS: &str = "SELECT request.id, request.agent_id, request.approver_user_id,(request.dispatch_expected OR request.source='runtime' OR request.context_key LIKE ANY(ARRAY['conversation:%','native-work:%','native-deep:%'])) AS external,request.source='runtime' AS runtime_action,
       coalesce(request.service_id,0) AS service_id,coalesce(request.connection_id,0) AS connection_id, request.context_key,
       EXISTS (SELECT FROM deep_submissions d WHERE d.state='running' AND NOT d.stop_requested
          AND d.lease_until>clock_timestamp() AND request.context_key='deep:'||d.session_id||':submission:'||d.id) AS live_deep,
       request.capability_kind, request.capability_name, request.policy_source,
       request.status, request.decision_source, (request.mode <> 'ask' OR request.runtime_permission_id IS NOT NULL) AS remembered,
       (request.status='invalidated' AND request.cancelled_at IS NOT NULL) AS cancelled,
       request.created_at, request.expires_at,
       request.expires_at IS NULL OR request.expires_at>clock_timestamp() AS unexpired,
       request.decided_at, request.claimed_at, request.finished_at,
       request.notification_failed_at IS NOT NULL AS notification_failed
    FROM public.service_action_authorizations request
    JOIN public.agents agent ON agent.id=request.agent_id AND agent.deleted_at IS NULL
         AND agent.authorization_version=request.policy_version
         AND (agent.user_id=request.approver_user_id OR (
             request.source='mcp' AND request.runtime='internal' AND NOT request.dispatch_expected
             AND request.capability_name IN ('mail_send','mail_reply','mail_forward')
             AND EXISTS (SELECT FROM public.mail_outbound_deliveries d WHERE d.authorization_id=request.id
                AND d.agent_id=request.agent_id AND d.connection_id=request.connection_id
                AND d.approver_user_id=request.approver_user_id AND d.mcp_recovery_binding IS NOT NULL)))
    JOIN public.users approver ON approver.id=request.approver_user_id AND approver.is_active
    LEFT JOIN public.services service ON service.id=request.service_id
    LEFT JOIN public.connections connection ON connection.id=request.connection_id AND connection.service_id=service.id
         AND connection.active AND (connection.agent_id=agent.id OR (
             request.source='mcp' AND request.runtime='internal' AND NOT request.dispatch_expected
             AND request.capability_name='mail_set_flags' AND jsonb_typeof(service.mail_config)='object'
             AND request.context_key LIKE ANY(ARRAY['work:%','principal:%'])
             AND EXISTS (SELECT FROM connection_resource_shares r
                 JOIN share_effective_access e USING(share_id)
                 JOIN users u ON u.id=connection.user_id AND u.is_active
                 WHERE r.connection_id=connection.id AND e.agent_id=agent.id AND e.can_write
                 AND r.resource_kind IN ('mail_message','mail_folder'))))
    WHERE ((request.source='runtime' AND request.capability_kind='tool' AND request.runtime='openai_messages' AND request.runtime_grant_id IS NOT NULL AND request.status IN ('pending','approved') AND request.mode='ask' AND request.service_id IS NULL AND request.connection_id IS NULL)
    OR (connection.id IS NOT NULL AND request.source='mcp' AND (request.capability_kind='tool' OR (request.dispatch_expected AND request.capability_kind IN ('resource','prompt'))) AND
         ((NOT request.dispatch_expected AND request.context_key LIKE ANY(ARRAY['conversation:%','native-work:%','native-deep:%']) AND request.capability_kind='tool')
         OR (request.dispatch_expected AND service.can_disable AND service.mcp_config->>'type' IN ('http','sse')
           AND request.context_key LIKE 'principal:%' AND request.status IN ('pending','approved')
           AND (request.mode='ask' OR (request.mode='enabled' AND request.status='approved'
                AND request.decision_source='human' AND request.policy_source='connection')))
         OR (NOT request.dispatch_expected AND (service.code || ':' || request.capability_name)=ANY($1::text[])
             AND (request.context_key LIKE 'work:%' OR request.context_key LIKE 'principal:%' OR request.context_key LIKE 'deep:%:submission:%'))
         OR (NOT request.dispatch_expected AND jsonb_typeof(service.mail_config)='object' AND request.capability_name='mail_process' AND (request.context_key LIKE 'principal:%' OR request.context_key LIKE 'work:%'))
         OR (NOT request.dispatch_expected AND jsonb_typeof(service.mail_config)='object' AND request.capability_name IN ('mail_set_flags','mail_move','mail_trash','mail_send','mail_reply','mail_forward') AND (request.context_key LIKE 'principal:%' OR request.context_key LIKE 'work:%'))
         OR (NOT request.dispatch_expected AND service.code='browser' AND request.capability_name IN ('search_web','browser_open','browser_navigate','browser_content','browser_screenshot','browser_click','browser_type','browser_press','browser_scroll','browser_back') AND request.context_key LIKE 'work:%')
         OR (NOT request.dispatch_expected AND service.code='console' AND request.capability_name IN ('console_exec','console_start','console_poll','console_write','console_stop')
             AND (request.context_key LIKE 'work:%' OR request.context_key LIKE 'deep:%:submission:%'))
         OR (NOT request.dispatch_expected AND request.context_key LIKE 'deep:%:submission:%' AND
             ((request.capability_name='rest_request' AND jsonb_typeof(service.rest_config)='object')
              OR (request.capability_name='mcp_call_tool' AND service.can_disable AND service.mcp_config->>'type' IN ('http','sse'))
              OR (request.capability_name='search_web' AND service.code='browser')))
         OR (NOT request.dispatch_expected AND service.code='file_sharing' AND request.capability_name='file_create' AND (request.context_key LIKE 'work:%' OR request.context_key LIKE 'deep:%:submission:%'))
         OR (NOT request.dispatch_expected AND service.code='agent' AND (request.capability_name IN ('team_list','team_members','agent_list') OR ((request.capability_name IN ('agent_harness_set','agent_harness_reset')) AND (request.context_key LIKE 'work:%' OR request.context_key LIKE 'principal:%')))))
      AND request.runtime='internal' AND (request.context_key LIKE 'deep:%:submission:%' OR
           (request.context_key LIKE ANY(ARRAY['conversation:%','native-work:%','native-deep:%']) AND request.status IN ('pending','approved')) OR
           ((request.context_key LIKE 'work:%' OR request.context_key LIKE 'principal:%' ) AND request.mode='ask' AND request.status IN ('pending','approved')))
      AND (request.mode='ask' OR (
           request.policy_source='connection' AND request.decision_source='human' AND request.decided_at IS NOT NULL
           AND ((request.mode='enabled' AND (request.status IN ('approved','completed')
                OR request.status='invalidated' AND request.cancelled_at IS NOT NULL))
                OR (request.mode='disabled' AND request.status='denied'))))
      AND request.runtime_grant_id IS NULL AND request.runtime_grant_ref IS NULL
      AND request.runtime_permission_id IS NULL))";

// Authorize the exact owning service and capability together. A tool name
// alone cannot make a request visible under a different service account.
fn reference_actions() -> Vec<String> {
    use crate::app::services::native_capabilities::{Inspection, Reference, ServiceChange};
    Reference::ALL
        .into_iter()
        .map(|op| format!("agent:{}", op.tool().name))
        .chain(Inspection::ALL.map(|op|format!("{}:{}",op.service(),op.tool().name)))
        .chain(ServiceChange::ALL.map(|op| format!("{}:{}", op.service_code(), op.tool().name)))
        .collect()
}

const PAGE_FILTERS: &str = "AND (agent.user_id=$2 OR request.approver_user_id=$2 OR $3)
      AND ($4::integer IS NULL OR request.agent_id=$4)
      AND ($5::text IS NULL OR request.status=$5)
      AND ($5 IS DISTINCT FROM 'pending' OR request.expires_at IS NULL OR request.expires_at>CURRENT_TIMESTAMP)
      AND ($6::uuid IS NULL OR request.id=$6)
      AND ($7::timestamptz IS NULL OR (request.created_at,request.id)<($7,$8::uuid))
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
    let Some(encryption) = encryption else {
        return Ok(page);
    };
    let (mut after_created, mut after_id) = (None::<DateTime<Utc>>, None::<Uuid>);
    loop {
        let candidates: Vec<StoredApproval> =
            sqlx::query_as(&format!("{TEAM_APPROVALS} {PAGE_FILTERS}"))
                .bind(reference_actions())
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
            if candidate.external {
                let mut tx = db.begin().await.map_err(storage)?;
                let checked = candidate.review(&mut tx, encryption).await;
                tx.rollback().await.map_err(storage)?;
                let Some(review) = checked? else { continue };
                if !review.title.to_lowercase().contains(&needle)
                    && !(if candidate.runtime_action {
                        "openai_messages"
                    } else {
                        "internal"
                    })
                    .contains(&needle)
                {
                    continue;
                }
                if page.total >= filter.offset && page.items.len() < filter.limit {
                    page.items.push(candidate.remote_summary(&review));
                }
                page.total += 1;
                continue;
            }
            let read = candidate.read()?;
            if read != Action::CreateFile && !titles.matches(read, &needle, false) {
                continue;
            }
            let mut choice = None;
            let mut service_skill = false;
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
                let parked = result?;
                if let Some((proposal, _)) = &parked {
                    service_skill = proposal.service_skill().is_some();
                    choice = preview_change(&proposal.arguments);
                }
                let visible = parked.is_some();
                released?;
                visible
            };
            if visible && (read != Action::CreateFile || titles.matches(read, &needle, service_skill)) {
                if page.total >= filter.offset && page.items.len() < filter.limit {
                    let mut summary = candidate.summary(read, &titles, service_skill);
                    if let Some(choice) = choice {
                        summary.preview = format!("{} · {choice}", summary.preview);
                    }
                    page.items.push(summary);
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
    runtime_scope: Option<&'static str>,
    can_revoke: bool,
) -> Result<Option<Detail>, InferenceError> {
    let Some(encryption) = encryption else {
        return Ok(None);
    };
    let Some(request) = find_visible(db, &scope, request_id).await? else {
        return Ok(None);
    };
    if request.external {
        let Some(review) = request.review(db, encryption).await? else {
            return Ok(None);
        };
        let can_answer = decision_scope.is_some()
            && scope.viewer == request.approver_user_id
            && request.status == "pending";
        let can_cancel = can_revoke && request.managed_by(&scope);
        let runtime_action = request.runtime_action;
        return Ok(Some(Detail {
            summary: request.remote_summary(&review),
            can_answer,
            can_approve: can_answer,
            can_deny: can_answer,
            can_remember: can_answer,
            can_cancel,
            decision_scope: if runtime_action && can_answer {
                runtime_scope
            } else {
                remembered_scope.or(decision_scope).filter(|_| can_answer)
            },
        }));
    }
    let single_use = request.single_use();
    let parked = if single_use {
        let Some(parked) = request.bound_proposal(db, encryption, None).await? else {
            return Ok(None);
        };
        Some(parked)
    } else if request.cancelled {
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
    let can_remember = if can_answer
        && let Some((proposal, Some(proof))) = &parked
    {
        approval::can_remember(db, encryption, proposal, request.id, *proof).await?
    } else {
        false
    };
    let service_skill = parked.as_ref().is_some_and(|(proposal, _)| proposal.service_skill().is_some());
    let change_preview = parked
        .as_ref()
        .and_then(|(proposal, _)| match &proposal.arguments {
            // Exact commands and remote request bodies are for the decision
            // maker only. Keep them out of lists and supervisory views.
            DirectoryApprovalInput::Console(_, args, _) | DirectoryApprovalInput::Connected(_, args, _)
                if can_answer => Some(args.to_string()),
            other => preview_change(other),
        });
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
    let mut summary = request.summary(read, &titles, service_skill);
    if let Some(choice) = change_preview {
        summary.preview = format!("{} · {choice}", summary.preview);
    }
    Ok(Some(Detail {
        summary,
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

pub(crate) async fn answer(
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
    let accepted = decide(db, encryption, &request, actor, approved, remember).await?;
    if accepted == Some(true) {
        crate::app::llm::store::approvals::decision_in(db, request.id, &request.context_key)
            .await.map_err(|_| InferenceError::Storage)?;
    }
    Ok(accepted)
}

async fn decide(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    request: &StoredApproval,
    actor: &Actor,
    approved: bool,
    remember: bool,
) -> Result<Option<bool>, InferenceError> {
    if request.external {
        if remember && !request.runtime_action {
            approval::lock_approval_owner(db, request.agent_id).await?;
            if !capabilities::lock_service(db, request.service_id)
                .await
                .map_err(storage)?
            {
                return Ok(Some(false));
            }
        }
        let Some(review) = request.review(db, encryption).await? else {
            return Ok(None);
        };
        if remember && !request.runtime_action {
            if !request.native_call() {
                return review.remember(db, actor, approved).await.map(Some);
            }
            if !review.decide(db, actor, Some(approved)).await? { return Ok(Some(false)); }
            request.remember_call(db, approved).await?;
            return Ok(Some(true));
        }
        let accepted = review.decide(db, actor, Some(approved)).await?;
        if accepted && remember {
            if !super::runtime_permissions::set(
                db,
                encryption,
                actor.user.id,
                request.agent_id,
                "openai_messages",
                &request.capability_name,
                Some(approved),
            )
            .await
            .map_err(storage)?
            {
                return Err(InferenceError::Forbidden);
            }
            let bound=sqlx::query("UPDATE service_action_authorizations r SET runtime_permission_id=p.id,
                remember_configuration_fingerprint=p.configuration_fingerprint FROM runtime_action_permissions p
                WHERE r.id=$1 AND p.agent_id=r.agent_id AND p.runtime=r.runtime AND p.capability_name=r.capability_name
                AND p.revoked_at IS NULL AND p.allowed=$2 AND p.approver_user_id=r.approver_user_id AND p.policy_version=r.policy_version")
                .bind(request.id).bind(approved).execute(&mut **db).await.map_err(storage)?;
            if bound.rows_affected() != 1 {
                return Err(InferenceError::Forbidden);
            }
        }
        return Ok(Some(accepted));
    }
    if request.single_use() {
        let Some((proposal, proof)) = request.single_proposal(db, encryption, true).await? else {
            return Ok(None);
        };
        let remembered = if remember {
            let Some(proof) = proof else { return Ok(Some(false)) };
            if !approval::can_remember(db, encryption, &proposal, request.id, proof).await? {
                return Ok(Some(false));
            }
            Some(proof)
        } else {
            None
        };
        return approval::answer(db, encryption, &proposal, request.id, actor, approved, remembered)
            .await
            .map(Some);
    }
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
        request.read()?.directory()?,
    )
    .await
}

pub(crate) async fn cancel(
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
    let cancelled = cancel_visible(db, encryption, &request, actor).await?;
    if cancelled == Some(true) {
        crate::app::llm::store::approvals::decision_in(db, request.id, &request.context_key)
            .await.map_err(|_| InferenceError::Storage)?;
    }
    Ok(cancelled)
}

async fn cancel_visible(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    request: &StoredApproval,
    actor: &Actor,
) -> Result<Option<bool>, InferenceError> {
    if request.external {
        let Some(review) = request.review(db, encryption).await? else {
            return Ok(None);
        };
        return review.decide(db, actor, None).await.map(Some);
    }
    if request.single_use() {
        let Some((proposal, Some(proof))) = request.single_proposal(db, encryption, true).await?
        else {
            return Ok(None);
        };
        return approval::cancel_unconsumed(db, encryption, &proposal, request.id, proof, actor)
            .await
            .map(Some);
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
        request.read()?.directory()?,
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
    if request.external {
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
    if request.external {
        return Ok(false);
    }
    request.matches_recorded_answer(db, encryption).await
}

async fn find_visible(
    db: &mut Tx<'_>,
    scope: &Scope,
    request_id: Uuid,
) -> Result<Option<StoredApproval>, InferenceError> {
    sqlx::query_as(&format!("{TEAM_APPROVALS} {PAGE_FILTERS}"))
        .bind(reference_actions())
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
         AND request.approver_user_id=$2 AND request.agent_id=$3 AND request.context_key=ANY($4)
         AND request.status='pending' AND (request.expires_at IS NULL OR request.expires_at>CURRENT_TIMESTAMP)
         ORDER BY request.created_at DESC, request.id DESC"
    ))
    .bind(reference_actions()).bind(viewer).bind(agent).bind(contexts)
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

#[test]
fn service_skill_approval_distinguishes_shared_and_private_creation_without_disclosing_content() {
    let titles = Titles {
        create_file: "Private document",
        create_service_skill: "Shared skill",
        set_harness: "",
        reset_harness: "",
        agents: "",
        list: "",
        members: "",
    };
    let path = "galaris://skill/service-synthetic/SKILL.md";
    let skill = DirectoryApprovalInput::CreateFile(serde_json::json!({
        "path":path, "content":"Synthetic private payload"
    }));
    let document = DirectoryApprovalInput::CreateFile(serde_json::json!({
        "path":"data://", "name":"Measurements", "content":"[42]"
    }));
    let text = DirectoryApprovalInput::CreateFile(serde_json::json!({
        "path":"document://", "name":"Shell survey", "content":"<p>Synthetic private content.</p>"
    }));
    let data_alias = DirectoryApprovalInput::CreateFile(serde_json::json!({
        "path":"document://", "document_format":"data", "content":"[]"
    }));
    for (input, title, preview) in [
        (skill, "Shared skill", path),
        (document, "Private document", "data:// · Measurements"),
        (text, "Private document", "document:// · Shell survey"),
        (data_alias, "Private document", "data:// · Dataset"),
    ] {
        let shared = input.service_skill().is_some();
        assert_eq!(titles.for_read(Action::CreateFile, shared), title);
        assert!(titles.matches(Action::CreateFile, &title.to_lowercase(), shared));
        assert_eq!(preview_change(&input).as_deref(), Some(preview));
    }
}
