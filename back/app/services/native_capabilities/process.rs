//! A Process connection grants use. Administration additionally requires a
//! local scope on that exact account.
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ProcessRead {
    Engines,
    List,
    Get,
    History,
    RunList,
    RunGet,
    Children,
    Occurrence,
    Metrics,
    Validate,
}
impl ProcessRead {
    pub(crate) const ALL: [Self; 10] = [
        Self::Engines,
        Self::List,
        Self::Get,
        Self::History,
        Self::RunList,
        Self::RunGet,
        Self::Children,
        Self::Occurrence,
        Self::Metrics,
        Self::Validate,
    ];
    pub(crate) fn tool(self) -> &'static Tool {
        match self {
            Self::Engines => &Tool {
                name: "process_admin_engines",
                description: "List configured process engines. Requires global scope on the Process connection.",
                default: State::Enabled,
                conversation: false,
            },
            Self::List => &Tool {
                name: "process_admin_list",
                description: "List process definitions for every agent, optionally filtered by assigned agent.",
                default: State::Enabled,
                conversation: false,
            },
            Self::Get => &Tool {
                name: "process_admin_get",
                description: "Return any agent's process definition by its Galaris process ID.",
                default: State::Enabled,
                conversation: false,
            },
            Self::History => &Tool {
                name: "process_history",
                description: "Read a Process definition's saved BPMN history for review. Launches have no selectable version.",
                default: State::Enabled,
                conversation: false,
            },
            Self::RunList => &Tool {
                name: "process_admin_list_runs",
                description: "List process runs for every agent, optionally filtered by agent or workflow.",
                default: State::Enabled,
                conversation: false,
            },
            Self::RunGet => &Tool {
                name: "process_admin_get_run",
                description: "Read the persisted details of any agent's process run. The legacy refresh_if_stale flag only requests a freshness indication.",
                default: State::Enabled,
                conversation: false,
            },
            Self::Children => &Tool {
                name: "process_run_children",
                description: "Read one authorized page of a run's immediate child processes, without a depth limit.",
                default: State::Enabled,
                conversation: false,
            },
            Self::Occurrence => &Tool {
                name: "process_run_occurrence",
                description: "Read one authorized activity occurrence, including actual prompts, attempt receipts, WorkItems and child runs.",
                default: State::Enabled,
                conversation: false,
            },
            Self::Metrics => &Tool {
                name: "process_run_metrics",
                description: "Read direct and inclusive recorded costs and tokens, with partial coverage and per-Work accounting.",
                default: State::Enabled,
                conversation: false,
            },
            Self::Validate => &Tool {
                name: "process_validate",
                description: "Validate BPMN or a typed graph without saving or executing effects.",
                default: State::Enabled,
                conversation: false,
            },
        }
    }
    pub(crate) fn conservative_policy(self) -> bool {
        matches!(self, Self::List | Self::Get | Self::RunList | Self::RunGet)
    }
    pub(crate) fn array(self) -> bool {
        matches!(self, Self::List | Self::Engines | Self::RunList)
    }
    pub(crate) async fn account(
        self,
        tx: &mut Transaction<'_, Postgres>,
        agent: i32,
    ) -> Result<(i32, i32, String), InferenceError> {
        self.offer(tx,agent,&mut ConversationApproval::default()).await
    }
    pub(crate) async fn offer(
        self,
        tx: &mut Transaction<'_, Postgres>,
        agent: i32,
        approval: &mut ConversationApproval,
    ) -> Result<(i32, i32, String), InferenceError> {
        let (service, connection) = process_offer(tx,agent,self.tool(),approval).await?;
        let level = local_management_scope(tx, connection)
            .await?
            .unwrap_or_else(|| "usage".into());
        if self == Self::Engines && level != "all"
            || !matches!(
                self,
                Self::History | Self::Children | Self::Occurrence | Self::Metrics | Self::Validate
            ) && !matches!(level.as_str(), "all" | "team" | "personal")
        {
            return Err(InferenceError::Forbidden);
        }
        Ok((service, connection, level))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ProcessChange {
    Start,
    AdminStart,
    Control,
    Cancel,
    AdminCancel,
    Signal,
    Sync,
    DeleteRun,
    Retry,
    AdminRetry,
    Analyze,
    AdminAnalyze,
    Refresh,
    New,
    Save,
    Restore,
    Archive,
    Share,
    Create,
    Edit,
    Delete,
}
impl ProcessChange {
    pub(crate) fn launch(self) -> bool {
        matches!(self, Self::Start | Self::AdminStart)
    }
    pub(crate) fn run(self) -> bool {
        matches!(self, Self::Control | Self::Cancel | Self::AdminCancel)
    }
    pub(crate) fn owner(self) -> bool {
        matches!(
            self,
            Self::Start
                | Self::Analyze
                | Self::Retry
                | Self::Control
                | Self::Cancel
                | Self::Signal
                | Self::New
                | Self::Save
                | Self::Restore
                | Self::Archive
                | Self::Share
        )
    }
    pub(crate) fn tool(self) -> &'static Tool {
        match self {
            Self::Analyze => &Tool {
                name: "process_analyze_run",
                description: "Explain the result and errors of a run allowed by its Process sharing policy or dedicated Process administration.",
                default: State::Ask,
                conversation: false,
            },
            Self::AdminAnalyze => &Tool {
                name: "process_admin_analyze_run",
                description: "Analyze the result and errors of any agent's process run.",
                default: State::Ask,
                conversation: false,
            },
            Self::Refresh => &Tool {
                name: "process_admin_refresh_run",
                description: "Refresh any agent's active process run from its engine.",
                default: State::Ask,
                conversation: false,
            },
            Self::Retry => &Tool {
                name: "process_run_retry",
                description: "Launch a terminal native run again using its inputs and canonical files with the latest saved process. Reuse the same idempotency key if the reply is lost.",
                default: State::Ask,
                conversation: false,
            },
            Self::AdminRetry => &Tool {
                name: "process_admin_retry_run",
                description: "Retry any agent's failed or cancelled process run.",
                default: State::Ask,
                conversation: false,
            },
            Self::DeleteRun => &Tool {
                name: "process_admin_delete_run",
                description: "Permanently delete any terminal process run.",
                default: State::Ask,
                conversation: false,
            },
            Self::Sync => &Tool {
                name: "process_admin_sync",
                description: "Read the workflows currently exposed by one process engine before creating or updating their Galaris assignments.",
                default: State::Ask,
                conversation: false,
            },
            Self::Signal => &Tool {
                name: "process_run_signal",
                description: "Deliver an observed event to its exact waiting native run. Reuse event_id on repeated delivery. The event name and correlation must match an active wait.",
                default: State::Ask,
                conversation: false,
            },
            Self::Control => &Tool {
                name: "process_run_control",
                description: "Persist pause, resume, step or breakpoints for your run. Reuse command_key if the reply is lost; expected_revision detects concurrent debugger changes.",
                default: State::Ask,
                conversation: false,
            },
            Self::Cancel => &Tool {
                name: "process_run_cancel",
                description: "Request cancellation of your run and confirm actual termination of its admitted activities.",
                default: State::Ask,
                conversation: false,
            },
            Self::AdminCancel => &Tool {
                name: "process_admin_cancel_run",
                description: "Cancel any agent's active process run.",
                default: State::Ask,
                conversation: false,
            },
            Self::Start => &super::PROCESS_START,
            Self::AdminStart => &Tool {
                name: "process_admin_start",
                description: "Start a local deterministic Process assigned to the selected agent and return a tracking ID.",
                default: State::Ask,
                conversation: false,
            },
            Self::New => &Tool {
                name: "process_create",
                description: "Create your private internal BPMN process from a typed graph or BPMN XML; its code is immutable.",
                default: State::Ask,
                conversation: false,
            },
            Self::Save => &Tool {
                name: "process_update",
                description: "Update a process you may edit with the read expected_revision. Future launches use this save; active runs keep their original graph.",
                default: State::Ask,
                conversation: false,
            },
            Self::Restore => &Tool {
                name: "process_restore",
                description: "Restore a readable Process revision as a new current BPMN save, if you may edit the process.",
                default: State::Ask,
                conversation: false,
            },
            Self::Archive => &Tool {
                name: "process_archive",
                description: "Archive or reactivate a process you can edit. Existing runs retain their history.",
                default: State::Ask,
                conversation: false,
            },
            Self::Share => &Tool {
                name: "process_share",
                description: "As the Process definition owner, grant an agent read/edit access or remove its Process grant.",
                default: State::Ask,
                conversation: false,
            },
            Self::Create => &Tool {
                name: "process_admin_create",
                description: "Create and assign a process definition to the selected agent.",
                default: State::Ask,
                conversation: false,
            },
            Self::Delete => &Tool {
                name: "process_admin_delete",
                description: "Soft-delete any agent's process definition while preserving run history.",
                default: State::Ask,
                conversation: false,
            },
            Self::Edit => &Tool {
                name: "process_admin_update",
                description: "Update the assignment, engine workflow, label, or description of any process definition. Omitted fields are preserved.",
                default: State::Ask,
                conversation: false,
            },
        }
    }
}
