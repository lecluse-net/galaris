"""Generic agent domain and public Galaris facade.

Concrete runtimes are loaded lazily by the registry. Keeping this package importable
without Pydantic AI or Hermes prevents cycles with work contracts.
"""
from .work_contracts import WorkPlan, WorkPlanInput, WorkMilestone, objective_blocker, work_plan_progress
from .reasoning_guard import ReasoningPatternGuard as ReasoningPatternGuard

from .scope_contracts import ExecutionScopeV1, EffectDescriptorV1, ScopePreflightV1
from .execution_scope import SCOPE_KEY, PREFLIGHT_KEY, admitted_scope, amend_scope, parse_scope, preflight
from .active_run import get_current_work
from .input_analysis import describe_input_image as describe_input_image, input_image_instruction as input_image_instruction
from .planner_inventory_port import register_plan_inventory_reader as register_plan_inventory_reader
from .defaults import installed_galaris_agent_id as installed_galaris_agent_id, register_default_agent
from .capabilities import driver_capabilities, effective_capabilities, effective_tool_profile, negotiate_capabilities, normalize_capabilities
from .execution_errors import HarnessExecutionError, HarnessCheckpointError, HarnessProtocolError, classify_execution_error
from .contracts import (
    AIMessage,
    AIResult,
    AgentUsage,
    AgentDriver,
    AgentEvent,
    AgentModelConfigurationError,
    AgentDriverSpec,
    HarnessCapability,
    HarnessCapabilityDescriptor,
    HarnessExecutionPolicy,
    AgentContextContribution,
    AgentContextCandidate,
    AgentContextCapsule,
    AgentContextRequest,
    AgentRunCheckpoint,
    AgentRunControl,
    AgentRunEnvelopeV1,
    AgentRunEventKind as AgentRunEventKind,
    AgentRunEventV1,
    AgentRunIdentityV1,
    AgentRunLimitsV1,
    AgentRunContext,
    AgentRunRequest,
    AgentSnapshot,
    AgentWorkDraft,
    AgentWorkState,
    AgentWorkBlocker,
    AgentWorkBlockers,
    RealtimeAgentContext,
    OBJECTIVE_IS_STANDALONE_DATA_KEY as OBJECTIVE_IS_STANDALONE_DATA_KEY,
    ConversationDispatchDecision,
    ConfiguredHarnessSelection,
    DispatchDecision,
    DispatchResult,
    DriverPipelinePolicy,
    DriverStatus,
    ExecutionResult,
    RuntimeName,
    ResolvedModel,
    ResolvedExecutionCapabilities,
    ResolvedExecutionTarget,
    WorkMessage,
    WorkMessageAttachment,
    ToolExposureProfile,
    ToolConcurrencyPolicy as ToolConcurrencyPolicy,
    ToolEffectPolicy as ToolEffectPolicy,
    UsageQuality as UsageQuality,
    WorkingResource,
    WorkingSet,
)
from .context import (
    build_agent_run_context,
    register_context_provider,
    registered_context_providers,
    unregister_context_provider,
)
from .observers import (
    AgentAccessChange as AgentAccessChange,
    register_agent_access_projection as register_agent_access_projection,
    notify_agent_profile,
    register_agent_creation_initializer as register_agent_creation_initializer,
    register_agent_profile_observer,
    register_terminal_work_observer,
    unregister_agent_profile_observer,
    unregister_terminal_work_observer,
)
from .facade import (
    assess_checkpoint,
    aggregate_llm_run_usage,
    cancel,
    conversation_driver_for_agent,
    request_call_recovery,
    build_work_context,
    list_driver_specs,
    list_driver_statuses,
    get_plan_progress,
    handle_terminal_work,
    has_resumable_run_checkpoint,
    prepare_run_retry,
    objective_amendment_blocker,
    memory_context_trace,
    max_parallel_work_items_for_agent,
    resolve_driver,
    resolve_conversation_model,
    resolve_execution_model,
    resolve_execution_target,
    resolve_pipeline_policy,
    resolve_tool_profile,
    reconcile_plan_parent,
    resume_expired_planner_clarifications,
    run_work,
    run,
    run_workflow_step,
    stream_work,
    stream,
    stream_conversation_turn,
    stream_conversation_turn_events,
    stream_workflow,
    submit_background_work,
    inspect_work_states,
    find_background_work_items,
    validate_agent_driver,
)
from .registry import register_driver_spec
from .models import Agent, AgentGroup, Title
from .authorization import AgentAuthorizationPolicy as AgentAuthorizationPolicy, authorization_policy as authorization_policy
from .dialogue_service import current_dialogue_scope, dialogue_scope_for, require_agent_contact, require_peer_interaction
from .assertions import AgentDialogueAssertion
from .realtime import (
    build_realtime_agent_context,
    list_realtime_work_items,
    realtime_work_status,
    submit_realtime_work,
)
from .dispatcher import (
    analyze_conversation_work,
    conversation_work_analysis_context,
    dispatch_conversation,
    evaluate_dispatcher_input,
    dispatcher_system_prompt,
    preview_dispatcher_input,
    register_dispatcher_output_contracts,
    capture_conversation_contact_infos,
)
from .conversation_context import (
    ConversationReplyFilter,
    conversation_reply_text,
    conversation_context_block,
    current_message_data,
    linked_work_context,
    message_author_kind,
    message_history_role,
    message_history_prefix,
    message_history_text,
    message_prompt,
)
from .executor_prompts import ExecutorPromptContext, build_executor_prompt_tree
from .instructions import executor_instructions as executor_instructions
from .prompt_tree import (
    ExecutorKind,
    PromptTree,
    insert_before_suffix,
    render_prompt_tree,
    section,
)
from .voice import parse_voice_selection
from .schemas import AgentCreate, AgentUpdate, Agent as AgentSchema
from .assertions import AgentManagerAssertion, AgentOwnerAssertion
from .management_scope import (
    AgentManagementScope,
    AgentScopeDeniedError,
    current_management_scope,
    management_scope_for,
)
from .live import AgentLiveEvent, register_live_listener
from .harness_port import register_harness_selection_port
from .team_directory import list_team_directory, list_team_members


async def configured_harness_selection(agent: Agent) -> ConfiguredHarnessSelection | None:
    from .harness_port import harness_selection_port
    return await harness_selection_port.resolve(agent)


async def agent_skill_revision(agent_id: int) -> str:
    """Desired skill revision shared by every concrete Harness adapter."""
    from app.skill import build_skill_projection

    return (await build_skill_projection(agent_id)).revision


async def projected_skill_agent_ids(agent_ids: list[int] | None = None) -> list[int]:
    from .harness_port import harness_selection_port

    return await harness_selection_port.projected_skill_agent_ids(agent_ids)


async def request_skill_sync(agent_id: int) -> None:
    from .harness_port import harness_selection_port

    await harness_selection_port.request_skill_sync(agent_id)


async def get_agent_record(agent_id: int) -> Agent | None:
    """Return one agent record through the public agent-domain surface."""

    from .agent_service import get

    return await get(agent_id)


async def list_agent_records(
    *,
    driver_code: str | None = None,
    limit: int = 500,
    agent_ids: frozenset[int] | None = None,
) -> tuple[Agent, ...]:
    """List agent records through the public domain surface for runtime bridges."""

    from .agent_service import get_all

    records = await get_all(
        limit=limit,
        agent_driver=driver_code,
        agent_ids=agent_ids,
    )
    return tuple(records)


async def agent_has_open_work_items(agent_id: int) -> bool:
    """Return whether an agent owns any non-terminal root work item.

    Harness replacement consumes this public query so it never imports ``app.work``.
    """

    from .work_port import work_port

    return bool(await work_port.list_for_agent(agent_id, limit=1))


async def get_agent_work_blockers(agent_id: int) -> AgentWorkBlockers:
    """Return the open root WorkItems relevant to a Harness selection change."""

    from .work_port import work_port

    return await work_port.harness_blockers(agent_id)


async def terminate_paused_agent_work_items(agent_id: int) -> AgentWorkBlockers:
    """Force-terminate paused root WorkItems, then return any remaining blockers."""

    from .work_port import work_port

    return await work_port.force_terminate_paused_for_agent(agent_id)


__all__ = [
    "list_team_directory", "list_team_members",
    "WorkPlan", "WorkPlanInput", "WorkMilestone", "objective_blocker", "work_plan_progress",
    "ExecutionScopeV1", "EffectDescriptorV1", "ScopePreflightV1", "SCOPE_KEY", "PREFLIGHT_KEY",
    "admitted_scope", "amend_scope", "parse_scope", "preflight",
    "register_plan_inventory_reader",
    "register_default_agent",
    "HarnessExecutionError", "HarnessCheckpointError", "HarnessProtocolError", "classify_execution_error",
    "HarnessCapability", "HarnessCapabilityDescriptor", "HarnessExecutionPolicy",
    "driver_capabilities", "negotiate_capabilities", "normalize_capabilities",
    "effective_capabilities", "effective_tool_profile",
    "read_agent_resource", "list_agent_resources", "read_agent_avatar_resource",
    "require_delegated_resource_access",
    "Agent",
    "AgentTeamModel",
    "AgentGroup",
    "current_dialogue_scope",
    "dialogue_scope_for",
    "require_agent_contact",
    "require_peer_interaction",
    "AgentDialogueAssertion",
    "Title",
    "AgentCreate",
    "AgentUpdate",
    "AgentSchema",
    "AgentOwnerAssertion",
    "AgentManagerAssertion",
    "AgentManagementScope",
    "AgentScopeDeniedError",
    "current_management_scope",
    "management_scope_for",
    "AgentLiveEvent",
    "AIMessage",
    "ReasoningPatternGuard",
    "AIResult",
    "AgentUsage",
    "AgentWorkDraft",
    "AgentWorkState",
    "AgentWorkBlocker",
    "AgentWorkBlockers",
    "ExecutionResult",
    "DispatchDecision",
    "DispatchResult",
    "ConversationDispatchDecision",
    "ConfiguredHarnessSelection",
    "configured_harness_selection",
    "AgentDriver",
    "AgentEvent",
    "AgentModelConfigurationError",
    "AgentDriverSpec",
    "AgentContextContribution",
    "AgentContextCandidate",
    "AgentContextCapsule",
    "AgentContextRequest",
    "AgentRunCheckpoint",
    "assess_checkpoint",
    "AgentRunControl",
    "AgentRunEnvelopeV1",
    "AgentRunEventV1",
    "AgentRunIdentityV1",
    "AgentRunLimitsV1",
    "AgentRunContext",
    "AgentRunRequest",
    "AgentSnapshot",
    "RealtimeAgentContext",
    "DriverPipelinePolicy",
    "DriverStatus",
    "RuntimeName",
    "ResolvedModel",
    "ResolvedExecutionCapabilities",
    "ResolvedExecutionTarget",
    "WorkMessage",
    "WorkMessageAttachment",
    "ToolExposureProfile",
    "WorkingResource",
    "WorkingSet",
    "aggregate_llm_run_usage",
    "build_agent_run_context",
    "conversation_context_block",
    "ConversationReplyFilter",
    "conversation_reply_text",
    "current_message_data",
    "linked_work_context",
    "build_work_context",
    "build_realtime_agent_context",
    "cancel",
    "request_call_recovery",
    "list_driver_specs",
    "list_driver_statuses",
    "get_plan_progress",
    "get_agent_record",
    "list_agent_records",
    "agent_has_open_work_items",
    "get_agent_work_blockers",
    "terminate_paused_agent_work_items",
    "handle_terminal_work",
    "has_resumable_run_checkpoint",
    "prepare_run_retry",
    "objective_amendment_blocker",
    "memory_context_trace",
    "max_parallel_work_items_for_agent",
    "message_history_prefix",
    "message_author_kind",
    "message_history_role",
    "message_history_text",
    "message_prompt",
    "parse_voice_selection",
    "resolve_driver",
    "resolve_conversation_model",
    "conversation_driver_for_agent",
    "register_context_provider",
    "register_driver_spec",
    "register_agent_profile_observer",
    "register_live_listener",
    "register_harness_selection_port",
    "agent_skill_revision",
    "projected_skill_agent_ids",
    "request_skill_sync",
    "registered_context_providers",
    "register_terminal_work_observer",
    "resolve_execution_model",
    "resolve_execution_target",
    "resolve_pipeline_policy",
    "resolve_tool_profile",
    "reconcile_plan_parent",
    "resume_expired_planner_clarifications",
    "run_work",
    "run",
    "run_workflow_step",
    "stream_work",
    "stream",
    "stream_conversation_turn",
    "stream_conversation_turn_events",
    "stream_workflow",
    "submit_background_work",
    "inspect_work_states",
    "find_background_work_items",
    "submit_realtime_work",
    "list_realtime_work_items",
    "realtime_work_status",
    "validate_agent_driver",
    "evaluate_dispatcher_input",
    "dispatcher_system_prompt",
    "preview_dispatcher_input",
    "register_dispatcher_output_contracts",
    "dispatch_conversation",
    "capture_conversation_contact_infos",
    "ContactDiscoverySource",
    "register_contact_discovery",
    "analyze_conversation_work",
    "conversation_work_analysis_context",
    "ExecutorKind",
    "ExecutorPromptContext",
    "PromptTree",
    "build_executor_prompt_tree",
    "executor_instructions",
    "render_prompt_tree",
    "insert_before_suffix",
    "section",
    "unregister_context_provider",
    "unregister_agent_profile_observer",
    "unregister_terminal_work_observer",
    "notify_agent_profile",
    "get_current_work",
    "sharing_directory",
    "sharing_principals",
    "sharing_owner_teams",
]

from .resource_facade import read_agent_resource, list_agent_resources, read_agent_avatar_resource, require_delegated_resource_access
from .contact_discovery import ContactDiscoverySource, register_contact_discovery

from .models import AgentTeam as AgentTeamModel
from .facade import record_scope_preflight as record_scope_preflight
from .execution_scope import (
    collection_scope_targets as collection_scope_targets,
    register_scope_collection_resolver as register_scope_collection_resolver,
)

from .share_directory import directory as sharing_directory, sharing_principals, sharing_owner_teams
