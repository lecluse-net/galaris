//! Lab access is independent of inspection of real conversations or calls.
use super::*;
type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LabRead {
    List,
    Get,
    InputPreview,
    Models,
    ProcessCampaignGet,
    WorkCandidates,
    WorkList,
    SourceList,
    TopicPreview,
    TopicAgentList,
    TopicPersonList,
    PromptDefaults,
    ReviewList,
    ReviewGet,
    OperationGet,
    DatasetList,
    DatasetGet,
    CaseList,
    CaseGet,
    RunList,
    RunGet,
    RunCompare,
    RunResults,
    CampaignList,
    CampaignGet,
}

impl LabRead {
    pub(crate) const ALL: [Self; 25] = [
        Self::List,
        Self::Get,
        Self::InputPreview,
        Self::Models,
        Self::ProcessCampaignGet,
        Self::WorkCandidates,
        Self::WorkList,
        Self::SourceList,
        Self::TopicPreview,
        Self::TopicAgentList,
        Self::TopicPersonList,
        Self::PromptDefaults,
        Self::ReviewList,
        Self::ReviewGet,
        Self::OperationGet,
        Self::DatasetList,
        Self::DatasetGet,
        Self::CaseList,
        Self::CaseGet,
        Self::RunList,
        Self::RunGet,
        Self::RunCompare,
        Self::RunResults,
        Self::CampaignList,
        Self::CampaignGet,
    ];
    pub(crate) const fn tool(self) -> &'static Tool {
        match self {
            Self::ProcessCampaignGet => &Tool {
                name: "lab_process_campaign_get",
                description: "Inspect owned process campaign cases and their run, dataset, duration, cost and exact-check evidence.",
                default: State::Enabled,
                conversation: false,
            },
            Self::WorkCandidates => &Tool {
                name: "lab_work_candidates",
                description: "Discover registered Lab WorkItems or available Work evidence, with pagination.",
                default: State::Enabled,
                conversation: false,
            },
            Self::WorkList => &Tool {
                name: "lab_work_list",
                description: "Discover registered Lab WorkItems or available Work evidence, with pagination.",
                default: State::Enabled,
                conversation: false,
            },
            Self::SourceList => &Tool {
                name: "lab_source_list",
                description: "Discover real capture sources. Requires delegated execution inspection in Galaris and Chat.",
                default: State::Enabled,
                conversation: false,
            },
            Self::TopicPreview => &Tool {
                name: "lab_topic_messages_preview",
                description: "Preview up to 500 chronological messages from one agent connection, correspondent and inclusive time range. Check truncated before capture.",
                default: State::Enabled,
                conversation: false,
            },
            Self::TopicAgentList => &Tool {
                name: "lab_topic_agent_list",
                description: "List agents with Topic capture sources; administrative source access required.",
                default: State::Enabled,
                conversation: false,
            },
            Self::TopicPersonList => &Tool {
                name: "lab_topic_person_list",
                description: "List source interlocutors for a Topic experiment.",
                default: State::Enabled,
                conversation: false,
            },
            Self::PromptDefaults => &Tool {
                name: "lab_prompt_defaults",
                description: "Inspect effective Lab prompt and parameter defaults without creating a dataset.",
                default: State::Enabled,
                conversation: false,
            },
            Self::ReviewList => &Tool {
                name: "lab_review_list",
                description: "List attributed agent assessments alongside distinctly labeled human reviews.",
                default: State::Enabled,
                conversation: false,
            },
            Self::ReviewGet => &Tool {
                name: "lab_review_get",
                description: "Read a candidate and frozen rubric for independent agent assessment; automatic judgment stays hidden until this agent submits.",
                default: State::Enabled,
                conversation: false,
            },
            Self::OperationGet => &Tool {
                name: "lab_operation_get",
                description: "Read an asynchronous Lab operation and its complete durable result by character pages.",
                default: State::Enabled,
                conversation: false,
            },
            Self::DatasetList => &Tool {
                name: "lab_dataset_list",
                description: "List datasets with stable server pagination.",
                default: State::Enabled,
                conversation: false,
            },
            Self::DatasetGet => &Tool {
                name: "lab_dataset_get",
                description: "Read a dataset, its revision, configuration and coverage.",
                default: State::Enabled,
                conversation: false,
            },
            Self::CaseList => &Tool {
                name: "lab_case_list",
                description: "List cases with server pagination.",
                default: State::Enabled,
                conversation: false,
            },
            Self::CaseGet => &Tool {
                name: "lab_case_get",
                description: "Read a case's variable, context, reference, readiness, provenance and revision.",
                default: State::Enabled,
                conversation: false,
            },
            Self::RunList => &Tool {
                name: "lab_run_list",
                description: "List benchmark runs.",
                default: State::Enabled,
                conversation: false,
            },
            Self::RunGet => &Tool {
                name: "lab_run_get",
                description: "Inspect run status, two-pass progress, costs, configuration and errors. Results are paginated separately.",
                default: State::Enabled,
                conversation: false,
            },
            Self::RunCompare => &Tool {
                name: "lab_run_compare",
                description: "Compare frozen runs on one axis. Report unmatched or ambiguous cases, changes in judge or corpus and paired regressions across all pages.",
                default: State::Enabled,
                conversation: false,
            },
            Self::RunResults => &Tool {
                name: "lab_run_results",
                description: "Read candidate outputs, objective checks and automatic judgments by page.",
                default: State::Enabled,
                conversation: false,
            },
            Self::CampaignList => &Tool {
                name: "lab_campaign_list",
                description: "List independent judgment campaigns, preserving previous judges.",
                default: State::Enabled,
                conversation: false,
            },
            Self::CampaignGet => &Tool {
                name: "lab_campaign_get",
                description: "Read a campaign and its paginated judgments.",
                default: State::Enabled,
                conversation: false,
            },
            Self::List => &Tool {
                name: "lab_list",
                description: "Discover every Lab mechanism and whether real-source inspection is authorized.",
                default: State::Enabled,
                conversation: false,
            },
            Self::InputPreview => &Tool {
                name: "lab_input_preview",
                description: "Preview the resolved input and prompts for dispatcher, topic_classification, memory_extraction, work_analysis, planner, goal_tracking or outcome_reflection without inference.",
                default: State::Enabled,
                conversation: false,
            },
            Self::Get => &Tool {
                name: "lab_get",
                description: "Read the executable input, configuration, output and scoring contracts for one Lab mechanism.",
                default: State::Enabled,
                conversation: false,
            },
            Self::Models => &Tool {
                name: "lab_models",
                description: "List configured candidate and judge models for one Lab mechanism, without provider credentials.",
                default: State::Enabled,
                conversation: false,
            },
        }
    }

    pub(crate) fn requires_sources(self) -> bool {
        matches!(
            self,
            Self::WorkCandidates
                | Self::WorkList
                | Self::SourceList
                | Self::TopicAgentList
                | Self::TopicPreview
                | Self::TopicPersonList
        )
    }
    pub(crate) async fn account(
        self,
        db: &mut Tx<'_>,
        agent: i32,
    ) -> Result<(i32, i32), InferenceError> {
        lock_active_manager(db, agent).await?;
        lock_internal_execute(db).await?;
        let (service, connection) = lock_native_account(db, agent, "lab").await?;
        require_enabled(db, service, connection, self.tool()).await?;
        if self.requires_sources() {
            Self::inspect(db, agent).await?
        }
        Ok((service, connection))
    }

    pub(crate) async fn inspect(db: &mut Tx<'_>, agent: i32) -> Result<(), InferenceError> {
        source_access(db, agent, false).await
    }
    pub(crate) async fn sources(db: &mut Tx<'_>, agent: i32) -> Result<bool, InferenceError> {
        match source_access(db, agent, true).await {
            Ok(()) => Ok(true),
            Err(InferenceError::Forbidden) => Ok(false),
            Err(e) => Err(e),
        }
    }
}

async fn source_access(db: &mut Tx<'_>, agent: i32, discovery: bool) -> Result<(), InferenceError> {
    let (_, admin) = lock_native_account(db, agent, "service").await?;
    if local_management_scope(db, admin).await?.as_deref() != Some("all") {
        return Err(InferenceError::Forbidden);
    }
    if discovery {
        let (lab, connection) = lock_native_account(db, agent, "lab").await?;
        require_enabled(db, lab, connection, LabRead::SourceList.tool()).await?;
    }
    let (chat, connection) = lock_native_account(db, agent, "chat").await?;
    for name in ["chat_round_get", "voice_turn_get"] {
        require_enabled(db, chat, connection, &action(name, "", false)).await?;
    }
    let (service, connection) = lock_native_account(db, agent, "galaris").await?;
    for op in [Inspection::Call, Inspection::Calls] {
        require_enabled(db, service, connection, op.tool()).await?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LabChange {
    Content,
    WorkAdd,
    WorkRemove,
    WorkDiagnoses,
    CancelOperation,
    GenerateDataset,
    StartCampaign,
    CancelCampaign,
    ProcessDataset,
    CancelRun,
    DeleteRun,
    Review,
    Update,
    CaseUpdate,
    Create,
    Clone,
    Delete,
    TopicImport,
    SourceImport,
    CaseCreate,
    Restore,
    Duplicate,
    CaseDelete,
}
impl LabChange {
    pub(crate) fn work(self) -> bool {
        matches!(self, Self::WorkAdd | Self::WorkRemove | Self::WorkDiagnoses)
    }
    pub(crate) fn tool(self) -> &'static Tool {
        match self {
            Self::Review => &Tool {
                name: "lab_review_submit",
                description: "Record an immutable assessment as this agent, using every dimension of the frozen rubric exactly once. Does not alter human reviews or automatic results.",
                default: State::Ask,
                conversation: false,
            },
            Self::ProcessDataset => &Tool {
                name: "lab_process_dataset_create",
                description: "Create a private Data document of synthetic Process inputs with optional reference outputs. This does not execute a Process.",
                default: State::Ask,
                conversation: false,
            },
            Self::GenerateDataset => &Tool {
                name: "lab_process_dataset_generate",
                description: "Use the configured Lab model to generate paid synthetic inputs for a saved Process. Creates a private Data document without running the Process.",
                default: State::Ask,
                conversation: false,
            },
            Self::StartCampaign => &Tool {
                name: "lab_process_campaign_start",
                description: "Benchmark a Process on a synthetic Dataset. Simulation uses synthetic responses. Live mode (default) executes real effects using the current version for each case.",
                default: State::Ask,
                conversation: false,
            },
            Self::CancelCampaign => &Tool {
                name: "lab_process_campaign_cancel",
                description: "Cancel an owned Lab process campaign. All active runs must be locally controllable. Previous results remain available.",
                default: State::Ask,
                conversation: false,
            },
            Self::CancelOperation => &Tool {
                name: "lab_operation_cancel",
                description: "Cancel a queued operation or request cancellation of in-flight work. The provider may still finish.",
                default: State::Ask,
                conversation: false,
            },
            Self::CancelRun => &Tool {
                name: "lab_run_cancel",
                description: "Cancel a queued Lab benchmark immediately or request cancellation of a running benchmark. Completed results remain available.",
                default: State::Ask,
                conversation: false,
            },
            Self::DeleteRun => &Tool {
                name: "lab_run_delete",
                description: "Soft-delete a finished Lab benchmark and its results. Supply expected_status from the most recent read.",
                default: State::Ask,
                conversation: false,
            },
            Self::WorkAdd => &Tool {
                name: "lab_work_add",
                description: "Register an existing Work for diagnosis. This does not execute the Work.",
                default: State::Ask,
                conversation: false,
            },
            Self::WorkRemove => &Tool {
                name: "lab_work_remove",
                description: "Remove the Lab reference without deleting the Work or its diagnoses.",
                default: State::Ask,
                conversation: false,
            },
            Self::WorkDiagnoses => &Tool {
                name: "lab_work_diagnoses",
                description: "Read immutable diagnoses of an existing Work with pagination.",
                default: State::Ask,
                conversation: false,
            },
            Self::Content => &Tool {
                name: "lab_content_read",
                description: "Read one large Lab JSON record in character pages. Preserve the fingerprint across pages and restart if it changes.",
                default: State::Ask,
                conversation: false,
            },
            Self::Create => &Tool {
                name: "lab_dataset_create",
                description: "Create a Lab experiment for a mechanism. Pass a unique invocation_key and reuse it only to retry the same command.",
                default: State::Ask,
                conversation: false,
            },
            Self::Clone => &Tool {
                name: "lab_dataset_clone",
                description: "Copy a Lab experiment with its cases at the expected revision. Reuse invocation_key only for retries.",
                default: State::Ask,
                conversation: false,
            },
            Self::Delete => &Tool {
                name: "lab_dataset_delete",
                description: "Soft-delete a Lab experiment and its cases at the expected revision after active benchmarks finish.",
                default: State::Ask,
                conversation: false,
            },
            Self::Update => &Tool {
                name: "lab_dataset_update",
                description: "Edit selected fields of a Lab experiment with data.revision. Preserve omitted fields.",
                default: State::Ask,
                conversation: false,
            },
            Self::CaseUpdate => &Tool {
                name: "lab_case_update",
                description: "Edit a case at data.revision. Change name, categories, enabled or mark draft.",
                default: State::Ask,
                conversation: false,
            },
            Self::SourceImport => &Tool {
                name: "lab_case_import",
                description: "Import a Work, conversation or voice executor trace, a Work dispatcher decision, a journal message for topic classification or a recorded planner, goal_tracking or outcome_reflection call. Requires source inspection. Review parameter differences before resubmitting with confirmation_token.",
                default: State::Ask,
                conversation: false,
            },
            Self::TopicImport => &Tool {
                name: "lab_topic_messages_import",
                description: "Capture one complete message range in a topic classification dataset as a draft. Empty or truncated ranges are refused.",
                default: State::Ask,
                conversation: false,
            },
            Self::Restore => &Tool {
                name: "lab_case_restore_source",
                description: "Restore frozen source input and output at the expected case revision. Parameter conflicts return a confirmation token for a draft.",
                default: State::Ask,
                conversation: false,
            },
            Self::CaseCreate => &Tool {
                name: "lab_case_create",
                description: "Add a draft case to the selected Lab experiment, using the mechanism template.",
                default: State::Ask,
                conversation: false,
            },
            Self::Duplicate => &Tool {
                name: "lab_case_duplicate",
                description: "Copy an existing Lab case at its expected revision, preserving provenance.",
                default: State::Ask,
                conversation: false,
            },
            Self::CaseDelete => &Tool {
                name: "lab_case_delete",
                description: "Soft-delete one Lab case at the expected revision.",
                default: State::Ask,
                conversation: false,
            },
        }
    }
}
