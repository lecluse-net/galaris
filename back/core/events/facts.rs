//! Only the final transaction owner calls this port. No request values,
//! file paths, credentials or message bodies can enter these signals.
use futures_util::future::BoxFuture;
use sqlx::{Postgres, Transaction};
use std::sync::OnceLock;

type Tx<'a> = Transaction<'a, Postgres>;
type Result<T = ()> = std::result::Result<T, sqlx::Error>;

macro_rules! facts {
    ($($kind:ident => ($name:literal, $owner:literal),)+) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub(crate) enum Fact { $($kind,)+ }
        impl Fact {
            pub(crate) const ALL: &[Self] = &[$(Self::$kind,)+];

            pub(crate) const fn name(self) -> &'static str {
                match self { $(Self::$kind => $name,)+ }
            }

            pub(crate) const fn source(self) -> &'static str {
                match self { $(Self::$kind => $owner,)+ }
            }
        }
    };
}

facts! {
    GoalCycleStarted => ("goal.cycle.started", "goal"),
    GoalOccurrenceLinked => ("goal.occurrence_linked", "goal"),
    GoalCycleWorkAdmitted => ("goal.cycle.work_admitted", "goal"),
    GoalFailed => ("goal.failed", "goal"),
    GoalOccurrenceDue => ("goal.occurrence_due", "goal"),
    GoalOccurrenceSkipped => ("goal.occurrence_skipped", "goal"),
    GoalCycleExecutionFinished => ("goal.cycle.execution_finished", "goal"),
    GoalCycleDecided => ("goal.cycle.decided", "goal"),
    GoalCycleContinued => ("goal.cycle.continued", "goal"),
    GoalCycleStopped => ("goal.cycle.stopped", "goal"),
    GoalCycleJudging => ("goal.cycle.judging", "goal"),
    GoalCycleJudgementFailed => ("goal.cycle.judgement_failed", "goal"),
    AgentProfileChanged => ("agent.profile_changed", "agent"),
    AgentInstructionsChanged => ("agent.instructions_changed", "agent"),
    AgentManagerChanged => ("agent.manager_changed", "agent"),
    AgentAvatarChanged => ("agent.avatar_changed", "agent"),
    AgentAvatarRemoved => ("agent.avatar_removed", "agent"),
    AgentAvatarGenerated => ("agent.avatar_generated", "agent"),
    AgentDriverChanged => ("agent.driver_changed", "agent"),
    HarnessAssigned => ("harness.assigned", "harnesses"),
    HarnessUnassigned => ("harness.unassigned", "harnesses"),
    UserPreferencesChanged => ("user.preferences_changed", "user"),
    UserActivated => ("user.activated", "user"),
    UserDeactivated => ("user.deactivated", "user"),
    SkillCreated => ("skill.created", "skill"),
    SkillUpdated => ("skill.updated", "skill"),
    SkillDeleted => ("skill.deleted", "skill"),
    SkillImported => ("skill.imported", "skill"),
    SkillRescanCompleted => ("skill.rescan_completed", "skill"),
    SkillOwnershipAssigned => ("skill.ownership_assigned", "skill"),
    SkillOwnershipReleased => ("skill.ownership_released", "skill"),
    SkillOwnershipTransferred => ("skill.ownership_transferred", "skill"),
    SkillFileUpdated => ("skill.file_updated", "skill"),
    SkillPermissionChanged => ("skill.permission_changed", "skill"),
    SkillCategoryPermissionChanged => ("skill.category.permission_changed", "skill"),
    AgentArchived => ("agent.archived", "agent"),
    AgentCreated => ("agent.created", "agent"),
    AgentTeamJoined => ("agent.team_joined", "agent"),
    AgentTeamLeft => ("agent.team_left", "agent"),
    AgentTitleCreated => ("agent.title.created", "agent"),
    AgentTitleDeleted => ("agent.title.deleted", "agent"),
    AgentTitleUpdated => ("agent.title.updated", "agent"),
    AgentUpdated => ("agent.updated", "agent"),
    CalendarActionCancelled => ("calendar.action.cancelled", "calendar"),
    CalendarActionCreated => ("calendar.action.created", "calendar"),
    CalendarActionFailed => ("calendar.action.failed", "calendar"),
    CalendarActionRelaunched => ("calendar.action.relaunched", "calendar"),
    CalendarActionSkipped => ("calendar.action.skipped", "calendar"),
    CalendarActionSubmitted => ("calendar.action.submitted", "calendar"),
    CalendarActionUpdated => ("calendar.action.updated", "calendar"),
    CalendarCreated => ("calendar.created", "calendar"),
    CalendarDeleted => ("calendar.deleted", "calendar"),
    CalendarDisabled => ("calendar.disabled", "calendar"),
    CalendarEnabled => ("calendar.enabled", "calendar"),
    CalendarEventCreated => ("calendar.event.created", "calendar"),
    CalendarEventDeleted => ("calendar.event.deleted", "calendar"),
    CalendarEventDurationChanged => ("calendar.event.duration_changed", "calendar"),
    CalendarEventLocationChanged => ("calendar.event.location_changed", "calendar"),
    CalendarEventRecurrenceChanged => ("calendar.event.recurrence_changed", "calendar"),
    CalendarEventRescheduled => ("calendar.event.rescheduled", "calendar"),
    CalendarEventUpdated => ("calendar.event.updated", "calendar"),
    CalendarOccurrenceExceptionCreated => ("calendar.occurrence.exception_created", "calendar"),
    CalendarOccurrenceExcluded => ("calendar.occurrence.excluded", "calendar"),
    CalendarOccurrenceRescheduled => ("calendar.occurrence.rescheduled", "calendar"),
    CalendarSyncConflictDetected => ("calendar.sync.conflict_detected", "calendar"),
    CalendarSyncConflictResolved => ("calendar.sync.conflict_resolved", "calendar"),
    CalendarSyncFailed => ("calendar.sync.failed", "calendar"),
    CalendarSyncStarted => ("calendar.sync.started", "calendar"),
    CalendarSyncSucceeded => ("calendar.sync.succeeded", "calendar"),
    CalendarUpdated => ("calendar.updated", "calendar"),
    ChatDeepForked => ("chat.deep.forked", "chat"),
    ChatDeepStopRequested => ("chat.deep.stop_requested", "chat"),
    ChatDraftCleared => ("chat.draft.cleared", "chat"),
    ChatDraftFileAdded => ("chat.draft.file_added", "chat"),
    ChatDraftFileRemoved => ("chat.draft.file_removed", "chat"),
    ChatDraftSaved => ("chat.draft.saved", "chat"),
    ChatRoomArchived => ("chat.room.archived", "chat"),
    ChatRoomCreated => ("chat.room.created", "chat"),
    ChatRoomMuted => ("chat.room.muted", "chat"),
    ChatRoomRenamed => ("chat.room.renamed", "chat"),
    ChatRoomUnarchived => ("chat.room.unarchived", "chat"),
    ChatRoomUnmuted => ("chat.room.unmuted", "chat"),
    ChatRoomUpdated => ("chat.room.updated", "chat"),
    ConnectionAutoAnswerChanged => ("connection.auto_answer_changed", "connection"),
    ConnectionCreated => ("connection.created", "connection"),
    ConnectionDelegationChanged => ("connection.delegation_changed", "connection"),
    ConnectionDeleted => ("connection.deleted", "connection"),
    ConnectionDisabled => ("connection.disabled", "connection"),
    ConnectionEnabled => ("connection.enabled", "connection"),
    ConnectionFunctionPolicyChanged => ("connection.function_policy_changed", "connection"),
    ConnectionInheritanceChanged => ("connection.inheritance_changed", "connection"),
    ConnectionParameterRemoved => ("connection.parameter_removed", "connection"),
    ConnectionParameterSet => ("connection.parameter_set", "connection"),
    ConnectionParametersUpdated => ("connection.parameters_updated", "connection"),
    ConnectionScopeChanged => ("connection.scope_changed", "connection"),
    ConnectionUpdated => ("connection.updated", "connection"),
    ContactCreated => ("contact.created", "contact"),
    ContactForgotten => ("contact.forgotten", "contact"),
    ContactUpdated => ("contact.updated", "contact"),
    DocumentAppPermissionGranted => ("document.app_permission_granted", "document"),
    DocumentAppPermissionRevoked => ("document.app_permission_revoked", "document"),
    DocumentAttachmentAdded => ("document.attachment_added", "document"),
    DocumentAttachmentRemoved => ("document.attachment_removed", "document"),
    DocumentContentRevised => ("document.content_revised", "document"),
    DocumentCreated => ("document.created", "document"),
    DocumentDataLinked => ("document.data_linked", "document"),
    DocumentDataUnlinked => ("document.data_unlinked", "document"),
    DocumentDeleted => ("document.deleted", "document"),
    DocumentFolderChanged => ("document.folder_changed", "document"),
    DocumentIconChanged => ("document.icon_changed", "document"),
    DocumentImageImported => ("document.image_imported", "document"),
    DocumentImported => ("document.imported", "document"),
    DocumentKeywordsChanged => ("document.keywords_changed", "document"),
    DocumentMetadataChanged => ("document.metadata_changed", "document"),
    DocumentOwnerChanged => ("document.owner_changed", "document"),
    DocumentParentChanged => ("document.parent_changed", "document"),
    DocumentProcessLinked => ("document.process_linked", "document"),
    DocumentProcessUnlinked => ("document.process_unlinked", "document"),
    DocumentReferenceAdded => ("document.reference_added", "document"),
    DocumentReferenceRemoved => ("document.reference_removed", "document"),
    DocumentRenamed => ("document.renamed", "document"),
    DocumentRevisionRestored => ("document.revision_restored", "document"),
    DocumentTagAdded => ("document.tag_added", "document"),
    DocumentTagRemoved => ("document.tag_removed", "document"),
    DocumentThumbnailReady => ("document.thumbnail_ready", "document"),
    DocumentTopicChanged => ("document.topic_changed", "document"),
    DocumentTopicRemoved => ("document.topic_removed", "document"),
    DocumentUpdated => ("document.updated", "document"),
    DreamDisabled => ("dream.disabled", "params"),
    DreamEnabled => ("dream.enabled", "params"),
    DreamManualRequested => ("dream.manual_requested", "dream"),
    DreamRunApplied => ("dream.run.applied", "dream"),
    DreamRunClaimed => ("dream.run.claimed", "dream"),
    DreamRunStarted => ("dream.run.started", "dream"),
    DreamRunFailed => ("dream.run.failed", "dream"),
    DreamRunLeaseExpired => ("dream.run.lease_expired", "dream"),
    DreamRunRecovered => ("dream.run.recovered", "dream"),
    DreamRunRetryScheduled => ("dream.run.retry_scheduled", "dream"),
    DreamRunSucceeded => ("dream.run.succeeded", "dream"),
    FolderCreated => ("folder.created", "document"),
    FolderDeleted => ("folder.deleted", "document"),
    FolderIconChanged => ("folder.icon_changed", "document"),
    FolderMoved => ("folder.moved", "document"),
    FolderRenamed => ("folder.renamed", "document"),
    FolderUpdated => ("folder.updated", "document"),
    GoalCadenceChanged => ("goal.cadence_changed", "goal"),
    GoalCategoryCreated => ("goal.category.created", "goal"),
    GoalCategoryDeleted => ("goal.category.deleted", "goal"),
    GoalCategoryUpdated => ("goal.category.updated", "goal"),
    GoalCompleted => ("goal.completed", "goal"),
    GoalCreated => ("goal.created", "goal"),
    GoalDeleted => ("goal.deleted", "goal"),
    GoalPaused => ("goal.paused", "goal"),
    GoalReferrerChanged => ("goal.referrer_changed", "goal"),
    GoalResumed => ("goal.resumed", "goal"),
    GoalRunRequested => ("goal.run_requested", "goal"),
    GoalUpdated => ("goal.updated", "goal"),
    HarnessCreated => ("harness.created", "harnesses"),
    HarnessRetired => ("harness.retired", "harnesses"),
    HarnessUpdated => ("harness.updated", "harnesses"),
    InvitationAccepted => ("invitation.accepted", "user"),
    InvitationCreated => ("invitation.created", "user"),
    LabCaseAdded => ("lab.case_added", "lab"),
    LabCaseRemoved => ("lab.case_removed", "lab"),
    LabCaseUpdated => ("lab.case_updated", "lab"),
    LabDatasetCreated => ("lab.dataset_created", "lab"),
    LabDatasetDeleted => ("lab.dataset_deleted", "lab"),
    LabDatasetRestored => ("lab.dataset_restored", "lab"),
    LabDatasetUpdated => ("lab.dataset_updated", "lab"),
    LlmProviderCreated => ("llm.provider.created", "llm"),
    LlmProviderProfileCreated => ("llm.provider.profile_created", "llm"),
    LlmProviderProfileRemoved => ("llm.provider.profile_removed", "llm"),
    LlmProviderProfileUpdated => ("llm.provider.profile_updated", "llm"),
    LlmProviderRemoved => ("llm.provider.removed", "llm"),
    LlmProviderUpdated => ("llm.provider.updated", "llm"),
    MailOutboundApproved => ("mail.outbound.approved", "mail"),
    MailOutboundRejected => ("mail.outbound.rejected", "mail"),
    MailOutboundSubmitting => ("mail.outbound.submitting", "mail"),
    MemoryItemCreated => ("memory.item.created", "memory"),
    MemoryItemForgotten => ("memory.item.forgotten", "memory"),
    MemoryItemUpdated => ("memory.item.updated", "memory"),
    PluginActivated => ("plugin.activated", "plugin"),
    PluginDeactivated => ("plugin.deactivated", "plugin"),
    PluginInstalled => ("plugin.installed", "plugin"),
    PluginRemoved => ("plugin.removed", "plugin"),
    ProcessDefinitionArchived => ("process.definition.archived", "process"),
    ProcessDefinitionCreated => ("process.definition.created", "process"),
    ProcessDefinitionOwnerChanged => ("process.definition.owner_changed", "process"),
    ProcessDefinitionRestored => ("process.definition.restored", "process"),
    ProcessDefinitionRevised => ("process.definition.revised", "process"),
    ProcessDefinitionRevisionRestored => ("process.definition.revision_restored", "process"),
    ProcessDefinitionUpdated => ("process.definition.updated", "process"),
    ProcessRunDeleted => ("process.run.deleted", "process"),
    ProjectConfigCreated => ("project.config.created", "project"),
    ProjectConfigReordered => ("project.config.reordered", "project"),
    ProjectConfigUpdated => ("project.config.updated", "project"),
    ProjectCreated => ("project.created", "project"),
    ProjectDeleted => ("project.deleted", "project"),
    ProjectSelected => ("project.selected", "project"),
    ProjectTaskArchived => ("project.task.archived", "project"),
    ProjectTaskAttachmentAdded => ("project.task.attachment_added", "project"),
    ProjectTaskAttachmentRemoved => ("project.task.attachment_removed", "project"),
    ProjectTaskAttachmentRenamed => ("project.task.attachment_renamed", "project"),
    ProjectTaskCategoryChanged => ("project.task.category_changed", "project"),
    ProjectTaskCommentAdded => ("project.task.comment_added", "project"),
    ProjectTaskCompleted => ("project.task.completed", "project"),
    ProjectTaskCreated => ("project.task.created", "project"),
    ProjectTaskDescriptionChanged => ("project.task.description_changed", "project"),
    ProjectTaskDueDateChanged => ("project.task.due_date_changed", "project"),
    ProjectTaskOwnerChanged => ("project.task.owner_changed", "project"),
    ProjectTaskParentChanged => ("project.task.parent_changed", "project"),
    ProjectTaskPriorityChanged => ("project.task.priority_changed", "project"),
    ProjectTaskProgressChanged => ("project.task.progress_changed", "project"),
    ProjectTaskProjectChanged => ("project.task.project_changed", "project"),
    ProjectTaskRelationAdded => ("project.task.relation_added", "project"),
    ProjectTaskRelationRemoved => ("project.task.relation_removed", "project"),
    ProjectTaskReopened => ("project.task.reopened", "project"),
    ProjectTaskStatusChanged => ("project.task.status_changed", "project"),
    ProjectTaskTimeLogged => ("project.task.time_logged", "project"),
    ProjectTaskTitleChanged => ("project.task.title_changed", "project"),
    ProjectTaskTopicAdded => ("project.task.topic_added", "project"),
    ProjectTaskTopicRemoved => ("project.task.topic_removed", "project"),
    ProjectTaskTrackerChanged => ("project.task.tracker_changed", "project"),
    ProjectTaskUnarchived => ("project.task.unarchived", "project"),
    ProjectTaskUpdated => ("project.task.updated", "project"),
    ProjectTaskWorkLinked => ("project.task.work_linked", "project"),
    ProjectUpdated => ("project.updated", "project"),
    RoleAssigned => ("role.assigned", "authorize"),
    RoleCreated => ("role.created", "authorize"),
    RoleDefaultChanged => ("role.default_changed", "authorize"),
    RoleDeleted => ("role.deleted", "authorize"),
    RolePrivilegesChanged => ("role.privileges_changed", "authorize"),
    RoleUnassigned => ("role.unassigned", "authorize"),
    RoleUpdated => ("role.updated", "authorize"),
    ServiceCreated => ("service.created", "services"),
    ServiceDeleted => ("service.deleted", "services"),
    ServiceImported => ("service.imported", "services"),
    ServiceGlobalParametersChanged => ("service.global_parameters_changed", "services"),
    ServiceUpdated => ("service.updated", "services"),
    SettingsPushChanged => ("settings.push_changed", "params"),
    SettingsReset => ("settings.reset", "params"),
    SettingsUpdated => ("settings.updated", "params"),
    SharePolicyChanged => ("share.policy_changed", "project"),
    SkillCategoryCreated => ("skill.category.created", "skill"),
    SkillCategoryDeleted => ("skill.category.deleted", "skill"),
    SkillCategoryUpdated => ("skill.category.updated", "skill"),
    SkillCategoryChanged => ("skill.category_changed", "skill"),
    SkillDisabled => ("skill.disabled", "skill"),
    SkillEnabled => ("skill.enabled", "skill"),
    TeamArchived => ("team.archived", "team"),
    TeamCreated => ("team.created", "team"),
    TeamUpdated => ("team.updated", "team"),
    TeamUserJoined => ("team.user_joined", "team"),
    TeamUserLeft => ("team.user_left", "team"),
    TopicCreated => ("topic.created", "topic"),
    TopicDeleted => ("topic.deleted", "topic"),
    TopicItemAdded => ("topic.item_added", "topic"),
    TopicItemRemoved => ("topic.item_removed", "topic"),
    TopicUpdated => ("topic.updated", "topic"),
    UserAvatarChanged => ("user.avatar_changed", "user"),
    UserAvatarRemoved => ("user.avatar_removed", "user"),
    UserCreated => ("user.created", "user"),
    UserDeleted => ("user.deleted", "user"),
    UserUpdated => ("user.updated", "user"),
    VoiceEnded => ("voice.ended", "voice"),
    VoiceFailed => ("voice.failed", "voice"),
    VoiceStarted => ("voice.started", "voice"),
}

pub(crate) type Dispatch = Box<dyn FnOnce() + Send>;

pub(crate) trait Publisher: Send + Sync {
    fn stage<'a>(&self, db: &'a mut sqlx::PgConnection, facts: &[Fact]) -> BoxFuture<'a, Result<Dispatch>>;
}

// One installed server owns a single registry. Standalone tools and isolated
// domain tests without a publisher retain their original transaction path.
static PUBLISHER: OnceLock<Box<dyn Publisher>> = OnceLock::new();

#[cfg(test)]
tokio::task_local! {
    static TEST_PUBLISHER: Box<dyn Publisher>;
}

#[cfg(test)]
pub(crate) async fn with_test_publisher<T>(
    publisher: impl Publisher + 'static,
    task: impl Future<Output = T>,
) -> T {
    TEST_PUBLISHER.scope(Box::new(publisher), task).await
}

pub(crate) fn install(publisher: impl Publisher + 'static) -> Result {
    PUBLISHER
        .set(Box::new(publisher))
        .map_err(|_| sqlx::Error::Protocol("Duplicate event publisher".into()))
}

pub(crate) async fn commit(tx: Tx<'_>, facts: Vec<Fact>) -> Result {
    commit_with(tx, facts, |tx| tx.commit()).await
}

/// The transaction owner can retain its storage error contract. A failed
/// admission drops unpublished bytes. A failed commit drops all direct calls.
pub(crate) async fn commit_with<'a, F, E>(
    mut tx: Tx<'a>, facts: Vec<Fact>, finalize: impl FnOnce(Tx<'a>) -> F + Send + 'a,
) -> std::result::Result<(), E>
where
    E: From<sqlx::Error>,
    F: Future<Output = std::result::Result<(), E>> + Send + 'a,
{
    if facts.is_empty() {
        return finalize(tx).await;
    }
    let dispatch = stage(&mut tx, &facts).await?;
    finalize(tx).await?;
    if let Some(dispatch) = dispatch {
        dispatch();
    } else {
        #[cfg(test)]
        Fact::report_committed(&facts);
    }
    Ok(())
}

async fn stage(db: &mut sqlx::PgConnection, facts: &[Fact]) -> Result<Option<Dispatch>> {
    #[cfg(test)]
    if TEST_PUBLISHER.try_with(|_| ()).is_ok() {
        return TEST_PUBLISHER.with(|publisher| publisher.stage(db, facts)).await.map(Some);
    }
    match PUBLISHER.get() {
        Some(publisher) => publisher.stage(db, facts).await.map(Some),
        None => Ok(None),
    }
}

impl Fact {
    /// The isolated producer suite also exercises HTTP servers on other tasks.
    /// Report only typed names after a successful outer commit, never payloads.
    #[cfg(test)]
    pub(crate) fn report_committed(facts: &[Self]) {
        if std::env::var_os("GALARIS_TEST_EVENT_PRODUCERS").is_some() {
            for fact in facts {
                println!("confirmed-event {}", fact.name());
            }
        }
    }

    pub(crate) async fn commit(self, tx: Tx<'_>) -> Result {
        commit(tx, vec![self]).await
    }

    pub(crate) async fn commit_if(self, tx: Tx<'_>, changed: bool) -> Result {
        if changed {
            self.commit(tx).await
        } else {
            tx.commit().await
        }
    }
}
